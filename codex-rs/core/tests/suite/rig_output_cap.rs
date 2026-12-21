//! Core public-path coverage for output-cap terminals on all three bridge
//! protocols (Chat, Anthropic, Responses passthrough).
//!
//! D3 acceptance (rig-stability follow-up): the bridge wire tests prove the
//! terminal error mapping with direct stream calls; these tests drive the
//! FULL core sampling loop (test_codex) with non-zero request/stream retry
//! budgets configured, so "exactly one POST" proves core classifies the
//! budget terminal as non-retryable instead of paying for another sample.
//! Partial output stays visible, no truncated tool executes, and frames
//! arriving after the terminal cannot overwrite the error.
//!
//! Feature gate: run with
//! `just test -p codex-core --features rust-rig -E 'test(rig_output_cap)'`
//! and verify the selected count is non-zero.

#![cfg(feature = "rust-rig")]

use anyhow::Context;
use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::WireApi;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ReportedResponseUsage;
use codex_protocol::protocol::ReportedUsageCounters;
use codex_protocol::protocol::TokenUsage;
use codex_protocol::protocol::TokenUsageRecord;
use codex_protocol::user_input::UserInput;
use core_test_support::responses;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use wiremock::MockServer;

/// Retry budgets are deliberately NON-zero: if core ever reclassified the
/// cap terminal as retryable, every test below would observe extra POSTs.
fn output_cap_provider(base_url: &str, wire_api: WireApi) -> ModelProviderInfo {
    let protocol_name = match wire_api {
        WireApi::Chat => "chat",
        WireApi::Responses => "responses",
        WireApi::Anthropic => "anthropic",
    };
    ModelProviderInfo {
        capabilities: None,
        api_key: None,
        models: None,
        name: format!("rig-cap-{protocol_name}"),
        base_url: Some(format!("{base_url}/v1")),
        model_catalog_url: None,
        env_key: None,
        env_key_instructions: None,
        experimental_bearer_token: None,
        experimental_bridge: None,
        provider_id: Some("output-cap-test".into()),
        auth: None,
        gateway_oauth: None,
        aws: None,
        wire_api,
        query_params: None,
        http_headers: None,
        env_http_headers: None,
        request_max_retries: Some(2),
        stream_max_retries: Some(2),
        stream_idle_timeout_ms: Some(5_000),
        websocket_connect_timeout_ms: None,
        requires_openai_auth: false,
        supports_websockets: false,
        supports_standalone_web_search: false,
        project_id: None,
        location: None,
        credential_file: None,
        include_internal_metadata: false,
        max_output_tokens: Some(64),
        hosted_results_replay: None,
        anthropic_prompt_caching: None,
        responses_trailing_tool_result_user_turn: None,
        reasoning_effort_levels: None,
        thinking_off: None,
        reasoning_can_disable: None,
        thinking_effort_style: None,
        thinking_inline: None,
    }
}

#[derive(Default)]
struct TurnOutcome {
    agent_deltas: String,
    final_agent_message: Option<String>,
    errors: Vec<String>,
    turn_error: Option<String>,
    exec_begun: usize,
    completed_agent_items: usize,
    completed_responses: usize,
    completed_tool_items: Vec<String>,
    cap_partials: Vec<codex_protocol::protocol::CapPartialEvent>,
    /// Kinds of cap/error/complete events in arrival order.
    terminal_order: Vec<&'static str>,
    /// Fork (NW-566): `(start_id, call_id, resolution)` of every tool call
    /// start signal, in arrival order.
    tool_call_starts: Vec<(
        String,
        Option<String>,
        codex_protocol::protocol::ToolCallStartResolution,
    )>,
}

/// Runs one user turn to its TurnComplete, collecting everything needed to
/// assert the cap-terminal contract: partial deltas, the terminal error, and
/// absence of tool execution. Fails (rather than hangs) after 60s per event.
async fn run_turn_until_complete(test: &TestCodex, prompt: &str) -> Result<TurnOutcome> {
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: prompt.into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let mut outcome = TurnOutcome::default();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(60), test.codex.next_event())
            .await
            .context("timed out waiting for a turn event")?
            .context("event stream ended before TurnComplete")?;
        match event.msg {
            EventMsg::AgentMessageContentDelta(delta) => {
                outcome.agent_deltas.push_str(&delta.delta);
            }
            EventMsg::AgentMessage(message) => outcome.final_agent_message = Some(message.message),
            EventMsg::Error(error) => {
                outcome.errors.push(error.message);
                outcome.terminal_order.push("error");
            }
            EventMsg::CapPartial(event) => {
                outcome.cap_partials.push(event);
                outcome.terminal_order.push("cap_partial");
            }
            EventMsg::ExecCommandBegin(_) => outcome.exec_begun += 1,
            EventMsg::ToolCallStart(event) => {
                outcome
                    .tool_call_starts
                    .push((event.start_id, event.call_id, event.resolution))
            }
            EventMsg::RawResponseCompleted(_) => outcome.completed_responses += 1,
            EventMsg::ItemCompleted(item) => match item.item {
                TurnItem::AgentMessage(_) => outcome.completed_agent_items += 1,
                TurnItem::DynamicToolCall(call) => outcome.completed_tool_items.push(call.tool),
                _ => {}
            },
            EventMsg::TurnComplete(complete) => {
                outcome.turn_error = complete.error.map(|error| error.message);
                outcome.terminal_order.push("turn_complete");
                return Ok(outcome);
            }
            _ => {}
        }
    }
}

/// Asserts the shared cap-terminal contract. `expected_posts` counts the
/// attempts the server observed; 1 proves no core resampling.
fn assert_cap_terminal(outcome: &TurnOutcome, expected_posts: usize, partial_text: &str) {
    let needle = "Output token limit reached";
    let terminal = outcome.turn_error.as_deref().unwrap_or_else(|| {
        panic!(
            "cap terminal must surface as a turn error, got success with message {:?}",
            outcome.final_agent_message
        )
    });
    assert!(
        terminal.contains(needle),
        "terminal error must name the output cap, got: {terminal}"
    );
    assert!(
        outcome
            .errors
            .iter()
            .all(|message| message.contains(needle)),
        "no other error class may appear: {:?}",
        outcome.errors
    );
    assert_eq!(
        outcome.errors.len(),
        1,
        "exactly one terminal error event: {:?}",
        outcome.errors
    );
    assert_eq!(
        outcome.final_agent_message, None,
        "partial output must not become an ordinary final AgentMessage"
    );
    assert_eq!(
        (outcome.completed_agent_items, outcome.completed_responses),
        (0, 0),
        "a cap must not complete pending agent items or the response"
    );

    assert_eq!(
        outcome.agent_deltas, partial_text,
        "partial output streamed before the cap stays visible"
    );
    assert_eq!(
        outcome.completed_tool_items,
        Vec::<String>::new(),
        "a truncated tool call must never complete"
    );
    assert_eq!(
        outcome.exec_begun, 0,
        "a truncated tool call must never execute"
    );
    assert_eq!(
        expected_posts, 1,
        "core must not resample a budget terminal despite the retry budget"
    );
}

/// Captures every matched request for deep assertions.
#[derive(Clone, Default)]
struct RequestLog(std::sync::Arc<std::sync::Mutex<Vec<wiremock::Request>>>);

impl RequestLog {
    fn requests(&self) -> Vec<wiremock::Request> {
        self.0.lock().expect("read captured requests").clone()
    }

    fn posts(&self) -> usize {
        self.0.lock().expect("count captured requests").len()
    }

    fn first_body(&self) -> Value {
        serde_json::from_slice(&self.requests()[0].body).expect("parse captured request body")
    }
}

impl wiremock::Match for RequestLog {
    fn matches(&self, request: &wiremock::Request) -> bool {
        self.0
            .lock()
            .expect("capture request")
            .push(request.clone());
        true
    }
}

async fn mount_capturing_response(
    server: &MockServer,
    path: &str,
    body: String,
) -> Result<RequestLog> {
    let log = RequestLog::default();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path(path))
        .and(log.clone())
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(body, "text/event-stream"),
        )
        .mount(server)
        .await;
    Ok(log)
}

/// Mount a one-shot response for each request, in order, while logging every
/// request body. Used when a recoverable cap must produce a second sampling.
async fn mount_capturing_sequence(
    server: &MockServer,
    path: &str,
    bodies: Vec<String>,
) -> Result<RequestLog> {
    let log = RequestLog::default();
    for body in bodies {
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path(path))
            .and(log.clone())
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(body, "text/event-stream"),
            )
            .up_to_n_times(1)
            .mount(server)
            .await;
    }
    Ok(log)
}

async fn cap_test_instance(base_url: &str, wire_api: WireApi) -> Result<(TestCodex, MockServer)> {
    cap_test_instance_with(base_url, wire_api, /*cap_partial*/ false).await
}

async fn cap_test_instance_with(
    base_url: &str,
    wire_api: WireApi,
    cap_partial: bool,
) -> Result<(TestCodex, MockServer)> {
    cap_test_instance_with_features(base_url, wire_api, move |features| {
        if cap_partial {
            features
                .enable(codex_features::Feature::CapPartialDiagnostics)
                .expect("enable cap partial diagnostics");
        }
    })
    .await
}

async fn cap_test_instance_with_features(
    base_url: &str,
    wire_api: WireApi,
    configure: impl FnOnce(&mut codex_core::config::ManagedFeatures) + Send + 'static,
) -> Result<(TestCodex, MockServer)> {
    let server = MockServer::start().await;
    let provider = output_cap_provider(base_url, wire_api);
    let test = test_codex()
        .with_auth_manager(codex_login::test_support::auth_manager_from_optional_auth(
            /*auth*/ None,
        ))
        .with_config(move |config| {
            config.model_provider = provider;
            configure(&mut config.features);
        })
        .build_with_auto_env(&server)
        .await?;
    Ok((test, server))
}

fn chat_chunk(delta: Value, finish_reason: Option<&str>) -> Value {
    let mut choice = json!({"index": 0, "delta": delta});
    choice["finish_reason"] = finish_reason.map(Value::from).unwrap_or(Value::Null);
    json!({
        "id": "chatcmpl-cap", "object": "chat.completion.chunk", "created": 1,
        "model": "cap-test", "choices": [choice],
    })
}

fn sse(frames: &[Value]) -> String {
    let mut body = String::new();
    for frame in frames {
        body.push_str(&format!("data: {frame}\n\n"));
    }
    body
}

/// A truncated Chat tool call: arguments cut mid-JSON, no terminal of its own.
fn truncated_chat_tool_call() -> Value {
    json!({"tool_calls": [{
        "index": 0, "id": "call_cap_truncated", "type": "function",
        "function": {"name": "shell", "arguments": "{\"command\":[\"ech"}
    }]})
}

/// The Chat wire spells the output cap `max_tokens`, but endpoints that
/// reject the legacy field (reasoning models, `modern_output_cap`) get it
/// renamed to `max_completion_tokens` by the wire client. Exactly one of the
/// two must carry the budget.
fn assert_chat_wire_cap(body: &Value) {
    let legacy = body.get("max_tokens");
    let modern = body.get("max_completion_tokens");
    match (legacy, modern) {
        (Some(value), None) | (None, Some(value)) => {
            assert_eq!(value, &json!(64), "the single chat cap field is the budget")
        }
        (Some(_), Some(_)) => panic!("both chat cap fields present: {body}"),
        (None, None) => panic!("no chat cap field reached the wire: {body}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_output_cap_error_is_terminal_without_core_resampling() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let mut terminal = chat_chunk(json!({}), Some("length"));
    terminal["usage"] = json!({"prompt_tokens": 4, "completion_tokens": 64, "total_tokens": 68});
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        terminal,
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "hit the chat cap").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    assert_chat_wire_cap(&log.first_body());

    // The failed sampling's terminal-frame usage still enters the durable
    // ledger, under its own host key.
    let records = persisted_usage_records(&test);
    assert_eq!(records.len(), 1, "one capped sampling, one usage record");
    let record = &records[0];
    let key = record
        .response_key
        .as_deref()
        .expect("capped sampling carries its host key");
    assert!(key.starts_with("sampling:"), "host key shape: {key}");
    assert_eq!(record.response_id, "chatcmpl-cap");
    assert_eq!(
        (
            record.usage.input_tokens,
            record.usage.output_tokens,
            record.usage.total_tokens
        ),
        (4, 64, 68),
        "the terminal frame's reported counters survive the error mapping"
    );
    assert_eq!(record.thread_token_usage.total_tokens, 68);
    Ok(())
}

/// A Chat tool call cut mid-JSON by `finish_reason=length` is recoverable:
/// core never executes the half call; it records a model-visible invalid-tool
/// error, keeps the streamed text, and asks the model again in the same turn.
/// This mirrors the nuwaxcode/AI-SDK recovery verified on qwen4-35b-a3b.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_capped_tool_call_recovers_with_model_visible_error() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let mut terminal = chat_chunk(json!({}), Some("length"));
    terminal["usage"] = json!({"prompt_tokens": 4, "completion_tokens": 64, "total_tokens": 68});
    let first = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(truncated_chat_tool_call(), None),
        terminal,
    ]) + "data: [DONE]\n\n";
    let second = sse(&[chat_chunk(
        json!({"role": "assistant", "content": "split into smaller pieces"}),
        Some("stop"),
    )]) + "data: [DONE]\n\n";
    let log =
        mount_capturing_sequence(&server, "/v1/chat/completions", vec![first, second]).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "recover a cut tool call").await?;

    assert_eq!(log.posts(), 2, "one follow-up sampling after the cut tool");
    assert_eq!(outcome.turn_error, None, "the recovered turn succeeds");
    assert_eq!(outcome.errors, Vec::<String>::new());
    assert_eq!(
        outcome.final_agent_message.as_deref(),
        Some("split into smaller pieces")
    );
    assert!(outcome.agent_deltas.contains("partial cap answer"));
    assert_eq!(outcome.exec_begun, 0, "the cut tool must never execute");
    assert_eq!(outcome.completed_tool_items, Vec::<String>::new());

    let requests = log.requests();
    let follow_up = String::from_utf8_lossy(&requests[1].body);
    assert!(
        follow_up.contains(r#""name":"invalid""#) || follow_up.contains(r#""name": "invalid""#),
        "the model sees the synthetic invalid tool call: {follow_up}"
    );
    assert!(
        follow_up.contains("Output token limit reached")
            && follow_up.contains("were not executed")
            && follow_up.contains("Retry with smaller tool calls"),
        "the tool error explains the cap and asks for smaller calls: {follow_up}"
    );
    Ok(())
}

/// Plain text cut by `max_tokens` continues the same turn when
/// `features.output_continuation` is on: the cut text stays, the next request
/// carries a transient continuation instruction (never persisted), and the
/// turn completes normally with both text segments visible.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_capped_text_continues_in_the_same_turn_when_enabled() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let mut terminal = chat_chunk(json!({}), Some("length"));
    terminal["usage"] = json!({"prompt_tokens": 4, "completion_tokens": 64, "total_tokens": 68});
    let first = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "The first half of the answer,"}),
            None,
        ),
        terminal,
    ]) + "data: [DONE]\n\n";
    let second = sse(&[chat_chunk(
        json!({"role": "assistant", "content": " and here is the rest."}),
        Some("stop"),
    )]) + "data: [DONE]\n\n";
    let log =
        mount_capturing_sequence(&server, "/v1/chat/completions", vec![first, second]).await?;
    let (test, _env) = cap_test_instance_with_features(&server.uri(), WireApi::Chat, |features| {
        features
            .enable(codex_features::Feature::OutputContinuation)
            .expect("enable output continuation");
    })
    .await?;
    let outcome = run_turn_until_complete(&test, "continue a cut answer").await?;

    assert_eq!(log.posts(), 2, "one continuation sampling, no more");
    assert_eq!(outcome.turn_error, None, "the continued turn succeeds");
    assert_eq!(outcome.errors, Vec::<String>::new());
    assert_eq!(
        outcome.agent_deltas, "The first half of the answer, and here is the rest.",
        "both text segments reach the user in order"
    );
    assert_eq!(outcome.exec_begun, 0);

    let requests = log.requests();
    let follow_up = String::from_utf8_lossy(&requests[1].body);
    assert!(
        follow_up.contains("cut off by the output token limit"),
        "the follow-up carries the continuation instruction: {follow_up}"
    );
    assert!(
        follow_up.contains("The first half of the answer,"),
        "the cut text is already the trailing assistant message: {follow_up}"
    );
    let first_request = String::from_utf8_lossy(&requests[0].body);
    assert!(
        !first_request.contains("cut off by the output token limit"),
        "the instruction is absent before any cut happened"
    );
    Ok(())
}

/// Fork (nuwax-codex, 2026-12-18): a retryable stream error on the first
/// transport attempt of the logical continuation sampling must rebuild the
/// prompt with the same transient continuation instruction. Consuming it once
/// before the retry loop would silently drop the instruction on the retry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn continuation_instruction_survives_a_transport_retry() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let cut = responses::sse(vec![
        responses::ev_response_created("resp_retry_cut"),
        responses::ev_message_item_added("msg_retry_cut", ""),
        responses::ev_output_text_delta("The first half,"),
        json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_retry_cut",
                "incomplete_details": {"reason": "max_output_tokens"},
                "usage": {"input_tokens": 2, "output_tokens": 32, "total_tokens": 34},
                "output": [{
                    "type": "message", "id": "msg_retry_cut", "role": "assistant",
                    "status": "incomplete",
                    "content": [{"type": "output_text", "text": "The first half,"}]
                }]
            }
        }),
    ]);
    let transient = responses::sse_failed(
        "resp_retry_transient",
        "server_error",
        "temporary stream failure",
    );
    let rest = responses::sse(vec![
        responses::ev_response_created("resp_retry_rest"),
        responses::ev_message_item_added("msg_retry_rest", ""),
        responses::ev_output_text_delta(" and here is the rest."),
        responses::ev_completed_with_tokens("resp_retry_rest", 21),
    ]);
    let mock = responses::mount_sse_sequence(&server, vec![cut, transient, rest]).await;
    let (test, _env) =
        cap_test_instance_with_features(&server.uri(), WireApi::Responses, |features| {
            features
                .enable(codex_features::Feature::OutputContinuation)
                .expect("enable output continuation");
        })
        .await?;
    let outcome = run_turn_until_complete(&test, "continue after a transient retry").await?;

    let requests = mock.requests();
    assert_eq!(requests.len(), 3, "cut, failed transport attempt, success");
    assert_eq!(outcome.turn_error, None, "the retried turn succeeds");
    assert_eq!(
        outcome.agent_deltas, "The first half, and here is the rest.",
        "only one continuation is appended and its text lands once"
    );
    assert!(
        !requests[0].body_contains_text("cut off by the output token limit"),
        "the original sampling has no continuation instruction"
    );
    for (index, request) in requests.iter().enumerate().skip(1) {
        assert!(
            request.body_contains_text("cut off by the output token limit"),
            "continuation attempt {index} carries the instruction: {}",
            request.body_json()
        );
        assert!(
            request.body_contains_text("The first half,"),
            "continuation attempt {index} still replays the cut text"
        );
    }
    Ok(())
}

/// Fork (NW-566): the bridge signals a tool call the moment its name arrives,
/// core links it to the confirmed item and resolves it once the sampling ends
/// without an item taking it over (`update_plan` shows no card of its own).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_tool_call_emits_start_signal_links_and_resolves_once() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"tool_calls": [{
                "index": 0, "id": "call_plan", "type": "function",
                "function": {"name": "update_plan", "arguments": json!({"plan": [
                    {"step": "describe the image", "status": "completed"}
                ]}).to_string()}
            }]}),
            None,
        ),
        chat_chunk(json!({}), Some("tool_calls")),
    ]) + "data: [DONE]\n\n";
    let answer = sse(&[chat_chunk(
        json!({"role": "assistant", "content": "plan recorded"}),
        Some("stop"),
    )]) + "data: [DONE]\n\n";
    let log = mount_capturing_sequence(&server, "/v1/chat/completions", vec![body, answer]).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "plan the work").await?;

    use codex_protocol::protocol::ToolCallStartResolution::*;
    let resolutions: Vec<_> = outcome
        .tool_call_starts
        .iter()
        .map(|(start_id, call_id, resolution)| (start_id.clone(), call_id.clone(), *resolution))
        .collect();
    assert_eq!(
        resolutions.len(),
        3,
        "started, linked, then one terminal resolution: {resolutions:?}"
    );
    assert_eq!(resolutions[0].2, Started);
    assert_eq!(resolutions[0].1, None, "a start carries no call id yet");
    assert_eq!(resolutions[1].2, Linked);
    assert_eq!(resolutions[2].2, NotExecuted);
    assert!(
        resolutions
            .iter()
            .all(|(start_id, _, _)| start_id == &resolutions[0].0),
        "all three refer to one start: {resolutions:?}"
    );
    assert_eq!(resolutions[1].1.as_deref(), Some("call_plan"));
    assert_eq!(resolutions[2].1.as_deref(), Some("call_plan"));
    assert_eq!(outcome.turn_error, None);
    assert_eq!(
        log.posts(),
        2,
        "the tool result is answered by one follow-up"
    );
    Ok(())
}

/// With CapPartialDiagnostics OFF (the default), a capped turn must not
/// emit the event or persist the rollout line: rollouts stay readable by
/// readers that predate the `cap_partial` variant.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cap_partial_stays_absent_when_the_feature_is_off() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "cap without diagnostics").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    assert!(
        outcome.cap_partials.is_empty(),
        "the default configuration must not emit CapPartial events"
    );
    assert!(
        rollout_lines(&test).is_empty(),
        "no cap_partial line may be persisted by default"
    );
    Ok(())
}

/// With the feature ON, the capped sampling emits ONE bounded CapPartial
/// before the failure terminal, persists it in the rollout with the same
/// host sampling key as its usage record, and the rollout still resumes
/// and serves a follow-up turn.
// The default (omitted) mode is the store's paginated default; the legacy
// case pins the same contract for legacy rollouts.
#[test_case::test_case(None; "default")]
#[test_case::test_case(Some(codex_protocol::protocol::ThreadHistoryMode::Legacy); "legacy")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cap_partial_emits_persists_and_the_rollout_resumes(
    history_mode: Option<codex_protocol::protocol::ThreadHistoryMode>,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let mut terminal = chat_chunk(json!({}), Some("length"));
    terminal["usage"] = json!({"prompt_tokens": 6, "completion_tokens": 64, "total_tokens": 70});
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        terminal,
    ]) + "data: [DONE]\n\n";
    let log = RequestLog::default();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/chat/completions"))
        .and(log.clone())
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(body, "text/event-stream"),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    // The follow-up turn after resume gets a normal completion. The resumed
    // instance runs the default Responses provider, so the recovery mock
    // mounts on the Responses path. Its usage keeps the ledger cumulative:
    // the capped sampling's spend stays counted beneath the follow-up's.
    let recovered = responses::sse(vec![
        responses::ev_response_created("resp_recovered"),
        responses::ev_message_item_added("msg_recovered", ""),
        responses::ev_output_text_delta("recovered"),
        responses::ev_completed_with_tokens("resp_recovered", 21),
    ]);
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/v1/responses"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(recovered, "text/event-stream"),
        )
        .mount(&server)
        .await;

    let provider_base = server.uri();
    let provider = output_cap_provider(&provider_base, WireApi::Chat);
    let mut builder = test_codex();
    if let Some(history_mode) = history_mode {
        builder = builder.with_history_mode(history_mode);
    }
    let test = builder
        .with_auth_manager(codex_login::test_support::auth_manager_from_optional_auth(
            /*auth*/ None,
        ))
        .with_config(move |config| {
            config.model_provider = provider;
            config
                .features
                .enable(codex_features::Feature::CapPartialDiagnostics)
                .expect("enable cap partial diagnostics");
        })
        .build_with_auto_env(&server)
        .await?;
    let outcome = run_turn_until_complete(&test, "cap with diagnostics").await?;
    assert_cap_terminal(&outcome, 1, "partial cap answer");

    // Exactly one bounded diagnostic, ordered strictly before the terminal.
    assert_eq!(outcome.cap_partials.len(), 1, "one CapPartial event");
    let partial = &outcome.cap_partials[0];
    let index_of = |kind: &str| {
        outcome
            .terminal_order
            .iter()
            .position(|entry| *entry == kind)
    };
    let (partial_at, error_at) = (
        index_of("cap_partial").expect("cap partial ordered"),
        index_of("error").expect("error ordered"),
    );
    assert!(partial_at < error_at, "diagnostic precedes the failure");
    let assistant = partial
        .fragments
        .iter()
        .find(|fragment| {
            fragment.kind == codex_protocol::protocol::CapPartialFragmentKind::AssistantText
        })
        .expect("assistant text captured");
    assert_eq!(assistant.text, "partial cap answer");
    assert!(!assistant.truncated);
    assert!(
        !partial.fragments.iter().any(|fragment| {
            fragment.kind == codex_protocol::protocol::CapPartialFragmentKind::ToolArguments
        }),
        "the rig bridge buffers tool-call events until completion; a cap never          delivers them to the turn loop's observation point"
    );
    assert_eq!(
        partial.budget.token_evidence,
        codex_protocol::protocol::TokenBudgetEvidence::Unverified
    );
    let reported = partial
        .reported_usage
        .as_ref()
        .expect("terminal usage rides the partial");
    assert_eq!(
        (
            reported.counts.input_tokens,
            reported.counts.output_tokens,
            reported.counts.total_tokens
        ),
        (Some(6), Some(64), Some(70))
    );

    // The persisted usage record and the persisted partial share the failed
    // sampling's host key, and the partial line round-trips through the
    // rollout decoder.
    let usage_records = persisted_usage_records(&test);
    let persisted = rollout_lines(&test);
    assert_eq!(persisted.len(), 1, "exactly one persisted cap_partial line");
    match &persisted[0] {
        codex_history::RolloutItem::EventMsg(EventMsg::CapPartial(event)) => {
            assert_eq!(event.response_key, partial.response_key);
            let usage_key = usage_records
                .first()
                .and_then(|record| record.response_key.clone());
            assert_eq!(
                Some(&event.response_key),
                usage_key.as_ref(),
                "usage and partial identify the same sampling"
            );
            assert_eq!(event.fragments, partial.fragments);
        }
        other => panic!("expected a persisted CapPartial line, got {other:?}"),
    }

    // Resume reads the rollout with the cap_partial line and serves a
    // follow-up turn normally.
    let rollout_path = test.codex.rollout_path().expect("rollout path");
    let home = test.home.clone();
    test.codex.shutdown_and_wait().await?;
    let resumed = test_codex()
        .resume(&server, home.clone(), rollout_path.clone())
        .await?;
    let outcome = run_turn_until_complete(&resumed, "follow up after resume").await?;
    assert!(
        outcome.turn_error.is_none(),
        "the follow-up turn completes: {:?}",
        outcome.turn_error
    );
    assert_eq!(outcome.agent_deltas, "recovered");
    assert!(
        outcome.cap_partials.is_empty(),
        "a normal completion emits no partial"
    );
    // The follow-up's usage lands in the same durable ledger, cumulatively
    // after the capped sampling's record (6 + 64 = 70 from the cap frame).
    let records = persisted_usage_records(&resumed);
    assert_eq!(
        records.len(),
        2,
        "the capped sampling and the resumed follow-up each account"
    );
    assert_eq!(records[0].usage.total_tokens, 70, "the cap record precedes");
    let follow_up = &records[1];
    assert_eq!(follow_up.response_id, "resp_recovered");
    assert!(
        follow_up
            .response_key
            .as_deref()
            .is_some_and(|key| key.starts_with("sampling:")),
        "the follow-up carries its own host key"
    );
    assert_eq!(
        (follow_up.usage.input_tokens, follow_up.usage.total_tokens),
        (21, 21)
    );
    assert_eq!(
        follow_up.thread_token_usage.total_tokens,
        70 + 21,
        "the cap's spend stays counted beneath the resumed follow-up"
    );

    // Crash tolerance: a writer killed mid-line leaves a truncated tail.
    // Append one, then resume a SECOND time from the same rollout — the
    // reader must tolerate the partial line and serve another turn.
    resumed.codex.shutdown_and_wait().await?;
    {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&rollout_path)
            .expect("open rollout for crash tail");
        file.write_all(b"{\"timestamp\":\"2026-10-11T00:00:00.000Z\",\"ordi")
            .expect("append truncated crash line");
        file.flush().expect("flush crash tail");
    }
    let twice_resumed = test_codex()
        .resume(&server, home, rollout_path.clone())
        .await?;
    let outcome = run_turn_until_complete(&twice_resumed, "second resume").await?;
    assert!(
        outcome.turn_error.is_none(),
        "the twice-resumed turn completes: {:?}",
        outcome.turn_error
    );
    assert_eq!(outcome.agent_deltas, "recovered");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cap_partial_keeps_text_seeded_by_output_item_added() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = responses::sse(vec![
        responses::ev_response_created("seeded-cap"),
        responses::ev_message_item_added("seeded-message", "initial prefix"),
        responses::ev_output_text_delta(" and tail"),
        json!({
            "type": "response.incomplete",
            "response": {"id": "seeded-cap", "incomplete_details": {"reason": "max_output_tokens"}}
        }),
    ]);
    let log = mount_capturing_response(&server, "/v1/responses", body).await?;
    let (test, _env) =
        cap_test_instance_with(&server.uri(), WireApi::Responses, /*cap_partial*/ true).await?;
    let outcome = run_turn_until_complete(&test, "cap after a seeded message").await?;
    assert_cap_terminal(&outcome, log.posts(), " and tail");
    assert_eq!(outcome.cap_partials.len(), 1);
    assert_eq!(
        outcome.cap_partials[0]
            .fragments
            .iter()
            .map(|fragment| (
                fragment.kind,
                fragment.fragment_key.as_str(),
                fragment.text.as_str(),
            ))
            .collect::<Vec<_>>(),
        vec![(
            codex_protocol::protocol::CapPartialFragmentKind::AssistantText,
            "seeded-message",
            "initial prefix and tail",
        )]
    );
    Ok(())
}

/// Both Responses routes dispatch a complete tool item received before the
/// cap terminal. Capturing its arguments as diagnostics must preserve that
/// execution and must not execute the tool a second time.
#[test_case::test_case(None; "rig")]
#[test_case::test_case(Some(codex_model_provider_info::ChatBridge::Native); "native")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_cap_partial_captures_completed_tool_arguments_as_diagnostics(
    bridge: Option<codex_model_provider_info::ChatBridge>,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp_cap_diag"),
        responses::ev_message_item_added("msg_diag", ""),
        responses::ev_output_text_delta("partial with a tool"),
        responses::ev_exec_command_call("call_diag", "echo hi"),
        json!({
            "type": "response.incomplete",
            "response": {"id": "resp_cap_diag", "incomplete_details": {"reason": "max_output_tokens"}}
        }),
    ]);
    let log = mount_capturing_response(&server, "/v1/responses", body).await?;
    let mut provider = output_cap_provider(&server.uri(), WireApi::Responses);
    provider.experimental_bridge = bridge;
    let test = test_codex()
        .with_model("gpt-5.5")
        .with_model_info_override("gpt-5.5", |model| {
            model.shell_type = codex_protocol::openai_models::ConfigShellToolType::UnifiedExec;
            model.tool_mode = Some(codex_protocol::openai_models::ToolMode::Direct);
        })
        .with_auth_manager(codex_login::test_support::auth_manager_from_optional_auth(
            /*auth*/ None,
        ))
        .with_config(move |config| {
            config.model_provider = provider;
            for feature in [
                codex_features::Feature::ShellTool,
                codex_features::Feature::UnifiedExec,
                codex_features::Feature::CapPartialDiagnostics,
            ] {
                config
                    .features
                    .enable(feature)
                    .expect("enable tool diagnostics");
            }
            config
                .permissions
                .set_permission_profile(codex_protocol::models::PermissionProfile::Disabled)
                .expect("test command permissions");
        })
        .build_with_auto_env(&server)
        .await?;
    let outcome = run_turn_until_complete(&test, "cap after a whole tool call").await?;
    let terminal = outcome
        .turn_error
        .as_deref()
        .context("cap must fail the turn")?;
    assert!(terminal.contains("Output token limit reached"));
    assert_eq!(outcome.errors.len(), 1, "one cap terminal error event");
    assert!(outcome.errors[0].contains("Output token limit reached"));
    assert_eq!(log.posts(), 1, "the cap must not resample");
    assert_eq!(
        (outcome.completed_agent_items, outcome.completed_responses),
        (0, 0),
        "the cap must not complete the assistant item or response"
    );
    assert_eq!(outcome.final_agent_message, None);
    assert_eq!(outcome.agent_deltas, "partial with a tool");
    assert_eq!(
        outcome.exec_begun, 1,
        "the whole tool executes exactly once"
    );
    assert!(
        log.first_body()["tools"]
            .as_array()
            .context("the request advertises direct tools")?
            .iter()
            .any(|tool| tool["name"] == "exec_command"),
        "exec_command must be registered on the native wire"
    );
    let rollout_path = test.codex.rollout_path().context("rollout path")?;
    let outputs = std::fs::read_to_string(rollout_path)?
        .lines()
        .filter_map(|line| codex_rollout::parse_rollout_line(line).ok())
        .filter_map(|line| match line.item {
            codex_history::RolloutItem::ResponseItem(envelope) => match envelope.item {
                codex_protocol::models::ResponseItem::FunctionCallOutput {
                    call_id,
                    output,
                    ..
                } if call_id.as_deref() == Some("call_diag") => Some(output),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        outputs.len(),
        1,
        "diagnostics must not duplicate tool execution"
    );
    let output = outputs[0]
        .text_content()
        .context("exec_command text output")?;
    assert!(output.contains("Process exited with code 0"));
    assert!(output.lines().any(|line| line.trim() == "hi"));
    assert_eq!(outcome.cap_partials.len(), 1);
    let partial = &outcome.cap_partials[0];
    let tool = partial
        .fragments
        .iter()
        .find(|fragment| {
            fragment.kind == codex_protocol::protocol::CapPartialFragmentKind::ToolArguments
        })
        .expect("the whole tool call captured as diagnostics");
    assert_eq!(tool.fragment_key, "call_diag");
    assert_eq!(tool.text, "call exec_command: {\"cmd\":\"echo hi\"}");
    assert!(
        partial
            .fragments
            .iter()
            .any(|fragment| fragment.text == "partial with a tool"),
        "assistant text captured alongside"
    );
    Ok(())
}

/// The persisted `cap_partial` EventMsg line uses the `type` tag every
/// EventMsg uses; a reader built before the variant cannot decode the line.
/// Default-off emission (see cap_partial_stays_absent_when_the_feature_is_off)
/// is what protects such readers; this test pins the wire shape itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cap_partial_rollout_line_has_the_eventmsg_wire_shape() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) = cap_test_instance_with(&server.uri(), WireApi::Chat, true).await?;
    let outcome = run_turn_until_complete(&test, "wire shape").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    let path = test.codex.rollout_path().expect("rollout path");
    let raw = std::fs::read_to_string(&path).expect("read rollout");
    let line = raw
        .lines()
        .find(|line| line.contains("cap_partial"))
        .expect("a cap_partial line")
        .trim()
        .to_string();
    let value: Value = serde_json::from_str(&line).expect("line is JSON");
    assert_eq!(value["type"], "event_msg", "rollout item tag");
    assert_eq!(
        value["payload"]["type"], "cap_partial",
        "internal EventMsg tag"
    );
    // An EventMsg decoder that lacks the variant fails exactly here; the
    // materialization path treats that as an unknown line and skips it.
    let legacy_shape: Result<serde_json::Value, _> =
        serde_json::from_str::<serde_json::Value>(&line.replace("cap_partial", "capPartialX"));
    assert!(legacy_shape.is_ok(), "value-level parsing stays generic");
    Ok(())
}

/// Reads the persisted CapPartial rollout items of a test instance.
fn rollout_lines(test: &TestCodex) -> Vec<codex_history::RolloutItem> {
    let path = test.codex.rollout_path().expect("rollout path");
    std::fs::read_to_string(&path)
        .expect("read rollout")
        .lines()
        .filter_map(|line| codex_rollout::parse_rollout_line(line).ok())
        .filter_map(|line| match line.item {
            codex_history::RolloutItem::EventMsg(EventMsg::CapPartial(event)) => Some(
                codex_history::RolloutItem::EventMsg(EventMsg::CapPartial(event)),
            ),
            _ => None,
        })
        .collect()
}

/// Reads the durable TokenUsageRecord lines of a test instance's rollout.
fn persisted_usage_records(test: &TestCodex) -> Vec<codex_protocol::protocol::TokenUsageRecord> {
    let path = test.codex.rollout_path().expect("rollout path");
    std::fs::read_to_string(&path)
        .expect("read rollout")
        .lines()
        .filter_map(|line| codex_rollout::parse_rollout_line(line).ok())
        .filter_map(|line| match line.item {
            codex_history::RolloutItem::TokenUsageRecord(record) => Some(record),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_cap_does_not_execute_a_tool_with_valid_json_arguments() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(
            json!({"tool_calls": [{
                "index": 0, "id": "call_cap_valid", "type": "function",
                "function": {"name": "shell", "arguments": "{\"command\":[\"echo\",\"hi\"]}"}
            }]}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "cap after valid tool arguments").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_output_cap_error_is_terminal_without_core_resampling() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = format!(
        "{}{}{}{}{}{}{}{}",
        anthropic_frame(
            "message_start",
            json!({"message": {"id": "msg_cap", "type": "message", "role": "assistant", "content": [], "model": "cap-test", "stop_reason": null, "usage": {"input_tokens": 4, "output_tokens": 0}}})
        ),
        anthropic_frame(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "text", "text": ""}})
        ),
        anthropic_frame(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "text_delta", "text": "partial cap answer"}})
        ),
        anthropic_frame("content_block_stop", json!({"index": 0})),
        anthropic_frame(
            "content_block_start",
            json!({"index": 1, "content_block": {"type": "tool_use", "id": "toolu_cap_truncated", "name": "shell", "input": {}}})
        ),
        anthropic_frame(
            "content_block_delta",
            json!({"index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":[\"echo\",\"hi\"]}"}})
        ),
        // Even a confirmed, valid tool block must not execute when the
        // enclosing response exhausts its output cap.
        anthropic_frame("content_block_stop", json!({"index": 1})),
        anthropic_frame(
            "message_delta",
            json!({"delta": {"stop_reason": "max_tokens", "stop_sequence": null}, "usage": {"output_tokens": 64}})
        ),
    ) + "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let log = mount_capturing_response(&server, "/v1/messages", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Anthropic).await?;
    let outcome = run_turn_until_complete(&test, "hit the anthropic cap").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    assert_eq!(log.first_body()["max_tokens"], json!(64));
    Ok(())
}

/// Shared builder for the Anthropic cap-usage matrix: message_start and the
/// terminal message_delta carry exactly the usage objects under test.
async fn anthropic_cap_usage_matrix_case(
    start_usage: Option<Value>,
    delta_usage: Option<Value>,
) -> Result<(TurnOutcome, Vec<TokenUsageRecord>, usize)> {
    let server = MockServer::start().await;
    let mut message = json!({
        "id": "msg_cap", "type": "message", "role": "assistant",
        "content": [], "model": "cap-test", "stop_reason": null,
    });
    if let Some(usage) = start_usage {
        message["usage"] = usage;
    }
    let mut delta = json!({"delta": {"stop_reason": "max_tokens", "stop_sequence": null}});
    if let Some(usage) = delta_usage {
        delta["usage"] = usage;
    }
    let body = format!(
        "{}{}{}{}",
        anthropic_frame("message_start", json!({"message": message})),
        anthropic_frame(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "text", "text": ""}})
        ),
        anthropic_frame(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "text_delta", "text": "partial cap answer"}})
        ),
        anthropic_frame("message_delta", delta),
    ) + "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let log = mount_capturing_response(&server, "/v1/messages", body).await?;
    let (test, _env) =
        cap_test_instance_with(&server.uri(), WireApi::Anthropic, /*cap_partial*/ true).await?;
    let outcome = run_turn_until_complete(&test, "anthropic cap usage matrix").await?;
    let records = persisted_usage_records(&test);
    Ok((outcome, records, log.posts()))
}

/// Start/delta usage accumulates: the start frame's input count and the
/// terminal delta's output count both survive; the wire never reports a
/// total so the diagnostic stays Incomplete with no total.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_cap_usage_accumulates_start_and_delta() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (outcome, records, posts) = anthropic_cap_usage_matrix_case(
        Some(json!({"input_tokens": 4, "output_tokens": 0})),
        Some(json!({"output_tokens": 64})),
    )
    .await?;
    assert_cap_terminal(&outcome, posts, "partial cap answer");
    assert_eq!(records.len(), 1);
    assert_eq!(
        (
            records[0].usage.input_tokens,
            records[0].usage.output_tokens,
            records[0].usage.total_tokens,
        ),
        (4, 64, 0),
        "the start frame's input and the delta's output survive; the absent total is zero"
    );
    let reported = outcome.cap_partials[0]
        .reported_usage
        .as_ref()
        .expect("the accumulated report rides the diagnostic");
    assert_eq!(
        (
            reported.counts.input_tokens,
            reported.counts.output_tokens,
            reported.counts.total_tokens,
        ),
        (Some(4), Some(64), None),
        "presence keeps the unreported total absent"
    );
    assert_eq!(
        reported.completeness,
        codex_protocol::protocol::UsageCompleteness::Incomplete
    );
    Ok(())
}

/// Rig's Anthropic deserializer requires a usage object on both
/// message_start and the terminal message_delta (a stream omitting either
/// is unparseable and fails as a retryable stream error, covered by
/// anthropic_cap_missing_usage_is_retryable). Another legal matrix cell is an
/// explicit zero on the terminal delta: rig 0.42 normalizes a zero output
/// count to missing, and the wire accumulator must restore it as a
/// reported zero end to end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_cap_terminal_delta_explicit_zero_output_is_reported() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (outcome, records, posts) = anthropic_cap_usage_matrix_case(
        Some(json!({"input_tokens": 4, "output_tokens": 0})),
        Some(json!({"output_tokens": 0})),
    )
    .await?;
    assert_cap_terminal(&outcome, posts, "partial cap answer");
    assert_eq!(records.len(), 1);
    assert_eq!(
        (
            records[0].usage.input_tokens,
            records[0].usage.output_tokens
        ),
        (4, 0),
        "the explicit zero output rides the ledger as a count, not as missing"
    );
    let reported = outcome.cap_partials[0]
        .reported_usage
        .as_ref()
        .expect("the wire-observed report rides the diagnostic");
    assert_eq!(
        (reported.counts.input_tokens, reported.counts.output_tokens),
        (Some(4), Some(0)),
        "the explicit zero output stays a reported zero despite rig's zero-to-missing normalization"
    );
    assert_eq!(
        reported.counts.total_tokens, None,
        "the Anthropic wire never reports a total"
    );
    Ok(())
}

/// Semantic control for the shared terminal policy: the native Responses
/// decoder classifies `incomplete_details.reason=max_output_tokens` the same
/// non-retryable way, on the fork's Responses passthrough wire.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_output_cap_error_is_terminal_without_core_resampling() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp_cap"),
        responses::ev_message_item_added("msg_cap", ""),
        responses::ev_output_text_delta("partial cap answer"),
        json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_cap",
                "incomplete_details": {"reason": "max_output_tokens"},
                "usage": {"input_tokens": 4, "output_tokens": 64, "total_tokens": 68}
            }
        }),
    ]);
    let log = mount_capturing_response(&server, "/v1/responses", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Responses).await?;
    let outcome = run_turn_until_complete(&test, "hit the responses cap").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    assert_eq!(log.first_body()["max_output_tokens"], json!(64));
    // The native decoder's terminal-frame usage enters the same durable
    // ledger the Chat wire uses.
    let records = persisted_usage_records(&test);
    assert_eq!(records.len(), 1, "the capped sampling accounts its usage");
    assert!(
        records[0]
            .response_key
            .as_deref()
            .is_some_and(|key| key.starts_with("sampling:"))
    );
    assert_eq!(
        (
            records[0].usage.input_tokens,
            records[0].usage.output_tokens,
            records[0].usage.total_tokens
        ),
        (4, 64, 68),
        "the native terminal frame's counters survive the error mapping"
    );
    Ok(())
}

/// The Responses wire spells a truncated tool call as an
/// `output_item.added` function_call whose `function_call_arguments.delta`
/// frames stop before any `output_item.done`; the cap terminal that ends the
/// stream is what explains the cut. The half-streamed tool must never
/// execute and the turn must fail exactly once with the cap terminal —
/// mirroring the Chat `truncated_chat_tool_call` contract on this wire.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_cap_with_half_streamed_tool_arguments_never_executes() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp_cap_half_tool"),
        responses::ev_message_item_added("msg_cap_half_tool", ""),
        responses::ev_output_text_delta("partial cap answer"),
        json!({
            "type": "response.output_item.added",
            "output_index": 1,
            "item": {
                "type": "function_call",
                "call_id": "call_cap_half_tool",
                "name": "shell",
                "arguments": ""
            }
        }),
        json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "call_cap_half_tool",
            "delta": "{\"command\":[\"ech"
        }),
        json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_cap_half_tool",
                "incomplete_details": {"reason": "max_output_tokens"},
                "usage": {"input_tokens": 4, "output_tokens": 64, "total_tokens": 68}
            }
        }),
    ]);
    let log = mount_capturing_response(&server, "/v1/responses", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Responses).await?;
    let outcome = run_turn_until_complete(&test, "cut the tool arguments mid-stream").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    // The cut arguments must not reach history either: the failed sampling
    // leaves no function_call item behind for the next request to replay.
    let requests = log.requests();
    assert_eq!(requests.len(), 1, "the capped sampling is the only request");
    assert!(
        !String::from_utf8_lossy(&requests[0].body).contains("call_cap_half_tool"),
        "a cut tool call must never enter the persisted request history"
    );
    Ok(())
}

/// Fork (2026-12-17): the native Responses wire recovers a cut tool call the
/// same way the rig bridge does. `response.incomplete` names the cut call in
/// its `output`, so the decoder emits the synthetic `invalid` call and a
/// completion that asks for another step; core feeds the error back and the
/// model's second answer completes the turn. The half call never executes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_cut_tool_call_recovers_with_model_visible_error() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let first = responses::sse(vec![
        responses::ev_response_created("resp_cut_tool"),
        responses::ev_message_item_added("msg_cut_tool", ""),
        responses::ev_output_text_delta("partial cap answer"),
        json!({
            "type": "response.output_item.added",
            "output_index": 1,
            "item": {"type": "function_call", "call_id": "call_cut_tool", "name": "shell", "arguments": ""}
        }),
        json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "call_cut_tool",
            "delta": "{\"command\":[\"ech"
        }),
        json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_cut_tool",
                "incomplete_details": {"reason": "max_output_tokens"},
                "usage": {"input_tokens": 4, "output_tokens": 64, "total_tokens": 68},
                "output": [
                    {"type": "message", "id": "msg_cut_tool", "role": "assistant", "status": "completed",
                     "content": [{"type": "output_text", "text": "partial cap answer"}]},
                    {"type": "function_call", "id": "fc_cut", "call_id": "call_cut_tool", "name": "shell",
                     "status": "in_progress", "arguments": "{\"command\":[\"ech"}
                ]
            }
        }),
    ]);
    let second = responses::sse(vec![
        responses::ev_response_created("resp_recovered"),
        responses::ev_message_item_added("msg_recovered", ""),
        responses::ev_output_text_delta("split into smaller pieces"),
        responses::ev_completed_with_tokens("resp_recovered", 21),
    ]);
    let log = mount_capturing_sequence(&server, "/v1/responses", vec![first, second]).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Responses).await?;
    let outcome = run_turn_until_complete(&test, "recover a cut tool call").await?;

    assert_eq!(log.posts(), 2, "one follow-up sampling after the cut tool");
    assert_eq!(outcome.turn_error, None, "the recovered turn succeeds");
    assert_eq!(outcome.errors, Vec::<String>::new());
    assert!(
        outcome.agent_deltas.contains("split into smaller pieces"),
        "the recovered answer reaches the user: {:?}",
        outcome.agent_deltas
    );
    assert_eq!(outcome.exec_begun, 0, "the cut tool must never execute");
    assert_eq!(outcome.completed_tool_items, Vec::<String>::new());
    let requests = log.requests();
    let follow_up = String::from_utf8_lossy(&requests[1].body);
    assert!(
        follow_up.contains("Output token limit reached")
            && follow_up.contains("were not executed")
            && follow_up.contains("Retry with smaller tool calls")
            && follow_up.contains("Do not resend the whole file"),
        "the model sees the bounded error: {follow_up}"
    );
    assert!(
        follow_up.contains(codex_protocol::models::OUTPUT_TOOL_RETRY_INSTRUCTION),
        "the rejected call leaves a retry constraint that forbids another whole-file rewrite: {follow_up}"
    );
    assert!(
        !follow_up.contains("\"command\":[\"ech"),
        "the half arguments are never replayed: {follow_up}"
    );
    Ok(())
}

/// Fork (nuwax-codex, 2026-12-18): an endpoint may send
/// `response.output_item.done` with the item still marked `incomplete`
/// before the terminal `response.incomplete`. That Done is not a
/// confirmation: the item must never reach the tool router, and the early
/// card resolves `unconfirmed` once the terminal becomes typed recovery.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_incomplete_item_done_never_executes_before_terminal() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let first = responses::sse(vec![
        responses::ev_response_created("resp_incomplete_done"),
        json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {"type": "function_call", "call_id": "call_partial_done", "name": "shell", "arguments": ""}
        }),
        json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "call_partial_done",
            "delta": "{\"command\":[\"ech"
        }),
        json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": {"type": "function_call", "id": "fc_partial_done", "call_id": "call_partial_done",
                     "name": "shell", "status": "incomplete", "arguments": "{\"command\":[\"ech"}
        }),
        json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_incomplete_done",
                "incomplete_details": {"reason": "max_output_tokens"},
                "usage": {"input_tokens": 4, "output_tokens": 64, "total_tokens": 68},
                "output": [
                    {"type": "function_call", "id": "fc_partial_done", "call_id": "call_partial_done",
                     "name": "shell", "status": "incomplete", "arguments": "{\"command\":[\"ech"}
                ]
            }
        }),
    ]);
    let second = responses::sse(vec![
        responses::ev_response_created("resp_after_incomplete_done"),
        responses::ev_message_item_added("msg_after_done", ""),
        responses::ev_output_text_delta("split into smaller pieces"),
        responses::ev_completed_with_tokens("resp_after_incomplete_done", 21),
    ]);
    let log = mount_capturing_sequence(&server, "/v1/responses", vec![first, second]).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Responses).await?;
    let outcome = run_turn_until_complete(&test, "recover an incomplete done item").await?;

    use codex_protocol::protocol::ToolCallStartResolution::*;
    let resolutions: Vec<_> = outcome
        .tool_call_starts
        .iter()
        .map(|(start_id, call_id, resolution)| (start_id.clone(), call_id.clone(), *resolution))
        .collect();
    assert!(
        resolutions
            .iter()
            .any(|(_, _, resolution)| *resolution == Unconfirmed),
        "the early card ends unconfirmed, not completed: {resolutions:?}"
    );
    assert!(
        resolutions
            .iter()
            .all(|(_, _, resolution)| *resolution != NotExecuted),
        "the incomplete Done must not confirm the call: {resolutions:?}"
    );
    assert_eq!(outcome.exec_begun, 0, "the cut tool must never execute");
    assert_eq!(outcome.completed_tool_items, Vec::<String>::new());
    assert_eq!(log.posts(), 2, "the recovered sampling continues once");
    assert_eq!(outcome.turn_error, None, "the recovered turn succeeds");
    let requests = log.requests();
    let follow_up = String::from_utf8_lossy(&requests[1].body);
    assert!(
        follow_up.contains("Output token limit reached") && follow_up.contains("were not executed"),
        "the model receives the bounded truncation error: {follow_up}"
    );
    assert!(
        !follow_up.contains("\"command\":[\"ech"),
        "the cut arguments never enter history or the next request: {follow_up}"
    );
    Ok(())
}

/// Shared builder for the Responses cap-usage presence matrix: one terminal
/// frame whose `usage` object carries exactly the counters under test.
async fn responses_cap_usage_matrix_case(
    usage: Option<Value>,
) -> Result<(TurnOutcome, Vec<TokenUsageRecord>, usize)> {
    let server = MockServer::start().await;
    let mut response = json!({
        "id": "resp_cap",
        "incomplete_details": {"reason": "max_output_tokens"},
    });
    if let Some(usage) = usage {
        response["usage"] = usage;
    }
    let body = responses::sse(vec![
        responses::ev_response_created("resp_cap"),
        responses::ev_message_item_added("msg_cap", ""),
        responses::ev_output_text_delta("partial cap answer"),
        json!({"type": "response.incomplete", "response": response}),
    ]);
    let log = mount_capturing_response(&server, "/v1/responses", body).await?;
    let (test, _env) =
        cap_test_instance_with(&server.uri(), WireApi::Responses, /*cap_partial*/ true).await?;
    let outcome = run_turn_until_complete(&test, "responses cap usage matrix").await?;
    let records = persisted_usage_records(&test);
    Ok((outcome, records, log.posts()))
}

/// A cap terminal frame with NO usage object must not fabricate counts: no
/// ledger record is written and the diagnostic carries no report.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_cap_without_terminal_usage_records_nothing() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (outcome, records, posts) = responses_cap_usage_matrix_case(None).await?;
    assert_cap_terminal(&outcome, posts, "partial cap answer");
    assert!(
        records.is_empty(),
        "an absent usage object must not fabricate a zero record"
    );
    assert!(
        outcome.cap_partials[0].reported_usage.is_none(),
        "the diagnostic carries no usage either"
    );
    Ok(())
}

/// A partially reported usage object keeps per-counter presence: the ledger
/// stores the reported counter with zeros for absent ones, while the
/// presence-preserving diagnostic marks the report Incomplete.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_cap_partial_terminal_usage_keeps_presence() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (outcome, records, posts) =
        responses_cap_usage_matrix_case(Some(json!({"input_tokens": 4}))).await?;
    assert_cap_terminal(&outcome, posts, "partial cap answer");
    assert_eq!(records.len(), 1);
    assert_eq!(
        (
            records[0].usage.input_tokens,
            records[0].usage.output_tokens,
            records[0].usage.total_tokens
        ),
        (4, 0, 0),
        "absent counters are zero in the ledger (it has no presence)"
    );
    let reported = outcome.cap_partials[0]
        .reported_usage
        .as_ref()
        .expect("the partial report rides the diagnostic");
    assert_eq!(reported.counts.input_tokens, Some(4));
    assert_eq!(reported.counts.output_tokens, None);
    assert_eq!(
        reported.completeness,
        codex_protocol::protocol::UsageCompleteness::Incomplete
    );
    Ok(())
}

/// Explicit zeros in the terminal usage are reported counts, not absence:
/// they survive into the ledger and the diagnostic alike.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn responses_cap_explicit_zero_usage_is_reported() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (outcome, records, posts) = responses_cap_usage_matrix_case(Some(json!({
        "input_tokens": 4, "output_tokens": 0, "total_tokens": 4
    })))
    .await?;
    assert_cap_terminal(&outcome, posts, "partial cap answer");
    assert_eq!(records.len(), 1);
    assert_eq!(
        (
            records[0].usage.input_tokens,
            records[0].usage.output_tokens
        ),
        (4, 0)
    );
    let reported = outcome.cap_partials[0]
        .reported_usage
        .as_ref()
        .expect("the partial report rides the diagnostic");
    assert_eq!(
        reported.counts.output_tokens,
        Some(0),
        "an explicit zero is a reported counter, never dropped to absent"
    );
    Ok(())
}

async fn chat_cap_usage_matrix_case(
    usage: Value,
) -> Result<(TurnOutcome, Vec<TokenUsageRecord>, usize)> {
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
        json!({
            "id": "chatcmpl-cap", "object": "chat.completion.chunk", "created": 1,
            "model": "cap-test", "choices": [], "usage": usage,
        }),
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) =
        cap_test_instance_with(&server.uri(), WireApi::Chat, /*cap_partial*/ true).await?;
    let outcome = run_turn_until_complete(&test, "chat cap usage matrix").await?;
    let records = persisted_usage_records(&test);
    Ok((outcome, records, log.posts()))
}

/// Rig rejects malformed required counters before publishing Final. Its
/// stream error is retryable; neither wire-observed counters nor the cap
/// marker may become a completed response, cap diagnostic or ledger record.
fn assert_retryable_usage_failure(
    outcome: &TurnOutcome,
    records: &[TokenUsageRecord],
    posts: usize,
    error_fragment: &str,
) {
    assert_eq!(
        posts, 3,
        "one sampling plus the configured two stream retries"
    );
    let terminal = outcome.turn_error.as_deref().expect("a stream failure");
    assert!(
        terminal.contains(error_fragment),
        "unexpected terminal: {terminal}"
    );
    assert!(
        !terminal.contains("Output token limit reached"),
        "an undecodable terminal must not be classified as a cap: {terminal}"
    );
    assert_eq!(outcome.errors.len(), 1, "exactly one terminal error event");
    assert_eq!(outcome.final_agent_message, None);
    assert_eq!(
        (
            outcome.completed_agent_items,
            outcome.completed_responses,
            outcome.exec_begun
        ),
        (0, 0, 0)
    );
    assert!(outcome.completed_tool_items.is_empty());
    assert!(outcome.cap_partials.is_empty());
    assert!(
        records.is_empty(),
        "no terminal usage was accepted: {records:?}"
    );
}

/// Unlike the raw accumulator, Rig's unsigned Chat/Anthropic usage
/// deserializers reject negative counters. Responses extracts each counter
/// independently, so its legal counters survive a delivered cap terminal.
#[test_case::test_case(WireApi::Chat; "chat")]
#[test_case::test_case(WireApi::Anthropic; "anthropic")]
#[test_case::test_case(WireApi::Responses; "responses")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cap_negative_usage_follows_the_protocol_decoder(wire_api: WireApi) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (outcome, records, posts) = match wire_api {
        WireApi::Chat => {
            chat_cap_usage_matrix_case(json!({
                "prompt_tokens": -1, "completion_tokens": 64, "total_tokens": 64,
            }))
            .await?
        }
        WireApi::Anthropic => {
            anthropic_cap_usage_matrix_case(
                Some(json!({"input_tokens": 4, "output_tokens": 0})),
                Some(json!({"input_tokens": -1, "output_tokens": 64})),
            )
            .await?
        }
        WireApi::Responses => {
            responses_cap_usage_matrix_case(Some(json!({
                "input_tokens": -1, "output_tokens": 64, "total_tokens": 64,
            })))
            .await?
        }
    };
    match wire_api {
        WireApi::Chat | WireApi::Anthropic => {
            assert_retryable_usage_failure(&outcome, &records, posts, "invalid value: integer");
        }
        WireApi::Responses => {
            assert_cap_terminal(&outcome, posts, "partial cap answer");
            assert_eq!(records.len(), 1);
            assert_eq!(
                records[0].usage,
                TokenUsage {
                    output_tokens: 64,
                    total_tokens: 64,
                    ..Default::default()
                }
            );
            assert_eq!(
                outcome.cap_partials[0].reported_usage,
                ReportedResponseUsage::from_counters(ReportedUsageCounters {
                    output_tokens: Some(64),
                    total_tokens: Some(64),
                    ..Default::default()
                })
            );
        }
    }
    Ok(())
}

/// A counter above i64 but inside the wire's unsigned range is parseable.
/// The cap report discards only that counter, retaining valid counts and
/// ending after one request rather than treating overflow as a retry.
#[test_case::test_case(WireApi::Chat; "chat")]
#[test_case::test_case(WireApi::Anthropic; "anthropic")]
#[test_case::test_case(WireApi::Responses; "responses")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cap_overflow_usage_keeps_other_reported_counters(wire_api: WireApi) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let (outcome, records, posts) = match wire_api {
        WireApi::Chat => {
            chat_cap_usage_matrix_case(json!({
                "prompt_tokens": 4, "completion_tokens": u64::MAX, "total_tokens": 4,
            }))
            .await?
        }
        WireApi::Anthropic => {
            anthropic_cap_usage_matrix_case(
                Some(json!({"input_tokens": 4, "output_tokens": 0})),
                Some(json!({"output_tokens": u64::MAX})),
            )
            .await?
        }
        WireApi::Responses => {
            responses_cap_usage_matrix_case(Some(json!({
                "input_tokens": 4, "output_tokens": u64::MAX, "total_tokens": 4,
            })))
            .await?
        }
    };
    assert_cap_terminal(&outcome, posts, "partial cap answer");
    assert_eq!(records.len(), 1);
    let total_tokens = match wire_api {
        WireApi::Anthropic => None,
        WireApi::Chat | WireApi::Responses => Some(4),
    };
    assert_eq!(
        records[0].usage,
        TokenUsage {
            input_tokens: 4,
            total_tokens: total_tokens.unwrap_or_default(),
            ..Default::default()
        }
    );
    assert_eq!(
        outcome.cap_partials[0].reported_usage,
        ReportedResponseUsage::from_counters(ReportedUsageCounters {
            input_tokens: Some(4),
            total_tokens,
            ..Default::default()
        })
    );
    Ok(())
}

#[test_case::test_case(None, Some(json!({"output_tokens": 64})); "message_start")]
#[test_case::test_case(Some(json!({"input_tokens": 4, "output_tokens": 0})), None; "message_delta")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_cap_missing_usage_is_retryable(
    start_usage: Option<Value>,
    delta_usage: Option<Value>,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    // message_stop remains present: this exercises required usage decoding,
    // independently of the existing missing-message_stop truncation case.
    let (outcome, records, posts) =
        anthropic_cap_usage_matrix_case(start_usage, delta_usage).await?;
    assert_retryable_usage_failure(&outcome, &records, posts, "missing field `usage`");
    Ok(())
}

/// A `finish_reason=stop` frame arriving AFTER the length terminal must not
/// convert the failed turn into a success or trigger a resample.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_cap_terminal_error_is_not_overwritten_by_late_completed_frame() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
        chat_chunk(json!({"content": "late smuggled success"}), Some("stop")),
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "late completed after cap").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    assert_chat_wire_cap(&log.first_body());
    Ok(())
}

fn anthropic_frame(event: &str, mut data: Value) -> String {
    if let Some(object) = data.as_object_mut() {
        object.insert("type".into(), Value::from(event));
    }
    format!("event: {event}\ndata: {data}\n\n")
}

/// What a raw capped Chat stream does after the finish_reason=length chunk.
enum RawChatAfter {
    /// Keep the connection open, sending nothing further.
    HoldOpen,
}

/// Minimal raw SSE gateway: reads one request, replies with `frames`, then
/// applies `after`. Returns the base URI and the captured request bodies.
/// HoldOpen replies chunked WITHOUT the terminating zero-chunk and keeps the
/// connection open, so the client is genuinely waiting for more wire bytes.
async fn raw_chat_gateway(
    frames: String,
    after: RawChatAfter,
) -> Result<(String, tokio::task::JoinHandle<Vec<Value>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("gateway connection");
        let request = read_http_request(&mut socket).await.expect("read request");
        match after {
            RawChatAfter::HoldOpen => {
                let response = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                socket
                    .write_all(response.as_bytes())
                    .await
                    .expect("write head");
                let chunk = format!("{:x}\r\n{}\r\n", frames.len(), frames);
                socket
                    .write_all(chunk.as_bytes())
                    .await
                    .expect("write chunk");
                socket.flush().await.expect("flush chunk");
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
        request
    });
    Ok((format!("http://{address}"), handle))
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Result<Vec<Value>> {
    let mut data = Vec::new();
    let header_end = loop {
        let mut chunk = [0u8; 4096];
        let read = socket.read(&mut chunk).await.context("read request")?;
        anyhow::ensure!(read != 0, "client closed before sending the request");
        data.extend_from_slice(&chunk[..read]);
        if let Some(index) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = std::str::from_utf8(&data[..header_end]).context("request headers")?;
    let length = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then_some(value.trim().to_string())
        })
        .context("request Content-Length")?
        .parse::<usize>()
        .context("parse request Content-Length")?;
    while data.len() < header_end + length {
        let mut chunk = [0u8; 4096];
        let read = socket.read(&mut chunk).await.context("read request body")?;
        anyhow::ensure!(read != 0, "client closed mid-request");
        data.extend_from_slice(&chunk[..read]);
    }
    Ok(vec![
        serde_json::from_slice(&data[header_end..header_end + length]).context("body json")?,
    ])
}

/// A Chat wire that ends right after its `finish_reason` chunk delivered its
/// terminal even without `[DONE]` — MiniMax-M3's dialect never sends the
/// sentinel — so the turn reports the cap error and core does not resample.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_cap_finish_chunk_without_done_still_reports_the_cap() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
    ]);
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "chat cap without done").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    assert_chat_wire_cap(&log.first_body());
    Ok(())
}

/// A Chat wire cut before any `finish_reason` has NOT delivered its terminal:
/// rig reports the truncation, core retries it within the stream budget, and
/// the turn never claims a reply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_wire_cut_before_finish_reason_is_retryable_truncation() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let body = sse(&[chat_chunk(
        json!({"role": "assistant", "content": "partial answer"}),
        None,
    )]);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let captured: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
    let seen = std::sync::Arc::clone(&captured);
    let gateway = tokio::spawn(async move {
        let mut served = 0usize;
        loop {
            let (mut socket, _) = listener.accept().await.expect("gateway connection");
            let request = read_http_request(&mut socket).await.expect("read request");
            seen.lock().expect("record request").extend(request);
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len(),
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write head");
            socket
                .write_all(body.as_bytes())
                .await
                .expect("write frames");
            socket.flush().await.expect("flush frames");
            socket
                .shutdown()
                .await
                .expect("close before any finish_reason");
            served += 1;
            if served == 3 {
                return served;
            }
        }
    });
    let (test, _env) = cap_test_instance(&format!("http://{address}"), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "chat wire truncation").await?;
    let served = tokio::time::timeout(Duration::from_secs(10), gateway)
        .await
        .map_err(|_| anyhow::anyhow!("gateway did not observe the expected attempts"))?
        .expect("gateway join");
    let count = captured.lock().expect("captured").len();
    assert_eq!((served, count), (3, 3), "1 attempt + 2 stream retries");
    let terminal = outcome
        .turn_error
        .as_deref()
        .context("truncated wire must end in an error")?;
    assert!(
        terminal.contains("the reply ended before the provider ended it"),
        "the failure must be rig's truncation class, not a success or cap error: {terminal}"
    );
    assert!(
        !terminal.contains("Output token limit reached"),
        "a wire cut before its terminal must not claim the cap error: {terminal}"
    );
    assert_eq!(
        outcome.completed_tool_items,
        Vec::<String>::new(),
        "no tool may complete on a truncated wire"
    );
    assert_eq!(outcome.exec_begun, 0);
    Ok(())
}

/// V-D2-1: a usage-only chunk arriving AFTER the `finish_reason=length`
/// chunk but before `[DONE]` — the wire order several gateways use — must
/// still ride the cap terminal's presence-preserving report. The wire check
/// observes every frame that flows, and rig publishes its final record at the
/// turn's terminal (`[DONE]`, or a `finish_reason` and then EOF), so the
/// snapshot the cap error carries includes the late chunk; an explicit zero
/// stays zero and unreported counters stay absent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_cap_usage_only_chunk_after_length_finish_is_retained() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let late_usage = json!({
        "id": "chatcmpl-cap", "object": "chat.completion.chunk", "created": 1,
        "model": "cap-test", "choices": [],
        "usage": {
            "prompt_tokens": 6,
            "completion_tokens": 64,
            "prompt_tokens_details": {"cached_tokens": 0},
            "total_tokens": 70
        }
    });
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "late usage answer"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
        late_usage,
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) =
        cap_test_instance_with(&server.uri(), WireApi::Chat, /*cap_partial*/ true).await?;
    let outcome = run_turn_until_complete(&test, "chat late usage chunk").await?;
    assert_cap_terminal(&outcome, 1, "late usage answer");
    assert_eq!(log.posts(), 1, "no resample");
    let partial = &outcome.cap_partials[0];
    let reported = partial
        .reported_usage
        .as_ref()
        .expect("the late usage-only chunk rides the cap terminal");
    assert_eq!(
        (
            reported.counts.input_tokens,
            reported.counts.output_tokens,
            reported.counts.cached_input_tokens,
            reported.counts.total_tokens,
        ),
        (Some(6), Some(64), Some(0), Some(70)),
        "explicit zero presence is preserved, reported counters are not lost"
    );
    assert_eq!(
        (
            reported.counts.cache_write_input_tokens,
            reported.counts.reasoning_output_tokens
        ),
        (None, None),
        "the Chat wire reports neither counter; absence stays absent"
    );
    assert_eq!(
        reported.completeness,
        codex_protocol::protocol::UsageCompleteness::Incomplete,
        "without cache-write/reasoning counters the report is incomplete, not normalized"
    );
    Ok(())
}

/// A primary-choice delta arriving after the first Chat terminal chunk must
/// be dropped, not spliced into the visible partial: the first terminal is
/// the authoritative one, and content past it never reaches the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_late_primary_chunk_after_length_finish_is_dropped() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "real partial"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
        chat_chunk(
            json!({"role": "assistant", "content": "ghost continuation"}),
            None,
        ),
    ]) + "data: [DONE]\n\n";
    let log = mount_capturing_response(&server, "/v1/chat/completions", body).await?;
    let (test, _env) = cap_test_instance(&server.uri(), WireApi::Chat).await?;
    let outcome = run_turn_until_complete(&test, "chat late primary chunk").await?;
    assert_cap_terminal(&outcome, 1, "real partial");
    assert_eq!(log.posts(), 1, "no resample");
    assert!(
        !outcome.agent_deltas.contains("ghost"),
        "content after the first terminal must never surface: {:?}",
        outcome.agent_deltas
    );
    Ok(())
}

/// Documented boundary: a Chat gateway that stalls after the finish chunk
/// (connection open, no `[DONE]`) has not delivered its terminal on the wire,
/// so the stream costs the idle budget and fails — it must NOT report
/// success or the cap error, and with stream retries 0 no resample follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_stalled_stream_after_length_chunk_costs_the_idle_budget() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let body = sse(&[
        chat_chunk(
            json!({"role": "assistant", "content": "partial cap answer"}),
            None,
        ),
        chat_chunk(json!({}), Some("length")),
    ]);
    let (base_url, gateway) = raw_chat_gateway(body, RawChatAfter::HoldOpen).await?;
    // The raw gateway accepts one connection only. Disable retries in the
    // provider so the fixture and the documented boundary agree: one stalled
    // attempt costs one idle budget, and no retry is sent to a fixture that
    // cannot serve it. The idle budget is 5s; the stalled stream must not be
    // reported as success or as a delivered cap terminal, and must not hang
    // past the idle budget.
    let mut provider = output_cap_provider(&base_url, WireApi::Chat);
    provider.stream_max_retries = Some(0);
    provider.request_max_retries = Some(0);
    let server = MockServer::start().await;
    let test = test_codex()
        .with_auth_manager(codex_login::test_support::auth_manager_from_optional_auth(
            /*auth*/ None,
        ))
        .with_config(move |config| {
            config.model_provider = provider;
        })
        .build_with_auto_env(&server)
        .await?;
    let started = std::time::Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(25),
        run_turn_until_complete(&test, "idle after cap terminal"),
    )
    .await
    .context("stalled stream must fail within the idle budget")??;
    let elapsed = started.elapsed();
    gateway.abort();
    assert!(
        outcome.final_agent_message.is_none(),
        "a stalled stream must not complete successfully"
    );
    let terminal = outcome
        .turn_error
        .as_deref()
        .context("a stalled stream must end in a turn error")?;
    assert!(
        !terminal.contains("Output token limit reached"),
        "an undelivered terminal must not claim the cap error: {terminal}"
    );
    assert!(
        elapsed >= Duration::from_millis(4500),
        "the idle budget must elapse (took {elapsed:?})"
    );
    assert!(
        elapsed < Duration::from_secs(25),
        "the failure must stay bounded by the idle budget (took {elapsed:?})"
    );
    assert_eq!(outcome.agent_deltas, "partial cap answer");
    Ok(())
}

/// The Anthropic wrapper holds the stop_reason terminal until `message_stop`
/// (truncation detection): a wire that dies after `stop_reason=max_tokens`
/// but before `message_stop` is a truncated stream, NOT a delivered cap
/// terminal — core may resample it. Pins the documented boundary.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_cap_stop_reason_without_message_stop_is_retryable_truncation() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let frames = format!(
        "{}{}{}{}",
        anthropic_frame(
            "message_start",
            json!({"message": {"id": "msg_cut", "type": "message", "role": "assistant", "content": [], "model": "cap-test", "stop_reason": null, "usage": {"input_tokens": 4, "output_tokens": 0}}})
        ),
        anthropic_frame(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "text", "text": ""}})
        ),
        anthropic_frame(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "text_delta", "text": "cut short"}})
        ),
        anthropic_frame(
            "message_delta",
            json!({"delta": {"stop_reason": "max_tokens", "stop_sequence": null}, "usage": {"output_tokens": 64}})
        ),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let captured: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
    let seen = std::sync::Arc::clone(&captured);
    let gateway = tokio::spawn(async move {
        let mut served = 0usize;
        loop {
            let (mut socket, _) = listener.accept().await.expect("gateway connection");
            let request = read_http_request(&mut socket).await.expect("read request");
            seen.lock().expect("record request").extend(request);
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                frames.len(),
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write head");
            socket
                .write_all(frames.as_bytes())
                .await
                .expect("write frames");
            socket.flush().await.expect("flush frames");
            socket.shutdown().await.expect("close without message_stop");
            served += 1;
            if served == 3 {
                return served;
            }
        }
    });
    let (test, _env) = cap_test_instance(&format!("http://{address}"), WireApi::Anthropic).await?;
    let outcome = run_turn_until_complete(&test, "anthropic wire truncation").await?;
    let served = tokio::time::timeout(Duration::from_secs(10), gateway)
        .await
        .map_err(|_| anyhow::anyhow!("gateway did not observe the expected attempts"))?
        .expect("gateway join");
    let count = captured.lock().expect("captured").len();
    assert_eq!((served, count), (3, 3), "1 attempt + 2 stream retries");
    let terminal = outcome
        .turn_error
        .as_deref()
        .context("truncated wire must end in an error")?;
    assert!(
        terminal.contains("ended before its SSE terminal"),
        "the failure must be the truncation class, not a success or cap error: {terminal}"
    );
    assert!(
        !terminal.contains("Output token limit reached"),
        "an undelivered terminal must not claim the cap error: {terminal}"
    );
    assert_eq!(
        outcome.agent_deltas, "cut shortcut shortcut short",
        "each resample streams its own partial deltas"
    );
    Ok(())
}

/// Cap terminal × post-model hook junction (2026-10-22 acceptance): a bridged
/// Anthropic provider whose turn exhausts the output cap must fire
/// PostModelRequest exactly once with the failure status and the cap error
/// text, while the non-zero retry budgets pay for no second sample. The
/// hooks suite covers PostModelRequest on the native Responses wire; this
/// pins the same contract on the bridge cap path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn anthropic_cap_terminal_fires_post_model_hook_once_without_resampling() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = MockServer::start().await;
    let body = format!(
        "{}{}{}{}",
        anthropic_frame(
            "message_start",
            json!({"message": {"id": "msg_cap_hook", "type": "message", "role": "assistant", "content": [], "model": "cap-test", "stop_reason": null, "usage": {"input_tokens": 4, "output_tokens": 0}}})
        ),
        anthropic_frame(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "text", "text": ""}})
        ),
        anthropic_frame(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "text_delta", "text": "partial cap answer"}})
        ),
        anthropic_frame(
            "message_delta",
            json!({"delta": {"stop_reason": "max_tokens", "stop_sequence": null}, "usage": {"output_tokens": 64}})
        ),
    ) + "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let log = mount_capturing_response(&server, "/v1/messages", body).await?;
    let provider = output_cap_provider(&server.uri(), WireApi::Anthropic);
    let test = test_codex()
        .with_pre_build_hook(|home| {
            core_test_support::hooks::write_lifecycle_hooks(
                home,
                &["PreModelRequest", "PostModelRequest"],
            )
            .expect("write lifecycle hooks");
        })
        .with_auth_manager(codex_login::test_support::auth_manager_from_optional_auth(
            /*auth*/ None,
        ))
        .with_config(move |config| {
            config.model_provider = provider;
            core_test_support::hooks::trust_discovered_hooks(config);
        })
        .build_with_auto_env(&server)
        .await?;
    let outcome = run_turn_until_complete(&test, "hit the cap with hooks installed").await?;
    assert_cap_terminal(&outcome, log.posts(), "partial cap answer");
    assert_eq!(log.first_body()["max_tokens"], json!(64));
    let post = core_test_support::hooks::wait_for_hook_inputs(
        test.codex_home_path(),
        "PostModelRequest",
        /*count*/ 1,
    )
    .await?;
    assert_eq!(post.len(), 1, "the cap terminal reports one model request");
    assert_eq!(post[0]["status"], "failed");
    let error = post[0]["error"]
        .as_str()
        .context("the cap error reaches the hook")?;
    assert!(
        error.contains("Output token limit reached"),
        "unexpected hook error: {error}"
    );
    let usage = &post[0]["token_usage"];
    assert!(
        usage.is_object(),
        "the typed cap branch must report the accounted usage to PostModelRequest: {usage}"
    );
    assert_eq!(usage["input_tokens"], json!(4));
    assert_eq!(usage["output_tokens"], json!(64));
    Ok(())
}
