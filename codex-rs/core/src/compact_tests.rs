use super::*;
use crate::session::tests::make_session_and_context_with_auth_and_config_and_rx;
use crate::tools::context::ToolCallSource;
use crate::tools::context::ToolPayload;
use crate::tools::router::ToolCall;
use codex_code_mode::CellId;
use codex_features::Feature;
use codex_history::CodexHarnessMetadata;
use codex_history::ResponseItemEnvelope;
use codex_login::CodexAuth;
use codex_model_provider_info::ModelProviderInfo;
use codex_protocol::ResponseItemId;
use codex_protocol::models::ContentItemKind;
use codex_protocol::models::ContentItemMetadata;
use codex_protocol::models::DEFAULT_IMAGE_DETAIL;
use codex_protocol::models::ExecutedToolCall;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::ImageReference;
use codex_protocol::models::InternalChatMessageMetadataPassthrough;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::ItemStartedEvent;
use codex_tools::ToolName;
use core_test_support::responses;
use core_test_support::skip_if_no_network;
use pretty_assertions::assert_eq;
use serde_json::json;
use test_case::test_case;

#[test_case(true; "metadata enabled")]
#[test_case(false; "metadata disabled after capture")]
#[tokio::test]
async fn local_compaction_retries_preserve_instructions_and_tool_metadata(
    metadata_enabled: bool,
) -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    // Fork routing: a provider without a first-party `provider_id` routes
    // through the model bridge, which the test binary does not enable. Mark it
    // first-party like the built-in "openai" entry (same pattern as
    // `compact_remote_v2_installation_tests`) so the native Responses
    // transport streams straight to the mock server.
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    let (session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            config.model_provider.supports_websockets = false;
            config
                .features
                .enable(Feature::ExecutedToolCallMetadata)
                .expect("enable tool-call metadata");
        },
    )
    .await;

    // Retries trim the original prefix and early user messages.
    let mut items = vec![
        ContextualUserFragment::into(BaseInstructionsFragment("Window A".to_string())),
        user_message("First turn"),
        user_message("Rebuilt context"),
        user_message("Update the plan"),
    ];
    for index in 0..300 {
        let call_id = format!("direct-{index}");
        let arguments = json!({"plan": [{"step": "x".repeat(7 * 1024), "status": "completed"}]});
        assert!(serde_json::to_vec(&arguments)?.len() < 8 * 1024);
        items.push(ResponseItem::FunctionCall {
            status: None,
            encrypted_content: None,
            id: None,
            name: "update_plan".to_string(),
            namespace: None,
            arguments: arguments.to_string(),
            encrypted_function_args: None,
            call_id: call_id.clone(),
            internal_chat_message_metadata_passthrough: None,
        });
        let mut output = ResponseItem::FunctionCallOutput {
            id: None,
            call_id: Some(call_id),
            name: None,
            namespace: None,
            output: FunctionCallOutputPayload::from_text("Plan updated".to_string()),
            internal_chat_message_metadata_passthrough: Some(
                InternalChatMessageMetadataPassthrough {
                    turn_id: Some("metadata-canary".to_string()),
                    create_time: Some(123.into()),
                    ..Default::default()
                },
            ),
        };
        output.append_executed_tool_calls(vec![ExecutedToolCall::new(
            "update_plan".to_string(),
            arguments,
        )]);
        output.mark_tool_calls_complete();
        items.push(output);
    }
    let cell = CellId::new("local-compaction-cell".to_string());
    let nested_call = ExecutedToolCall::new("nested_tool".to_string(), json!({}));
    let recorder = &session.services.executed_tool_calls;
    recorder.start_cell(&cell, "exec");
    recorder.record_tool_call(
        &ToolCall {
            tool_name: ToolName::plain("nested_tool"),
            call_id: "nested".to_string(),
            payload: ToolPayload::Function {
                arguments: "{}".to_string(),
            },
            encrypted_function_args: None,
            native_call: None,
        },
        &ToolCallSource::CodeMode {
            cell_id: cell.as_str().to_string(),
            runtime_tool_call_id: "nested".to_string(),
        },
        &StepContext::for_test(Arc::clone(&turn)),
    );
    recorder.finish_cell_recording(&cell);
    items.push(serde_json::from_value(json!({
        "type": "custom_tool_call", "call_id": "exec", "name": "exec", "input": "",
    }))?);
    items.push(serde_json::from_value(json!({
        "type": "custom_tool_call_output", "call_id": "exec", "output": "done",
    }))?);
    session
        .record_conversation_items(&turn, turn.model_info(), &items)
        .await;
    let live_history = session.clone_history().await;
    let mut expected_code_mode_output = live_history
        .raw_items()
        .find(|item| matches!(item, ResponseItem::CustomToolCallOutput { .. }))
        .expect("Code Mode output recorded")
        .clone();
    if metadata_enabled {
        expected_code_mode_output.append_executed_tool_calls(vec![nested_call]);
        expected_code_mode_output.set_tool_call_cell_id("exec");
        expected_code_mode_output.mark_tool_calls_complete();
    }
    let outputs = live_history
        .raw_items()
        .filter_map(|item| match item {
            ResponseItem::FunctionCallOutput { .. } => Some(serde_json::to_value(item)),
            _ => None,
        })
        .collect::<serde_json::Result<Vec<_>>>()?;
    assert_eq!(outputs.len(), 300);
    let metadata_bytes: usize = outputs
        .iter()
        .map(|item| {
            serde_json::to_vec(&item["internal_chat_message_metadata_passthrough"])
                .unwrap()
                .len()
        })
        .sum();
    // Compaction does not rebudget source records as a normal inference request.
    // Passthrough bytes are also excluded from model token estimates.
    assert!(metadata_bytes > 2 * 1024 * 1024);

    if !metadata_enabled {
        let current_config = session.get_config().await;
        let mut config = current_config.as_ref().clone();
        config.features.disable(Feature::ExecutedToolCallMetadata)?;
        let _ = session.refresh_runtime_config(current_config, config).await;
    }

    let failed = responses::sse_failed("failed", "context_length_exceeded", "Context too long");
    let mock = responses::mount_sse_sequence(
        &server,
        vec![
            failed.clone(),
            failed,
            responses::sse(vec![
                responses::ev_assistant_message("summary", "The prior calls finished."),
                responses::ev_completed("compact-response"),
            ]),
        ],
    )
    .await;
    let step = session
        .capture_step_context(turn, &tokio_util::sync::CancellationToken::new())
        .await?;
    let world_state = Arc::new(
        session
            .build_world_state_for_step(&step, /*new_window*/ true)
            .await?,
    );
    // OpenAI identity keeps the client from removing passthrough for compatibility.
    run_compact_task(
        Arc::clone(&session),
        step,
        world_state,
        vec![UserInput::Text {
            text: "Summarize the conversation.".to_string(),
            text_elements: Vec::new(),
        }],
    )
    .await?;

    let requests = mock.requests();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.message_input_texts("developer").into_iter().next())
            .collect::<Vec<_>>(),
        [
            Some("Window A".to_string()),
            Some("Window A".to_string()),
            Some("Window A".to_string())
        ],
    );
    for request in &requests {
        assert!(request.inputs_of_type("compaction_trigger").is_empty());
        assert_eq!(
            request.custom_tool_call_output("exec"),
            serde_json::to_value(&expected_code_mode_output)?,
        );
    }
    for mut output in outputs {
        if !metadata_enabled {
            let metadata = output["internal_chat_message_metadata_passthrough"]
                .as_object_mut()
                .expect("source metadata");
            metadata.remove("executed_tool_calls");
            metadata.remove("tool_calls_complete");
        }
        let call_id = output["call_id"].as_str().expect("source call id");
        for request in &requests {
            let compact_output = request.function_call_output(call_id);
            assert_eq!(compact_output["output"], json!("Plan updated"));
            assert_eq!(
                compact_output["internal_chat_message_metadata_passthrough"],
                output["internal_chat_message_metadata_passthrough"]
            );
        }
    }
    let compacted_history = session.clone_history().await;
    let expected_summary = format!("{SUMMARY_PREFIX}\nThe prior calls finished.");
    assert!(compacted_history.raw_items().any(|item| {
        matches!(item, ResponseItem::Message { role, content, .. }
            if role == "user"
                && content_items_to_text(content).as_deref() == Some(expected_summary.as_str()))
    }));
    Ok(())
}

/// Fork (nuwax-codex, 2026-12-18): a compaction sampling that hits the output
/// cap must return the structured cap error and leave the conversation
/// untouched. The typed recovery signal must never be collected as an
/// ordinary summary/message item or written as a checkpoint.
#[tokio::test]
async fn compaction_output_cap_does_not_replace_history() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    let (session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            config.model_provider.supports_websockets = false;
        },
    )
    .await;
    let original = user_message("Keep this original question");
    session
        .record_conversation_items(&turn, turn.model_info(), &[original])
        .await;
    let before: Vec<ResponseItem> = session.clone_history().await.raw_items().cloned().collect();
    let body = responses::sse(vec![
        responses::ev_message_item_added("msg_partial", ""),
        responses::ev_output_text_delta("partial summary that must not persist"),
        json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_compact_cut",
                "incomplete_details": {"reason": "max_output_tokens"},
                "usage": {"input_tokens": 2, "output_tokens": 10, "total_tokens": 12},
                "output": [{
                    "type": "message", "id": "msg_partial", "role": "assistant",
                    "status": "incomplete",
                    "content": [{"type": "output_text", "text": "partial summary that must not persist"}]
                }]
            }
        }),
    ]);
    let mock = responses::mount_sse_once(&server, body).await;
    let step = session
        .capture_step_context(turn, &tokio_util::sync::CancellationToken::new())
        .await?;
    let world_state = Arc::new(
        session
            .build_world_state_for_step(&step, /*new_window*/ true)
            .await?,
    );
    let result = run_compact_task(
        Arc::clone(&session),
        step,
        world_state,
        vec![UserInput::Text {
            text: "Summarize the conversation.".to_string(),
            text_elements: Vec::new(),
        }],
    )
    .await;
    let err = result.expect_err("a capped compaction must fail, not save a partial summary");
    assert!(
        matches!(err.details(), CodexErrorDetails::CapExhausted { .. }),
        "the compaction keeps the structured output cap error: {err:?}"
    );
    assert_eq!(
        mock.requests().len(),
        1,
        "the capped attempt is not retried"
    );
    let after: Vec<ResponseItem> = session.clone_history().await.raw_items().cloned().collect();
    assert_eq!(
        after, before,
        "a capped compaction must not replace or append conversation history"
    );
    assert!(
        !serde_json::to_string(&after)?.contains("partial summary that must not persist"),
        "the cut summary must never enter a checkpoint"
    );
    Ok(())
}

/// Extreme downshift (FORK.md §5.3): a conversation that grew to ~800K tokens
/// must survive migration onto a 32K llama.cpp-class window. One migration
/// pass hides at most `migration_compact_max_ranges` spans of `max_span`
/// tokens, so the first pass cannot finish the job alone; repeated passes
/// (one per turn) must keep every summary request inside the target window
/// and converge to the history budget.
#[tokio::test]
async fn migration_compact_extreme_800k_history_converges_into_32k_window() -> anyhow::Result<()> {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    skip_if_no_network!(Ok(()));
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    // Fork routing: without a first-party provider_id the request would route
    // through the model bridge, which the test binary does not enable.
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    let (session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            config.model_context_window = Some(32_768);
        },
    )
    .await;

    // ~800K tokens: 400 user messages x 8,000 bytes (4 bytes/token estimate).
    let mut items = Vec::with_capacity(401);
    items.push(user_message("First turn"));
    for index in 0..400 {
        items.push(user_message(&format!(
            "turn {index}: {}",
            "context payload ".repeat(500)
        )));
    }
    session
        .record_conversation_items(&turn, turn.model_info(), &items)
        .await;
    let initial_tokens = session
        .clone_history()
        .await
        .estimate_token_count(turn.as_ref())
        .unwrap_or(0);
    assert!(
        (780_000..=820_000).contains(&initial_tokens),
        "expected ~800K tokens of history, estimated {initial_tokens}"
    );

    // Unlimited SSE responder: every summarization request returns a short
    // summary with a unique response id, and records its (decompressed) body
    // so the test can assert each request fits the target window including
    // the reserved output.
    #[derive(Default, Clone)]
    struct MigrationSummaries(Arc<MigrationSummariesInner>);
    #[derive(Default)]
    struct MigrationSummariesInner {
        calls: AtomicUsize,
        bodies: std::sync::Mutex<Vec<Vec<u8>>>,
    }
    impl MigrationSummaries {
        fn request_count(&self) -> usize {
            self.0.calls.load(Ordering::SeqCst)
        }
        /// Decoded request bodies in call order (zstd content-encoding
        /// transparently decompressed).
        fn bodies(&self) -> Vec<Vec<u8>> {
            self.0.bodies.lock().expect("bodies lock").clone()
        }
    }
    impl wiremock::Respond for MigrationSummaries {
        fn respond(&self, request: &wiremock::Request) -> wiremock::ResponseTemplate {
            let call = self.0.calls.fetch_add(1, Ordering::SeqCst);
            let encoding = request
                .headers
                .get("content-encoding")
                .and_then(|value| value.to_str().ok());
            let body = if encoding.is_some_and(|value| {
                value
                    .split(',')
                    .any(|entry| entry.trim().eq_ignore_ascii_case("zstd"))
            }) {
                zstd::stream::decode_all(std::io::Cursor::new(&request.body))
                    .expect("decode zstd request body")
            } else {
                request.body.clone()
            };
            self.0.bodies.lock().expect("bodies lock").push(body);
            let body = responses::sse(vec![
                responses::ev_assistant_message("summary", "Older history summarized."),
                responses::ev_completed(&format!("migration-summary-{call}")),
            ]);
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        }
    }
    let recorder = MigrationSummaries::default();
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .respond_with(recorder.clone())
        .mount(&server)
        .await;

    let budget = {
        let status =
            crate::session::context_window::context_window_token_status(&session, &turn).await;
        let window = status.full_context_window_limit.expect("window limit");
        let history_tokens = session
            .clone_history()
            .await
            .estimate_token_count(turn.as_ref())
            .unwrap_or(0);
        let prefix = status
            .active_context_tokens
            .saturating_sub(history_tokens)
            .max(0);
        (window as f64 * session.get_config().await.migration_compact.ratio) as i64 - prefix - 2_048
    };
    assert!(budget > 0, "history budget must be positive, got {budget}");

    // One pass must not finish the job: it is capped at max_ranges spans.
    let cancellation = tokio_util::sync::CancellationToken::new();
    let replaced =
        run_migration_compact_task(Arc::clone(&session), Arc::clone(&turn), &cancellation).await;
    assert_eq!(
        replaced,
        crate::compact::MigrationOutcome::StillOverBudget,
        "the first pass replaces history but cannot converge alone"
    );
    let requests_after_first_pass = recorder.request_count();
    assert_eq!(
        requests_after_first_pass,
        session.get_config().await.migration_compact.max_ranges as usize,
        "one migration pass issues exactly max_ranges summary requests"
    );
    let tokens_after_first_pass = session
        .clone_history()
        .await
        .estimate_token_count(turn.as_ref())
        .unwrap_or(0);
    assert!(
        tokens_after_first_pass > budget,
        "one pass cannot squeeze ~800K tokens into a 32K window: {} > {budget}",
        tokens_after_first_pass
    );

    // Repeated passes (as run_turn loops them within one turn) must converge
    // and never exceed the window.
    let mut passes = 1usize;
    loop {
        passes += 1;
        let requests_before = recorder.request_count();
        let outcome =
            run_migration_compact_task(Arc::clone(&session), Arc::clone(&turn), &cancellation)
                .await;
        assert_ne!(
            outcome,
            crate::compact::MigrationOutcome::Cancelled,
            "no cancellation in this test"
        );
        let new_requests = recorder.request_count() - requests_before;
        let history_tokens = session
            .clone_history()
            .await
            .estimate_token_count(turn.as_ref())
            .unwrap_or(0);
        if new_requests == 0 {
            assert!(
                history_tokens <= budget,
                "converged pass found history over budget: {history_tokens} > {budget}"
            );
            break;
        }
        assert!(passes < 200, "migration compaction did not converge");
    }

    // Every summary request must fit the 32K window including its reserved
    // output, under the same 4 bytes/token estimate the budget uses: the
    // decoded request body upper-bounds the model-visible input (history
    // slice + instructions + tool payload), and `max_output_tokens` must be
    // the reserved 2,048 so the wire request cannot outgrow the reservation.
    for (index, body) in recorder.bodies().iter().enumerate() {
        let request: serde_json::Value = serde_json::from_slice(body)
            .unwrap_or_else(|error| panic!("request {index} is not JSON: {error}"));
        assert_eq!(
            request["max_output_tokens"],
            serde_json::json!(2_048),
            "summary request {index} must cap output at the reserved budget"
        );
        let input_tokens = body.len().div_ceil(4) as i64;
        let total = input_tokens + 2_048;
        assert!(
            total <= 32_768,
            "summary request {index}: input ≈{input_tokens} + output 2048 = {total} tokens exceeds the 32K window"
        );
    }
    let final_tokens = session
        .clone_history()
        .await
        .estimate_token_count(turn.as_ref())
        .unwrap_or(0);
    eprintln!(
        "migration compaction: {initial_tokens} -> {final_tokens} tokens over {passes} passes, {} summary requests, budget {budget}",
        recorder.request_count()
    );
    assert!(final_tokens <= budget);
    Ok(())
}

/// Recorded gateway bodies for the degraded-downshift fixtures.
#[derive(Default)]
struct WindowedGatewayShared {
    bodies: std::sync::Mutex<Vec<(bool, Vec<u8>)>>,
}

impl WindowedGatewayShared {
    fn snapshot(&self) -> Vec<(bool, Vec<u8>)> {
        self.bodies.lock().expect("bodies lock").clone()
    }
}

/// Shared fixture for the degraded-downshift turns (downshift plan 2026-11-08):
/// a session whose ~500K-token assistant history sits on a 32K window, driven
/// through a full `run_turn` against a loopback gateway that rejects every
/// request whose input does not fit (same 4 bytes/token estimate).
async fn degraded_downshift_fixture(
    configure: impl FnOnce(&mut crate::config::Config) + Clone + Send + 'static,
    summary_behaviour: fn(&str) -> bool, // true = accept, false = fail summaries
) -> anyhow::Result<(
    Arc<Session>,
    Arc<TurnContext>,
    async_channel::Receiver<codex_protocol::protocol::Event>,
    std::sync::Arc<WindowedGatewayShared>,
    wiremock::MockServer,
    tokio_util::sync::CancellationToken,
)> {
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    provider.capabilities = Some(codex_model_provider_info::ModelProviderCapabilities {
        remote_compaction: Some(codex_model_provider_info::RemoteCompactionSupport::Unsupported),
        ..Default::default()
    });
    let (session, turn, events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            config.model_context_window = Some(32_768);
            let _ = config.features.disable(Feature::TokenBudget);
            configure(config);
        },
    )
    .await;

    // ~500K tokens of bulky assistant history plus a recent user fact. The
    // volume guarantees the per-turn migration pass cap (32 passes x 1 span)
    // cannot converge, forcing the degraded trim.
    let mut items = Vec::with_capacity(252);
    for index in 0..250 {
        items.push(assistant_filler(index));
    }
    items.push(user_message(
        "recent fact: keep-this-recent-fact for the final answer",
    ));
    session
        .record_conversation_items(&turn, turn.model_info(), &items)
        .await;

    struct GatewayResponder {
        shared: std::sync::Arc<WindowedGatewayShared>,
        accept_summaries: bool,
    }
    impl wiremock::Respond for GatewayResponder {
        fn respond(&self, request: &wiremock::Request) -> wiremock::ResponseTemplate {
            let encoding = request
                .headers
                .get("content-encoding")
                .and_then(|value| value.to_str().ok());
            let body = if encoding.is_some_and(|value| {
                value
                    .split(',')
                    .any(|entry| entry.trim().eq_ignore_ascii_case("zstd"))
            }) {
                zstd::stream::decode_all(std::io::Cursor::new(&request.body))
                    .expect("decode zstd request body")
            } else {
                request.body.clone()
            };
            let text = String::from_utf8_lossy(&body);
            let is_summary = text.contains("CONTEXT CHECKPOINT COMPACTION");
            let fits = body.len() as i64 / 4 + 2_048 <= 32_768;
            let accept = fits && (!is_summary || self.accept_summaries);
            self.shared
                .bodies
                .lock()
                .expect("bodies lock")
                .push((accept, body));
            let body = if accept {
                responses::sse(vec![
                    responses::ev_assistant_message("message", "turn result"),
                    responses::ev_completed("gateway-response"),
                ])
            } else if is_summary {
                responses::sse_failed("failed", "server_error", "summary unavailable")
            } else {
                responses::sse_failed("failed", "context_length_exceeded", "Context too long")
            };
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        }
    }
    let shared = std::sync::Arc::new(WindowedGatewayShared::default());
    let accept = summary_behaviour("accept");
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .respond_with(GatewayResponder {
            shared: std::sync::Arc::clone(&shared),
            accept_summaries: accept,
        })
        .mount(&server)
        .await;
    let cancellation = tokio_util::sync::CancellationToken::new();
    Ok((session, turn, events, shared, server, cancellation))
}

fn assistant_filler(index: usize) -> ResponseItem {
    ResponseItem::Message {
        id: None,
        encrypted_content: None,
        status: None,
        role: "assistant".to_string(),
        content: vec![ContentItem::OutputText {
            annotations: None,
            logprobs: None,
            text: format!("filler-payload-{index}: {}", "context payload ".repeat(500)),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    }
}

async fn drain_events(
    rx: &async_channel::Receiver<codex_protocol::protocol::Event>,
) -> Vec<EventMsg> {
    let mut messages = Vec::new();
    while let Ok(event) = rx.try_recv() {
        messages.push(event.msg);
    }
    messages
}

/// Pass-cap degradation (downshift plan, acceptance #2): bounded summaries
/// hit the per-turn cap without converging, so the oldest history is TRIMMED
/// on the target model. The turn still completes in the same turn, entirely
/// on accepted requests — the legacy whole-history compact never runs.
#[tokio::test]
async fn migration_cap_degrades_to_trim_and_completes_on_the_target_model() -> anyhow::Result<()> {
    let (session, turn, events, gateway, _server, cancellation) = degraded_downshift_fixture(
        |config| {
            config.migration_compact.max_ranges = 1;
        },
        |_| true,
    )
    .await?;

    let result = crate::session::turn::run_turn(
        Arc::clone(&session),
        Arc::clone(&turn),
        vec![crate::session::TurnInput::UserInput {
            metadata: Default::default(),
            content: vec![UserInput::Text {
                text: "what is the recent fact?".to_string(),
                text_elements: Vec::new(),
            }],
            client_id: None,
        }],
        &mut crate::session::turn::McpStartupRequirements::default(),
        None,
        cancellation.clone(),
    )
    .await;
    let reply = result.expect("the degraded turn must complete");
    assert!(
        reply.as_deref().is_some_and(|text| !text.is_empty()),
        "the target model answered in the same turn"
    );

    let bodies = gateway.snapshot();
    let rejected: usize = bodies.iter().filter(|(ok, _)| !ok).count();
    assert_eq!(
        rejected, 0,
        "every request fits the window: no legacy trim grinding, no old-model fallback"
    );
    let summaries = bodies
        .iter()
        .filter(|(_, body)| {
            std::str::from_utf8(body)
                .map(|text| text.contains("CONTEXT CHECKPOINT COMPACTION"))
                .unwrap_or(false)
        })
        .count();
    let inferences = bodies.len() - summaries;
    assert_eq!(
        inferences, 1,
        "exactly one inference request, on the target model"
    );
    // The per-turn cap is 32 passes of 1 range each.
    assert_eq!(summaries, 32, "the pass cap bound the summary budget");

    let final_request = String::from_utf8(
        bodies
            .iter()
            .filter(|(_, body)| {
                std::str::from_utf8(body)
                    .map(|text| !text.contains("CONTEXT CHECKPOINT COMPACTION"))
                    .unwrap_or(false)
            })
            .max_by_key(|(_, body)| body.len())
            .expect("inference request")
            .1
            .clone(),
    )
    .expect("utf8");
    assert!(
        final_request.contains("what is the recent fact?"),
        "the current input is preserved in full"
    );
    assert!(
        final_request.contains("keep-this-recent-fact"),
        "the retained tail keeps the recent fact"
    );
    assert!(
        !final_request.contains("filler-payload-0:"),
        "the oldest history was omitted"
    );

    // Exactly one user-visible notice for the omission, and the item that
    // announced the compaction must close with the id it opened: ACP closes its
    // tool call by item id, so a completion built from a fresh item leaves a
    // permanently in_progress call next to a stray completed one.
    let messages = drain_events(&events).await;
    let mut started_compactions = Vec::new();
    let mut completed_compactions = Vec::new();
    for msg in &messages {
        match msg {
            EventMsg::ItemStarted(ItemStartedEvent {
                item: TurnItem::ContextCompaction(item),
                ..
            }) => started_compactions.push(item.id.clone()),
            EventMsg::ItemCompleted(ItemCompletedEvent {
                item: TurnItem::ContextCompaction(item),
                ..
            }) => completed_compactions.push(item.id.clone()),
            _ => {}
        }
    }
    assert_eq!(
        started_compactions.len(),
        1,
        "one announced compaction for the pass"
    );
    assert_eq!(completed_compactions, started_compactions);
    let warnings: Vec<String> = messages
        .into_iter()
        .filter_map(|msg| match msg {
            EventMsg::Warning(warning) => Some(warning.message),
            _ => None,
        })
        .collect();
    let omission_notices: Vec<&String> = warnings
        .iter()
        .filter(|message| message.contains("omitted"))
        .collect();
    assert_eq!(
        omission_notices.len(),
        1,
        "one omission notice, everything else stays quiet: {warnings:?}"
    );

    // The current input is recorded exactly once.
    let history_texts: Vec<String> = session
        .clone_history()
        .await
        .raw_items()
        .filter_map(|item| match item {
            ResponseItem::Message { role, content, .. } if role == "user" => {
                content_items_to_text(content)
            }
            _ => None,
        })
        .collect();
    let occurrences = history_texts
        .iter()
        .filter(|text| text.contains("what is the recent fact?"))
        .count();
    assert_eq!(occurrences, 1, "the current input landed exactly once");
    Ok(())
}

/// Summary-failure degradation: when every summary request fails, the turn
/// still completes on the target model with the trimmed tail.
#[tokio::test]
async fn migration_summary_failure_degrades_to_trim_and_completes() -> anyhow::Result<()> {
    let (session, turn, _events, gateway, _server, cancellation) = degraded_downshift_fixture(
        |config| {
            config.migration_compact.max_ranges = 8;
        },
        |_| false,
    )
    .await?;

    let result = crate::session::turn::run_turn(
        Arc::clone(&session),
        Arc::clone(&turn),
        vec![crate::session::TurnInput::UserInput {
            metadata: Default::default(),
            content: vec![UserInput::Text {
                text: "what is the recent fact?".to_string(),
                text_elements: Vec::new(),
            }],
            client_id: None,
        }],
        &mut crate::session::turn::McpStartupRequirements::default(),
        None,
        cancellation.clone(),
    )
    .await;
    assert!(
        result.expect("the degraded turn completes").is_some(),
        "the target model answered in the same turn"
    );

    let bodies = gateway.snapshot();
    let rejected = bodies.iter().filter(|(ok, _)| !ok).count();
    assert!(
        rejected >= 1,
        "at least one summary attempt was rejected by the fixture"
    );
    // After the failed summaries, no further summary request is issued and
    // exactly one inference request (accepted) completes the turn.
    let accepted: Vec<&Vec<u8>> = bodies
        .iter()
        .filter(|(ok, _)| *ok)
        .map(|(_, body)| body)
        .collect();
    assert_eq!(accepted.len(), 1, "only the accepted inference remains");
    let final_request = String::from_utf8(accepted[0].clone()).expect("utf8");
    assert!(
        final_request.contains("what is the recent fact?")
            && final_request.contains("keep-this-recent-fact"),
        "the current input and the recent fact survive the trim"
    );
    assert!(
        !final_request.contains("CONTEXT CHECKPOINT COMPACTION"),
        "no summary prompt reaches the gateway after the failure"
    );
    Ok(())
}

/// Cancellation: a user stop before any sampling means no requests at all,
/// and the current input is recorded exactly once for replay.
#[tokio::test]
async fn cancelled_downshift_turn_sends_no_requests() -> anyhow::Result<()> {
    let (session, turn, _events, gateway, _server, cancellation) = degraded_downshift_fixture(
        |config| {
            config.migration_compact.max_ranges = 8;
        },
        |_| true,
    )
    .await?;
    cancellation.cancel();

    let result = crate::session::turn::run_turn(
        Arc::clone(&session),
        Arc::clone(&turn),
        vec![crate::session::TurnInput::UserInput {
            metadata: Default::default(),
            content: vec![UserInput::Text {
                text: "stop before anything runs".to_string(),
                text_elements: Vec::new(),
            }],
            client_id: None,
        }],
        &mut crate::session::turn::McpStartupRequirements::default(),
        None,
        cancellation.clone(),
    )
    .await;
    assert!(
        result.is_err(),
        "a cancelled turn must not return a model reply"
    );
    assert!(
        gateway.snapshot().is_empty(),
        "no summary or inference request leaves the host after cancellation"
    );
    let occurrences = session
        .clone_history()
        .await
        .raw_items()
        .filter_map(|item| match item {
            ResponseItem::Message { role, content, .. } if role == "user" => {
                content_items_to_text(content)
            }
            _ => None,
        })
        .filter(|text| text.contains("stop before anything runs"))
        .count();
    assert_eq!(
        occurrences, 1,
        "the cancelled input is preserved exactly once"
    );
    Ok(())
}

/// Necessary content alone exceeds the window: the turn fails with an
/// actionable error (naming the window) instead of a gateway rejection, and
/// the current input is preserved.
#[tokio::test]
async fn downshift_with_unfittable_necessary_content_fails_with_actionable_error()
-> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    provider.capabilities = Some(codex_model_provider_info::ModelProviderCapabilities {
        remote_compaction: Some(codex_model_provider_info::RemoteCompactionSupport::Unsupported),
        ..Default::default()
    });
    let (session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            // So small that instructions + margin + output reserve alone
            // overflow it, no matter what history is trimmed.
            config.model_context_window = Some(2_000);
            let _ = config.features.disable(Feature::TokenBudget);
        },
    )
    .await;
    session
        .record_conversation_items(
            &turn,
            turn.model_info(),
            &[user_message("some older context"), assistant_filler(0)],
        )
        .await;

    let result = crate::session::turn::run_turn(
        Arc::clone(&session),
        Arc::clone(&turn),
        vec![crate::session::TurnInput::UserInput {
            metadata: Default::default(),
            content: vec![UserInput::Text {
                text: "this cannot possibly fit".to_string(),
                text_elements: Vec::new(),
            }],
            client_id: None,
        }],
        &mut crate::session::turn::McpStartupRequirements::default(),
        None,
        tokio_util::sync::CancellationToken::new(),
    )
    .await;
    let error = result.expect_err("the turn must fail");
    let message = error.to_string();
    assert!(
        message.contains("context window even after omitting older history"),
        "the error names the window and the way out: {message}"
    );
    let occurrences = session
        .clone_history()
        .await
        .raw_items()
        .filter_map(|item| match item {
            ResponseItem::Message { role, content, .. } if role == "user" => {
                content_items_to_text(content)
            }
            _ => None,
        })
        .filter(|text| text.contains("this cannot possibly fit"))
        .count();
    assert_eq!(
        occurrences, 1,
        "the failed turn's input is preserved exactly once"
    );
    Ok(())
}

/// Fork regression (2026-11-09 review P1-1): a short instruction followed by a
/// huge tool result must be repaired by pruning the tool output, not rejected
/// as "necessary content exceeds the window" (the instruction is small).
#[tokio::test]
async fn midturn_degrade_prunes_tool_output_instead_of_failing_the_instruction()
-> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    provider.capabilities = Some(codex_model_provider_info::ModelProviderCapabilities {
        remote_compaction: Some(codex_model_provider_info::RemoteCompactionSupport::Unsupported),
        ..Default::default()
    });
    let (session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            config.model_context_window = Some(20_000);
            let _ = config.features.disable(Feature::TokenBudget);
        },
    )
    .await;
    session
        .record_conversation_items(
            &turn,
            turn.model_info(),
            &[
                user_message("list the files"),
                ResponseItem::FunctionCall {
                    status: None,
                    encrypted_content: None,
                    id: None,
                    name: "shell".to_string(),
                    namespace: None,
                    arguments: "{}".to_string(),
                    call_id: "call-1".to_string(),
                    encrypted_function_args: None,
                    internal_chat_message_metadata_passthrough: None,
                },
                ResponseItem::FunctionCallOutput {
                    id: None,
                    call_id: Some("call-1".to_string()),
                    name: None,
                    namespace: None,
                    output: FunctionCallOutputPayload::from_text("x".repeat(100_000)),
                    internal_chat_message_metadata_passthrough: None,
                },
            ],
        )
        .await;

    let outcome = crate::compact::degrade_history_to_target_window(
        &session,
        &turn,
        /*pending_input_tokens*/ 0,
        &tokio_util::sync::CancellationToken::new(),
        crate::compact::DegradeReason::CompactionOverflow,
        crate::compact::DegradeProtection::CurrentTurnInput,
        /*observed_window*/ None,
    )
    .await?;
    assert!(
        matches!(outcome, crate::compact::DegradeOutcome::Trimmed { .. }),
        "the tool output can be pruned, so this must not be NecessaryContentExceedsWindow: {outcome:?}"
    );

    let history = session.clone_history().await;
    let instruction = history.raw_items().any(|item| {
        matches!(
            item,
            ResponseItem::Message { role, content, .. }
                if role == "user"
                    && content.iter().any(|part| matches!(
                        part,
                        ContentItem::InputText { text } if text == "list the files"
                    ))
        )
    });
    assert!(
        instruction,
        "the instruction the turn is executing must survive"
    );
    let tool_output_chars = history.raw_items().find_map(|item| match item {
        ResponseItem::FunctionCallOutput { output, .. } => match &output.body {
            codex_protocol::models::FunctionCallOutputBody::Text(text) => {
                Some(text.chars().count())
            }
            _ => None,
        },
        _ => None,
    });
    assert!(
        tool_output_chars.is_some_and(|chars| chars < 20_000),
        "the retained tool output should be pruned, got {tool_output_chars:?} chars"
    );
    Ok(())
}

/// Review P2 (2026-11-09): repeated shrinking must produce the exact same
/// model-visible text live and after a reload — both paths share one projection
/// helper and the record carries the window sequence.
#[tokio::test]
async fn repeated_pruning_matches_between_live_history_and_replay() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    provider.capabilities = Some(codex_model_provider_info::ModelProviderCapabilities {
        remote_compaction: Some(codex_model_provider_info::RemoteCompactionSupport::Unsupported),
        ..Default::default()
    });
    let (mut session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            // Tuned against the ~20.7k-char base instructions (≈5.2k tokens):
            // necessary_budget ≈ 12_300 − 2×2048 − 5.2k ≈ 3k tokens, so five
            // initial-pruned outputs (~6.3k tokens together) still overflow and
            // force escalation rounds, while their stubs (~300 tokens) fit.
            config.model_context_window = Some(12_300);
            let _ = config.features.disable(Feature::TokenBudget);
        },
    )
    .await;
    // The compact-test session is an Arc; attach persistence through an
    // exclusive borrow before anything else clones it.
    let rollout_path = {
        let exclusive =
            Arc::get_mut(&mut session).expect("session Arc must be exclusive before recording");
        crate::session::tests::open_thread_persistence(exclusive).await
    };
    let call_ids: Vec<String> = (1..=5).map(|index| format!("call-{index}")).collect();
    let mut items = vec![user_message("inspect")];
    for call_id in &call_ids {
        items.push(ResponseItem::FunctionCall {
            status: None,
            encrypted_content: None,
            id: None,
            name: "shell".to_string(),
            namespace: None,
            arguments: "{}".to_string(),
            call_id: call_id.clone(),
            encrypted_function_args: None,
            internal_chat_message_metadata_passthrough: None,
        });
        // call-5 stays short: halving it to the 200-char stub plus the prune
        // marker would GROW the text; the trial projection must be reverted so
        // live and replay both keep the original (2026-11-10 review P2).
        let payload = if call_id == "call-5" {
            "s".repeat(210)
        } else {
            "w".repeat(40_000)
        };
        items.push(ResponseItem::FunctionCallOutput {
            id: None,
            call_id: Some(call_id.clone()),
            name: None,
            namespace: None,
            output: FunctionCallOutputPayload::from_text(payload),
            internal_chat_message_metadata_passthrough: None,
        });
    }
    session
        .record_conversation_items(&turn, turn.model_info(), &items)
        .await;
    let outcome = crate::compact::degrade_history_to_target_window(
        &session,
        &turn,
        /*pending_input_tokens*/ 0,
        &tokio_util::sync::CancellationToken::new(),
        crate::compact::DegradeReason::CompactionOverflow,
        crate::compact::DegradeProtection::CurrentTurnInput,
        /*observed_window*/ None,
    )
    .await?;
    assert!(
        matches!(outcome, crate::compact::DegradeOutcome::Trimmed { .. }),
        "escalation must shrink the outputs instead of failing: {outcome:?}"
    );

    // Live texts after the degrade (initial windows + escalation rounds).
    let live_texts: Vec<(String, String)> = session
        .clone_history()
        .await
        .raw_items()
        .filter_map(|item| match item {
            ResponseItem::FunctionCallOutput {
                output, call_id, ..
            } => match &output.body {
                codex_protocol::models::FunctionCallOutputBody::Text(text) => {
                    let call_id = call_id.clone()?;
                    Some((call_id, text.clone()))
                }
                _ => None,
            },
            _ => None,
        })
        .collect();

    // Reload through the REAL replay path: reconstruction re-records items
    // through the model's truncation policy before applying the recorded
    // windows, exactly like a resume would.
    use codex_rollout::InitialHistory;
    use codex_rollout::RolloutRecorder;
    session
        .flush_rollout()
        .await
        .expect("rollout flushed after degrade");
    let resumed = match RolloutRecorder::get_rollout_history(&rollout_path)
        .await
        .expect("read rollout history")
    {
        InitialHistory::Resumed(resumed) => resumed,
        other => panic!("expected a resumed history, got {other:?}"),
    };
    let windows: Vec<&codex_history::PrunedToolOutput> = resumed
        .history
        .iter()
        .filter_map(|item| match item {
            codex_history::RolloutItem::SurfaceReplacement(replacement) => Some(replacement),
            _ => None,
        })
        .flat_map(|replacement| replacement.pruned_tool_outputs.iter())
        .collect();
    assert!(
        windows.len() > call_ids.len(),
        "expected escalation rounds beyond the initial windows, got {windows:?}"
    );
    let (replay_session, replay_turn, _replay_events) =
        make_session_and_context_with_auth_and_config_and_rx(
            CodexAuth::create_dummy_chatgpt_auth_for_testing(),
            Vec::new(),
            |config| {
                config.model = Some("gpt-5.2".to_string());
                config.model_context_window = Some(12_300);
            },
        )
        .await;
    let reconstructed = replay_session
        .reconstruct_history_from_rollout(&replay_turn, &resumed.history)
        .await;
    for (call_id, live_text) in &live_texts {
        let replay_text = reconstructed
            .history
            .iter()
            .find_map(|envelope| match &envelope.item {
                ResponseItem::FunctionCallOutput {
                    call_id: existing,
                    output,
                    ..
                } if existing.as_deref() == Some(call_id.as_str()) => match &output.body {
                    codex_protocol::models::FunctionCallOutputBody::Text(text) => Some(text),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or_else(|| panic!("output {call_id} missing from the replay"));
        assert_eq!(
            live_text, replay_text,
            "live and replay projections must be byte-identical for {call_id}"
        );
        if call_id == "call-5" {
            assert_eq!(
                live_text.chars().count(),
                210,
                "a projection that would grow the output must be reverted, not applied"
            );
        }
    }
    Ok(())
}

/// The last allowed pass that exactly converges is a SUCCESS, not a degrade:
/// the outcome is `Converged` and inference proceeds normally.
#[tokio::test]
async fn migration_pass_cap_exactly_converging_reports_converged() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    provider.capabilities = Some(codex_model_provider_info::ModelProviderCapabilities {
        remote_compaction: Some(codex_model_provider_info::RemoteCompactionSupport::Unsupported),
        ..Default::default()
    });
    let (session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            config.model_context_window = Some(32_768);
            let _ = config.features.disable(Feature::TokenBudget);
            // Two spans are exactly enough for the history below (~36K
            // tokens, budget ~22.8K, one span removes ~11.4K).
            config.migration_compact.max_ranges = 2;
        },
    )
    .await;
    let recorded = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    struct CountingResponder(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl wiremock::Respond for CountingResponder {
        fn respond(&self, _: &wiremock::Request) -> wiremock::ResponseTemplate {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = responses::sse(vec![
                responses::ev_assistant_message("summary", "summarized."),
                responses::ev_completed("exact-converge"),
            ]);
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        }
    }
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .respond_with(CountingResponder(std::sync::Arc::clone(&recorded)))
        .mount(&server)
        .await;
    // ~36K tokens: one span does not reach the budget, two do.
    let mut items = Vec::new();
    for index in 0..18 {
        items.push(assistant_filler(index));
    }
    items.push(user_message("recent fact: keep-this-recent-fact"));
    session
        .record_conversation_items(&turn, turn.model_info(), &items)
        .await;
    let cancellation = tokio_util::sync::CancellationToken::new();
    let outcome =
        run_migration_compact_task(Arc::clone(&session), Arc::clone(&turn), &cancellation).await;
    assert_eq!(
        outcome,
        crate::compact::MigrationOutcome::Converged,
        "the last allowed pass converged: normal inference follows"
    );
    assert_eq!(
        recorded.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "exactly the two allowed spans were summarized"
    );
    Ok(())
}

/// LIVE harness-side MCP verification (chrome-devtools incident, 2026-11-09):
/// a real stdio MCP server (the same node shape the client launches) must
/// have its tools advertised DIRECTLY in the first request's tool list.
/// Fallback-metadata models (no catalog hit, e.g. deepseek-v4.1-flash-1017)
/// carry `supports_search_tool = false`, so nothing may hide the tools behind
/// a deferred `tool_search` tool.
#[tokio::test]
#[ignore = "spawns a real node MCP server; run with --run-ignored=only"]
async fn live_stdio_mcp_tools_are_advertised_directly_for_fallback_models() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    let node = std::env::var("MINI_MCP_NODE").unwrap_or_else(|_| "node".to_string());
    let script = std::env::var("MINI_MCP_SERVER")
        .unwrap_or_else(|_| "/tmp/mcp-verify/mini-server.mjs".to_string());

    #[derive(Default)]
    struct RequestCapture {
        bodies: std::sync::Mutex<Vec<Vec<u8>>>,
    }
    struct CaptureResponder(std::sync::Arc<RequestCapture>);
    impl wiremock::Respond for CaptureResponder {
        fn respond(&self, request: &wiremock::Request) -> wiremock::ResponseTemplate {
            self.0
                .bodies
                .lock()
                .expect("bodies lock")
                .push(request.body.clone());
            let body = responses::sse(vec![
                responses::ev_assistant_message("message", "done"),
                responses::ev_completed("mcp-verify"),
            ]);
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        }
    }
    let capture = std::sync::Arc::new(RequestCapture::default());
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .respond_with(CaptureResponder(std::sync::Arc::clone(&capture)))
        .mount(&server)
        .await;

    // Real load path (same as the ACP adapter's thread config): a
    // config.toml in the session home declares the MCP server.
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join(codex_config::CONFIG_TOML_FILE),
        format!("[mcp_servers.mini]\ncommand = \"{node}\"\nargs = [\"{script}\"]\n"),
    )?;
    let (session, turn, _events) =
        crate::session::tests::make_session_and_context_with_auth_config_home_and_rx(
            CodexAuth::create_dummy_chatgpt_auth_for_testing(),
            Vec::new(),
            home.path(),
            move |config| {
                config.model = Some("deepseek-v4.1-flash-1017".to_string());
                config.model_provider = provider;
            },
        )
        .await;

    // Give the spawned MCP server time to finish initializing.
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let result = crate::session::turn::run_turn(
        Arc::clone(&session),
        Arc::clone(&turn),
        vec![crate::session::TurnInput::UserInput {
            metadata: Default::default(),
            content: vec![UserInput::Text {
                text: "use the echo tool to say hi".to_string(),
                text_elements: Vec::new(),
            }],
            client_id: None,
        }],
        &mut crate::session::turn::McpStartupRequirements::default(),
        None,
        tokio_util::sync::CancellationToken::new(),
    )
    .await?;
    assert!(result.is_some(), "the turn completed");

    let bodies = capture.bodies.lock().expect("bodies lock").clone();
    assert!(!bodies.is_empty(), "the model gateway received requests");
    let first_bytes = &bodies[0];
    let first = if first_bytes.first() == Some(&0x28) {
        zstd::stream::decode_all(std::io::Cursor::new(first_bytes)).expect("decode zstd body")
    } else {
        first_bytes.clone()
    };
    let first = String::from_utf8(first).expect("utf8 body");
    let direct = first.contains("mcp__mini__echo_tool");
    let deferred = first.contains("\"name\":\"tool_search\"") || first.contains("tool_search");
    eprintln!(
        "LIVE mcp: direct={direct} deferred={deferred} body_len={}",
        first.len()
    );
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&first) {
        if let Some(tools) = value.get("tools").and_then(|t| t.as_array()) {
            let names: Vec<String> = tools
                .iter()
                .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect();
            eprintln!("LIVE tool names ({})", names.len());
            for tool in tools {
                let name = tool.get("name").and_then(|n| n.as_str()).unwrap_or("?");
                if name.starts_with("mcp__") {
                    eprintln!(
                        "LIVE mcp entry: {}",
                        serde_json::to_string(tool).unwrap_or_default()
                    );
                }
            }
        } else {
            eprintln!("LIVE no tools array");
        }
    }
    assert!(
        direct && !deferred,
        "fallback-model requests must advertise MCP tools directly: direct={direct} deferred={deferred}"
    );
    Ok(())
}

/// LIVE harness-side MCP verification (chrome-devtools incident, 2026-11-09):
/// a real stdio MCP server (the same node shape the client launches) must
/// have its tools advertised DIRECTLY in the first request's tool list.
/// Fallback-metadata models (no catalog hit, e.g. deepseek-v4.1-flash-1017)
/// carry `supports_search_tool = false`, so nothing may hide the tools behind
/// a deferred `tool_search` tool.
#[tokio::test]
#[ignore = "spawns a real node MCP server and needs a mock chat gateway on MOCK_CHAT_GW_PORT; run with --run-ignored=only"]
async fn live_stdio_mcp_tools_survive_the_rig_bridge_chat_wire() -> anyhow::Result<()> {
    // Chat wire through the rig bridge, aimed at the mock gateway the
    // helper script started (records every request body).
    let port = std::env::var("MOCK_CHAT_GW_PORT").unwrap_or_else(|_| {
        std::fs::read_to_string("/tmp/mcp-verify/mock-gw-port")
            .expect("mock gateway port file; start mock-chat-gw.mjs first")
            .trim()
            .to_string()
    });
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("http://127.0.0.1:{port}/v1")));
    // No provider_id: fork routing sends this through the rig bridge (chat
    // wire), the same path the electron client forces via CODEX_WIRE_API=chat.
    provider.supports_websockets = false;
    provider.wire_api = codex_model_provider_info::WireApi::Chat;
    let node = std::env::var("MINI_MCP_NODE").unwrap_or_else(|_| "node".to_string());
    let script = std::env::var("MINI_MCP_SERVER")
        .unwrap_or_else(|_| "/tmp/mcp-verify/mini-server.mjs".to_string());

    // Real load path (same as the ACP adapter's thread config): a
    // config.toml in the session home declares the MCP server.
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join(codex_config::CONFIG_TOML_FILE),
        format!("[mcp_servers.mini]\ncommand = \"{node}\"\nargs = [\"{script}\"]\n"),
    )?;
    let (session, turn, _events) =
        crate::session::tests::make_session_and_context_with_auth_config_home_and_rx(
            CodexAuth::create_dummy_chatgpt_auth_for_testing(),
            Vec::new(),
            home.path(),
            move |config| {
                config.model = Some("deepseek-v4.1-flash-1017".to_string());
                config.model_provider = provider;
                // The mock gateway issues a tool call; auto-approve so the
                // dispatch can complete without an interactive reviewer.
                config.permissions.approval_policy = codex_config::Constrained::allow_any(
                    codex_protocol::protocol::AskForApproval::Never,
                );
            },
        )
        .await;

    // Give the spawned MCP server time to finish initializing.
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let result = crate::session::turn::run_turn(
        Arc::clone(&session),
        Arc::clone(&turn),
        vec![crate::session::TurnInput::UserInput {
            metadata: Default::default(),
            content: vec![UserInput::Text {
                text: "use the echo tool to say hi".to_string(),
                text_elements: Vec::new(),
            }],
            client_id: None,
        }],
        &mut crate::session::turn::McpStartupRequirements::default(),
        None,
        tokio_util::sync::CancellationToken::new(),
    )
    .await?;
    assert!(result.is_some(), "the turn completed");

    let recorded = std::fs::read_to_string("/tmp/mcp-verify/chat-requests.jsonl")
        .expect("mock gateway recorded requests");
    let mut bodies: Vec<&str> = recorded.lines().filter(|l| !l.trim().is_empty()).collect();
    bodies.reverse();
    let first_str = bodies.first().copied().expect("at least one chat request");
    assert!(
        first_str.contains("echo_tool") || first_str.contains("mcp__mini"),
        "tools present"
    );
    let first_bytes = first_str.as_bytes().to_vec();
    let first = String::from_utf8(first_bytes).expect("utf8 chat body");
    let direct = first.contains("mcp__mini__echo_tool");
    let deferred = first.contains("\"name\":\"tool_search\"") || first.contains("tool_search");
    eprintln!(
        "LIVE mcp: direct={direct} deferred={deferred} body_len={}",
        first.len()
    );
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&first) {
        if let Some(tools) = value.get("tools").and_then(|t| t.as_array()) {
            let names: Vec<String> = tools
                .iter()
                .filter_map(|t| t.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect();
            eprintln!("LIVE tool names ({})", names.len());
            for tool in tools {
                let name = tool.get("name").and_then(|n| n.as_str()).unwrap_or("?");
                if name.starts_with("mcp__") {
                    eprintln!(
                        "LIVE mcp entry: {}",
                        serde_json::to_string(tool).unwrap_or_default()
                    );
                }
            }
        } else {
            eprintln!("LIVE no tools array");
        }
    }
    assert!(
        direct && !deferred,
        "fallback-model requests must advertise MCP tools directly: direct={direct} deferred={deferred}"
    );
    Ok(())
}

fn annotated(items: Vec<ResponseItem>) -> Vec<ResponseItemEnvelope> {
    items.into_iter().map(ResponseItemEnvelope::new).collect()
}

/// End-to-end turn on a downshifted session (FORK.md §5.3): the whole
/// `run_turn` pipeline — repeated bounded migration passes, the regular
/// pre-sampling compact decision, and the actual inference request — must
/// converge WITHIN the turn and never hand unconverged history to the legacy
/// trim path, which deletes the oldest items without summarizing them. The
/// mock acts as a 32K-window gateway: every request whose input (same 4
/// bytes/token estimate) does not fit is answered with
/// `context_length_exceeded`. The coverage assertion at the end is the real
/// invariant: anything that leaves the context must first have been read by
/// an accepted (successfully summarized) request.
#[tokio::test]
async fn migration_compact_end_to_end_turn_completes_and_keeps_recent_context() -> anyhow::Result<()>
{
    skip_if_no_network!(Ok(()));
    let server = responses::start_mock_server().await;
    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("{}/v1", server.uri())));
    provider.provider_id = Some(codex_model_provider_info::OPENAI_PROVIDER_ID.to_string());
    provider.supports_websockets = false;
    // Model the downshift target as a plain 32K gateway: no OpenAI remote
    // compaction endpoint, so the overflow recovery uses the LOCAL
    // summarizing compact with its trim-retry loop (what llama.cpp-class
    // providers get; bridge providers resolve Unsupported anyway).
    provider.capabilities = Some(codex_model_provider_info::ModelProviderCapabilities {
        remote_compaction: Some(codex_model_provider_info::RemoteCompactionSupport::Unsupported),
        ..Default::default()
    });
    let (session, turn, _events) = make_session_and_context_with_auth_and_config_and_rx(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
        Vec::new(),
        move |config| {
            config.model = Some("gpt-5.2".to_string());
            config.model_provider = provider;
            config.model_context_window = Some(32_768);
            // gpt-5.2 enables the TokenBudget feature, which replaces
            // summarizing compaction with budget resets and disables the
            // overflow-recovery arm this end-to-end path exercises (same
            // opt-out as the sibling compaction tests).
            let _ = config.features.disable(Feature::TokenBudget);
        },
    )
    .await;

    // ~130K tokens of history: bulky ASSISTANT output turns (the realistic
    // shape — regular compaction preserves user messages verbatim, so the
    // bulk must live in assistant output for any compaction to shrink it)
    // plus a recent user fact that must survive every compaction path (it
    // sits in the retained tail).
    let mut items = Vec::with_capacity(66);
    for index in 0..64 {
        items.push(ResponseItem::Message {
            id: None,
            encrypted_content: None,
            status: None,
            role: "assistant".to_string(),
            content: vec![ContentItem::OutputText {
                annotations: None,
                logprobs: None,
                text: format!("filler-payload-{index}: {}", "context payload ".repeat(500)),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        });
    }
    items.push(user_message(
        "recent fact: keep-this-recent-fact for the final answer",
    ));
    session
        .record_conversation_items(&turn, turn.model_info(), &items)
        .await;

    #[derive(Default)]
    struct WindowedGateway {
        bodies: std::sync::Mutex<Vec<(bool, Vec<u8>)>>,
    }
    impl wiremock::Respond for WindowedGateway {
        fn respond(&self, request: &wiremock::Request) -> wiremock::ResponseTemplate {
            let encoding = request
                .headers
                .get("content-encoding")
                .and_then(|value| value.to_str().ok());
            let body = if encoding.is_some_and(|value| {
                value
                    .split(',')
                    .any(|entry| entry.trim().eq_ignore_ascii_case("zstd"))
            }) {
                zstd::stream::decode_all(std::io::Cursor::new(&request.body))
                    .expect("decode zstd request body")
            } else {
                request.body.clone()
            };
            // Same coarse estimate the engine uses: 4 bytes per token.
            let fits = body.len() as i64 / 4 + 2_048 <= 32_768;
            self.bodies.lock().expect("bodies lock").push((fits, body));
            let body = if fits {
                responses::sse(vec![
                    responses::ev_assistant_message("message", "turn result"),
                    responses::ev_completed("gateway-response"),
                ])
            } else {
                responses::sse_failed("failed", "context_length_exceeded", "Context too long")
            };
            wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        }
    }
    impl WindowedGateway {
        fn bodies(&self) -> Vec<(bool, Vec<u8>)> {
            self.bodies.lock().expect("bodies lock").clone()
        }
    }
    // wiremock's Respond needs the value itself; share state through an Arc
    // inside a newtype that forwards to the gateway.
    struct GatewayResponder(std::sync::Arc<WindowedGateway>);
    impl wiremock::Respond for GatewayResponder {
        fn respond(&self, request: &wiremock::Request) -> wiremock::ResponseTemplate {
            self.0.respond(request)
        }
    }
    let gateway = std::sync::Arc::new(WindowedGateway::default());
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .respond_with(GatewayResponder(std::sync::Arc::clone(&gateway)))
        .mount(&server)
        .await;

    let result = crate::session::turn::run_turn(
        Arc::clone(&session),
        Arc::clone(&turn),
        vec![crate::session::TurnInput::UserInput {
            metadata: Default::default(),
            content: vec![UserInput::Text {
                text: "what is the recent fact?".to_string(),
                text_elements: Vec::new(),
            }],
            client_id: None,
        }],
        &mut crate::session::turn::McpStartupRequirements::default(),
        /*prewarmed_client_session*/ None,
        tokio_util::sync::CancellationToken::new(),
    )
    .await;
    let bodies = gateway.bodies();
    let reply = result.expect("the turn must complete");

    let accepted: Vec<&Vec<u8>> = bodies
        .iter()
        .filter(|(fits, _)| *fits)
        .map(|(_, body)| body)
        .collect();
    let rejected = bodies.len() - accepted.len();

    // The final accepted request is the inference request: it carries the
    // live user question and the retained recent fact, never the oldest
    // filler, and the summary the migration planted.
    let last = accepted
        .last()
        .copied()
        .expect("at least one accepted request");
    let last = String::from_utf8(last.clone()).expect("decoded body is utf8");
    assert!(
        last.contains("what is the recent fact?"),
        "the inference request carries the live question"
    );
    assert!(
        last.contains("keep-this-recent-fact"),
        "the retained tail's recent fact survives every compaction path"
    );
    // The oldest filler must be summarized away; the retained tail keeps
    // the last few fillers verbatim by design (retain_ratio), so only the
    // oldest markers are expected to disappear.
    assert!(
        !last.contains("filler-payload-0:"),
        "the oldest filler must be summarized away"
    );
    assert!(
        last.contains("turn result") || reply.as_deref().is_some_and(|text| !text.is_empty()),
        "the turn produced a model reply: {reply:?}"
    );
    // Coverage invariant (codex review round 2): every piece of original
    // history that left the context must first have been READ by some
    // gateway-ACCEPTED request — i.e. summarized by a bounded migration span
    // the small model actually processed. Content removed by the legacy trim
    // path only ever appears in REJECTED requests and fails this check: that
    // is silent data loss, not compaction.
    for index in 0..64 {
        let marker = format!("filler-payload-{index}:");
        if last.contains(&marker) {
            continue; // kept verbatim in the retained tail
        }
        let summarized = accepted.iter().any(|body| {
            std::str::from_utf8(body)
                .map(|text| text.contains(&marker))
                .unwrap_or(false)
        });
        assert!(
            summarized,
            "filler {index} left the context without ever entering an accepted request"
        );
    }
    eprintln!(
        "e2e downshift turn: {} requests, {rejected} rejected by the window gate",
        bodies.len()
    );
    assert!(!accepted.is_empty());
    Ok(())
}

fn raw(items: Vec<ResponseItemEnvelope>) -> Vec<ResponseItem> {
    items
        .into_iter()
        .map(ResponseItemEnvelope::into_item)
        .collect()
}

fn user_message(text: &str) -> ResponseItem {
    ResponseItem::Message {
        status: None,
        encrypted_content: None,
        id: None,
        role: "user".to_string(),
        content: vec![ContentItem::InputText {
            text: text.to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    }
}

fn compacted_user_message<'a>(text: &str, original: &'a ResponseItem) -> CompactedUserMessage<'a> {
    CompactedUserMessage {
        message: text.to_string(),
        original,
        harness_metadata: None,
    }
}

#[tokio::test]
async fn extension_window_prefix_precedes_retained_turns_and_is_not_repeated() {
    use codex_extension_api::PreviousWorldStateSection;
    use codex_extension_api::RenderedWorldStateFragment;
    use codex_extension_api::WorldStateSectionContribution;

    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let step = StepContext::for_test(Arc::new(turn));
    let mut world = WorldState::default();
    world.add_extension_section(
        WorldStateSectionContribution::new("example", |previous| {
            let fragment = (!matches!(previous, PreviousWorldStateSection::Known(_))).then(|| {
                RenderedWorldStateFragment::new(
                    "developer",
                    ("<example>", "</example>"),
                    codex_protocol::models::input_text("active policy"),
                )
            });
            (Some(json!("active policy")), fragment)
        })
        .with_window_prefix()
        .with_retained_fragment_matcher(|role, text| {
            role == "developer" && text == "<example>active policy</example>"
        }),
    );
    let retained = vec![user_message("earlier turn"), user_message("latest turn")];
    let (replacement, snapshot) =
        build_compaction_replacement_history(&session, &step, &world, annotated(retained.clone()))
            .await;
    let items = raw(replacement);
    let ResponseItem::Message { role, content, .. } = &items[0] else {
        panic!("expected a separate developer prefix");
    };
    assert_eq!(role, "developer");
    assert_eq!(
        content,
        &[codex_protocol::models::input_text(
            "<example>active policy</example>"
        )]
    );
    assert_eq!(items[1], retained[0]);
    assert!(
        world
            .render_history_diff(Some(&snapshot), &items)
            .1
            .is_empty()
    );
}

#[test]
fn content_items_to_text_joins_non_empty_segments() {
    let items = vec![
        ContentItem::InputText {
            text: "hello".to_string(),
        },
        ContentItem::OutputText {
            annotations: None,
            logprobs: None,
            text: String::new(),
        },
        ContentItem::OutputText {
            annotations: None,
            logprobs: None,
            text: "world".to_string(),
        },
    ];

    let joined = content_items_to_text(&items);

    assert_eq!(Some("hello\nworld".to_string()), joined);
}

#[test]
fn content_items_to_text_ignores_image_only_content() {
    let items = vec![ContentItem::InputImage {
        image: ImageReference::Inline {
            image_url: "file://image.png".to_string(),
        },
        detail: Some(DEFAULT_IMAGE_DETAIL),
    }];

    let joined = content_items_to_text(&items);

    assert_eq!(None, joined);
}

#[test]
fn collect_user_messages_extracts_user_text_only() {
    let items = vec![
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: Some(ResponseItemId::with_suffix("msg", "assistant")),
            role: "assistant".to_string(),
            content: vec![ContentItem::OutputText {
                annotations: None,
                logprobs: None,
                text: "ignored".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: Some(ResponseItemId::with_suffix("msg", "user")),
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "first".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Other,
    ];

    let collected = collect_user_messages(&items);

    assert_eq!(vec![compacted_user_message("first", &items[1])], collected,);
}

#[test_case(json!([{"type": "input_text", "text": "first"}]), "first", true; "unchanged text")]
#[test_case(json!([
    {"type": "input_text", "text": "first"},
    {"type": "input_text", "text": ""},
    {"type": "input_text", "text": "second"}
]), "firstsecond", true; "text boundaries")]
#[test_case(json!([
    {"type": "input_text", "text": "first"},
    {"type": "input_image", "image_url": "file://image.png"}
]), "first", false; "omitted media")]
fn collect_annotated_user_messages_extracts_user_text_only(
    input_content: serde_json::Value,
    expected_text: &str,
    preserve_content: bool,
) {
    let source = json!({
        "id": {"message_id": "source", "turn_id": "turn", "role": "user"},
        "revision": "retained_revision", "complete": true,
    });
    let metadata: CodexHarnessMetadata = serde_json::from_value(json!({
        "retained_source": source, "guardian_sources": [source],
        "guardian_source_order_guidance": true, "user_input_order": 7,
    }))
    .unwrap();
    let mut item = user_message("first");
    if let ResponseItem::Message { content, .. } = &mut item {
        *content = serde_json::from_value(input_content).unwrap();
    }
    let items = vec![
        ResponseItemEnvelope {
            item: item.clone(),
            metadata: Some(metadata.clone()),
        },
        ResponseItemEnvelope::new(ResponseItem::Other),
    ];

    let collected = collect_annotated_user_messages(&items);

    if !preserve_content {
        item = user_message(expected_text);
        if let ResponseItem::Message {
            internal_chat_message_metadata_passthrough,
            ..
        } = &mut item
        {
            *internal_chat_message_metadata_passthrough =
                Some(InternalChatMessageMetadataPassthrough {
                    content_item_kinds: Some(vec![ContentItemKind("unknown".to_string())]),
                    ..Default::default()
                });
        }
    }
    let expected = ResponseItemEnvelope {
        item,
        metadata: Some(metadata),
    };
    assert_eq!(
        collected,
        vec![CompactedUserMessage {
            message: expected_text.to_owned(),
            original: &items[0].item,
            harness_metadata: items[0].metadata.as_ref(),
        }]
    );
    assert_eq!(
        build_compacted_history(Vec::new(), &collected, "summary"),
        vec![
            expected,
            ResponseItemEnvelope::new(ContextualUserFragment::into(CompactionSummary::new(
                "summary"
            ))),
        ],
    );
}

#[test]
fn collect_user_messages_filters_session_prefix_entries() {
    let items = vec![
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: r#"# AGENTS.md instructions for project

<INSTRUCTIONS>
do things
</INSTRUCTIONS>"#
                    .to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "<ENVIRONMENT_CONTEXT>cwd=/tmp</ENVIRONMENT_CONTEXT>".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "real user message".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
    ];

    let collected = collect_user_messages(&items);

    assert_eq!(
        vec![compacted_user_message("real user message", &items[2])],
        collected
    );
}

#[test]
fn collect_user_messages_filters_legacy_warnings() {
    let items = vec![
        user_message(
            "Warning: The maximum number of unified exec processes you can keep open is 60 and you currently have 61 processes open. Reuse older processes or close them to prevent automatic pruning of old processes",
        ),
        user_message(
            "Warning: apply_patch was requested via exec_command. Use the apply_patch tool instead of exec_command.",
        ),
        user_message(
            "Warning: Your account was flagged for potentially high-risk cyber activity and this request was routed to gpt-5.2 as a fallback. To regain access to gpt-5.3-codex, apply for trusted access: https://chatgpt.com/cyber or learn more: https://developers.openai.com/codex/concepts/cyber-safety",
        ),
        user_message("real user message"),
    ];

    let collected = collect_user_messages(&items);

    assert_eq!(
        vec![compacted_user_message("real user message", &items[3])],
        collected
    );
}

#[test_case(1, None; "legacy")]
#[test_case(1, Some(vec![ContentItemMetadata::user()]); "user")]
#[test_case(2, Some(vec![ContentItemMetadata::user(); 2]); "multiple user parts")]
#[test_case(2, Some(vec![ContentItemMetadata::user(), ContentItemMetadata::harness()]); "mixed sources")]
#[test_case(1, Some(vec![ContentItemMetadata::default()]); "unknown")]
#[test_case(1, Some(vec![]); "missing entry")]
#[test_case(1, Some(vec![ContentItemMetadata::user(); 2]); "extra entry")]
fn build_token_limited_compacted_history_truncates_overlong_user_messages(
    content_parts: usize,
    attribution: Option<Vec<ContentItemMetadata>>,
) {
    // Use a small truncation limit so the test remains fast while still validating
    // that oversized user content is truncated.
    let max_tokens = 16;
    let big = "word ".repeat(200);
    let mut original = ResponseItemEnvelope::new(user_message(&big));
    if let ResponseItem::Message {
        content,
        internal_chat_message_metadata_passthrough,
        ..
    } = &mut original.item
    {
        *content = vec![ContentItem::InputText { text: big.clone() }; content_parts];
        *internal_chat_message_metadata_passthrough =
            Some(InternalChatMessageMetadataPassthrough {
                content_item_metadata: attribution.clone(),
                ..Default::default()
            });
    }
    original
        .item
        .set_id(Some(ResponseItemId::with_suffix("msg", "long-user")));
    original.metadata = Some(CodexHarnessMetadata::default());
    let history = super::build_compacted_history_with_limit(
        Vec::new(),
        &collect_annotated_user_messages(std::slice::from_ref(&original)),
        "SUMMARY",
        max_tokens,
    );
    assert_eq!(history.len(), 2);

    let truncated_message = &history[0].item;
    let summary_message = &history[1].item;

    let truncated_text = match truncated_message {
        ResponseItem::Message {
            role,
            content,
            internal_chat_message_metadata_passthrough,
            ..
        } if role == "user" => {
            let source_at = |index| {
                attribution
                    .as_ref()
                    .and_then(|sources| sources.get(index))
                    .cloned()
                    .unwrap_or_default()
            };
            assert_eq!(
                content,
                &vec![
                    ContentItem::InputText {
                        text: big[..32].to_string()
                    },
                    ContentItem::InputText {
                        text: format!("…{} tokens truncated…", 250 * content_parts - max_tokens)
                    },
                    ContentItem::InputText {
                        text: big[big.len() - 32..].to_string()
                    },
                ]
            );
            assert_eq!(
                internal_chat_message_metadata_passthrough
                    .as_ref()
                    .unwrap()
                    .content_item_metadata,
                Some(vec![
                    source_at(0),
                    ContentItemMetadata::harness(),
                    source_at(content_parts - 1)
                ])
            );
            content_items_to_text(content).unwrap_or_default()
        }
        other => panic!("unexpected item in history: {other:?}"),
    };

    assert!(
        truncated_text.contains("tokens truncated"),
        "expected truncation marker in truncated user message"
    );
    assert!(
        !truncated_text.contains(&big),
        "truncated user message should not include the full oversized user text"
    );

    let summary_text = match summary_message {
        ResponseItem::Message { role, content, .. } if role == "user" => {
            content_items_to_text(content).unwrap_or_default()
        }
        other => panic!("unexpected item in history: {other:?}"),
    };
    assert_eq!(summary_text, "SUMMARY");
    assert_eq!(history[0].id(), original.id());
    assert_eq!(history[0].metadata, Some(CodexHarnessMetadata::default()));
    assert_eq!(history[1].metadata, None);
}

#[test]
fn build_token_limited_compacted_history_appends_summary_message() {
    let initial_context: Vec<ResponseItemEnvelope> = Vec::new();
    let original = user_message("first user message");
    let user_messages = collect_user_messages(std::slice::from_ref(&original));
    let summary_text = "summary text";

    let history = build_compacted_history(initial_context, &user_messages, summary_text);
    assert!(
        !history.is_empty(),
        "expected compacted history to include summary"
    );

    let last = history.last().expect("history should have a summary entry");
    let summary = match &last.item {
        ResponseItem::Message { role, content, .. } if role == "user" => {
            content_items_to_text(content).unwrap_or_default()
        }
        other => panic!("expected summary message, found {other:?}"),
    };
    assert_eq!(summary, summary_text);
}

#[test_case(false; "legacy")]
#[test_case(true; "attributed text with discarded media")]
fn build_compacted_history_preserves_user_message_passthrough_metadata(attributed: bool) {
    let original = serde_json::from_value(json!({
        "type": "message", "role": "user",
        "id": ResponseItemId::with_suffix("msg", "user"),
        "content": [
            {"type": "input_text", "text": "<image>"},
            {"type": "input_image", "image_url": "file://image.png"},
            {"type": "input_text", "text": "</image>"},
            {"type": "input_text", "text": "first user message"},
            {"type": "input_text", "text": "<audio>"},
            {"type": "input_audio", "audio_url": "file://audio.wav"},
            {"type": "input_text", "text": "</audio>"}
        ],
        "internal_chat_message_metadata_passthrough": {
            "turn_id": "turn-1",
            "content_item_kinds": ["unknown", "user.image", "unknown", "user.text", "unknown", "user.audio", "unknown"],
            "content_item_metadata": attributed.then(|| {
                let mut sources = vec![ContentItemMetadata::harness(); 7];
                sources[3] = ContentItemMetadata::user();
                sources
            })
        }
    }))
    .unwrap();
    let original = ResponseItemEnvelope {
        item: original,
        metadata: Some(CodexHarnessMetadata::default()),
    };
    let history = build_compacted_history(
        Vec::new(),
        &collect_annotated_user_messages(std::slice::from_ref(&original)),
        "summary text",
    );

    assert_eq!(
        history,
        vec![
            ResponseItemEnvelope {
                item: ResponseItem::Message {
                    encrypted_content: None,
                    status: None,
                    id: Some(ResponseItemId::with_suffix("msg", "user")),
                    role: "user".to_string(),
                    content: vec![ContentItem::InputText {
                        text: "first user message".to_string(),
                    }],
                    phase: None,
                    internal_chat_message_metadata_passthrough: Some(
                        InternalChatMessageMetadataPassthrough {
                            turn_id: Some("turn-1".to_string()),
                            content_item_kinds: Some(vec![ContentItemKind(
                                "user.text".to_string()
                            )]),
                            content_item_metadata: attributed
                                .then(|| vec![ContentItemMetadata::user()]),
                            ..Default::default()
                        },
                    ),
                },
                metadata: Some(CodexHarnessMetadata::default()),
            },
            ResponseItemEnvelope::new(ContextualUserFragment::into(CompactionSummary::new(
                "summary text",
            ))),
        ]
    );
}

#[test]
fn assemble_compaction_history_keeps_prefix_first_and_summary_last() {
    let prefix = ContextualUserFragment::into(crate::context::BaseInstructionsFragment(
        "base instructions".to_string(),
    ));
    let agent_completion = ResponseItem::AgentMessage {
        id: None,
        author: "child".to_string(),
        recipient: "parent".to_string(),
        content: vec![AgentMessageInputContent::InputText {
            text: "Message Type: FINAL_ANSWER\nPayload:\nchild completion".to_string(),
        }],
        internal_chat_message_metadata_passthrough: None,
    };
    let compacted_history = vec![
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "older user".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "latest user".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        agent_completion.clone(),
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: format!("{SUMMARY_PREFIX}\nsummary text"),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
    ];
    let initial_context = vec![ResponseItem::Message {
        status: None,
        encrypted_content: None,
        id: None,
        role: "developer".to_string(),
        content: vec![ContentItem::InputText {
            text: "fresh permissions".to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    }];

    let refreshed = raw(assemble_compaction_history(
        annotated(compacted_history),
        vec![prefix.clone()],
        initial_context,
    ));
    let expected = vec![
        prefix,
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "older user".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "developer".to_string(),
            content: vec![ContentItem::InputText {
                text: "fresh permissions".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "latest user".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        agent_completion,
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: format!("{SUMMARY_PREFIX}\nsummary text"),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
    ];
    assert_eq!(refreshed, expected);
}

#[test]
fn assemble_compaction_history_keeps_compaction_last() {
    let agent_task = ResponseItem::AgentMessage {
        id: None,
        author: "parent".to_string(),
        recipient: "child".to_string(),
        content: Vec::new(),
        internal_chat_message_metadata_passthrough: None,
    };
    let compacted_history = vec![
        agent_task.clone(),
        ResponseItem::Compaction {
            id: None,
            encrypted_content: "encrypted".to_string(),
            internal_chat_message_metadata_passthrough: None,
        },
    ];
    let initial_context = vec![ResponseItem::Message {
        status: None,
        encrypted_content: None,
        id: None,
        role: "developer".to_string(),
        content: vec![ContentItem::InputText {
            text: "fresh permissions".to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    }];

    let refreshed = raw(assemble_compaction_history(
        annotated(compacted_history),
        Vec::new(),
        initial_context,
    ));
    let expected = vec![
        ResponseItem::Message {
            status: None,
            encrypted_content: None,
            id: None,
            role: "developer".to_string(),
            content: vec![ContentItem::InputText {
                text: "fresh permissions".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        },
        agent_task,
        ResponseItem::Compaction {
            id: None,
            encrypted_content: "encrypted".to_string(),
            internal_chat_message_metadata_passthrough: None,
        },
    ];
    assert_eq!(refreshed, expected);
}

/// A byte-mirroring TCP proxy: forwards both directions verbatim and keeps
/// every client→server byte, so the test can count and size the real HTTP
/// requests the engine issued (offline, by scanning the stream for request
/// JSON) without depending on any HTTP crate.
async fn spawn_mirror_proxy(
    upstream: &str,
) -> anyhow::Result<(
    std::net::SocketAddr,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
)> {
    let (host, port) = upstream
        .rsplit_once(':')
        .ok_or_else(|| anyhow::anyhow!("host:port expected, got {upstream}"))?;
    let host = host.to_string();
    let port: u16 = port.parse().unwrap_or(9931);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_clone = std::sync::Arc::clone(&captured);
    tokio::spawn(async move {
        loop {
            let Ok(client) = listener.accept().await else {
                break;
            };
            let Ok(server) = tokio::net::TcpStream::connect((host.as_str(), port)).await else {
                continue;
            };
            let captured = std::sync::Arc::clone(&captured_clone);
            let (mut client_read, mut client_write) = client.0.into_split();
            let (mut server_read, mut server_write) = server.into_split();
            let up = tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                use tokio::io::AsyncWriteExt;
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    match client_read.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            captured
                                .lock()
                                .expect("capture lock")
                                .extend_from_slice(&buf[..n]);
                            if server_write.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
            let down = tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                use tokio::io::AsyncWriteExt;
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    match server_read.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if client_write.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
            let _ = up.await;
            down.abort();
        }
    });
    Ok((addr, captured))
}

/// LIVE verification against a local llama.cpp (downshift plan): the
/// conversation "grew" on a 1M window, the same session then switches to the
/// 64K LFM3-Omni-2B model, and the turn must continue normally — bounded
/// summaries by the target model, the recent marker surviving into the real
/// model's context, and a reply that uses it.
///
/// Ignored by default (needs the local server): run with
/// `LLAMACPP_HOST=http://198.18.0.1:9931` and `--run-ignored=only`.
#[tokio::test]
#[ignore = "live llama.cpp server required (LLAMACPP_HOST)"]
async fn live_downshift_from_1m_to_64k_llamacpp_continues_the_same_session() -> anyhow::Result<()> {
    let upstream =
        std::env::var("LLAMACPP_HOST").unwrap_or_else(|_| "http://198.18.0.1:9931".into());
    let (proxy_addr, captured) = spawn_mirror_proxy(upstream.trim_start_matches("http://")).await?;

    let mut provider =
        ModelProviderInfo::create_openai_provider(Some(format!("http://{proxy_addr}/v1")));
    // A non-OpenAI name routes through the rig bridge (the production shape
    // for third-party Responses endpoints); the bridge speaks the same
    // Responses wire to llama.cpp.
    provider.name = "llamacpp-local".to_string();
    provider.requires_openai_auth = false;
    provider.supports_websockets = false;

    let (session, _big_window_turn, _events) =
        make_session_and_context_with_auth_and_config_and_rx(
            CodexAuth::create_dummy_chatgpt_auth_for_testing(),
            Vec::new(),
            move |config| {
                config.model = Some("ggml-org/LFM3-Omni-2B-GGUF:Q8_0".to_string());
                config.model_provider = provider;
                // The switch target's real window is a startup override by
                // design: production switches resolve the new model's window
                // fresh, and the 1M-era history below is the artifact the
                // downshift has to handle on the first 64K turn.
                config.model_context_window = Some(65_536);
                let _ = config.features.disable(Feature::TokenBudget);
            },
        )
        .await;

    // ~116K tokens of "1M-era" history plus a marker the final question needs.
    let mut items = Vec::with_capacity(60);
    for index in 0..58 {
        items.push(assistant_filler(index));
    }
    items.push(user_message(
        "secret marker: PANDA-42. Remember it for later.",
    ));
    session
        .record_conversation_items(&_big_window_turn, _big_window_turn.model_info(), &items)
        .await;
    let before_tokens = session
        .clone_history()
        .await
        .estimate_token_count(_big_window_turn.as_ref())
        .unwrap_or(0);

    let turn = session.new_default_turn().await;
    {
        let status =
            crate::session::context_window::context_window_token_status(&session, &turn).await;
        let limit = status.full_context_window_limit.unwrap_or_default();
        assert!(
            (60_000..=65_536).contains(&limit),
            "the session runs on the 64K window (effective {limit})"
        );
    }

    let started = std::time::Instant::now();
    let question = "我刚才告诉你的秘密标记是什么?只回答标记本身。";
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(/*secs*/ 15 * 60),
        crate::session::turn::run_turn(
            Arc::clone(&session),
            Arc::clone(&turn),
            vec![crate::session::TurnInput::UserInput {
                metadata: Default::default(),
                content: vec![UserInput::Text {
                    text: question.to_string(),
                    text_elements: Vec::new(),
                }],
                client_id: None,
            }],
            &mut crate::session::turn::McpStartupRequirements::default(),
            None,
            tokio_util::sync::CancellationToken::new(),
        ),
    )
    .await;

    let reply = match result.expect("the live turn timed out") {
        Ok(reply) => reply,
        Err(err) => {
            eprintln!("live run_turn error: {err:?}");
            return Err(err.into());
        }
    };
    let after_tokens = session
        .clone_history()
        .await
        .estimate_token_count(turn.as_ref())
        .unwrap_or(0);

    // Evidence: what actually crossed the wire.
    let stream = captured.lock().expect("capture lock").clone();
    let text = String::from_utf8_lossy(&stream);
    let request_count = text.matches("\"model\":").count();
    let summary_requests = text.matches("CONTEXT CHECKPOINT COMPACTION").count();
    eprintln!(
        "LIVE downshift: history {before_tokens} -> {after_tokens} tokens, \
         requests={request_count} (summary prompts={summary_requests}), \
         bytes={}, elapsed={:?}, reply={reply:?}",
        stream.len(),
        started.elapsed()
    );

    let reply = reply.unwrap_or_default();
    assert!(
        !reply.trim().is_empty(),
        "the target model must answer in the same session"
    );
    assert!(
        reply.to_uppercase().contains("PANDA-42"),
        "the reply uses the retained-context marker: {reply}"
    );
    assert!(
        request_count >= 2,
        "summaries plus inference crossed the wire"
    );
    assert!(
        after_tokens < before_tokens,
        "the history shrank to fit the 64K window"
    );
    Ok(())
}

#[test]
fn migration_announcement_completes_the_item_it_started() {
    // ACP closes a compaction tool call by item id, so a completion that builds a
    // fresh item leaves the announced call in_progress forever.
    let mut announcement = MigrationAnnouncement::default();
    let started_id = announcement.start().map(TurnItem::id);
    assert!(started_id.is_some(), "first summarizing pass must announce");
    assert!(
        announcement.start().is_none(),
        "a later range in the same pass must not announce a second call"
    );
    assert_eq!(announcement.finish().map(|item| item.id()), started_id);
    assert!(
        announcement.finish().is_none(),
        "the same item must not be completed twice"
    );
}

#[test]
fn migration_announcement_without_a_summary_announces_nothing() {
    let mut announcement = MigrationAnnouncement::default();
    assert!(announcement.finish().is_none());
}
