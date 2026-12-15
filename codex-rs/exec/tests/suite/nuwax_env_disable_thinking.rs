//! End-to-end coverage of `NUWAX_DISABLE_THINKING` through the real
//! `codex exec` binary (plan 2026-12-14 §5): the switch alone — no JSON
//! object, no effort variable — reaches the engine through the one entry every
//! launcher shares, the outbound request carries no thinking parameter on a
//! provider that declares nothing, and stderr carries the one diagnostic line.
//! The lock itself (a mid-turn settings update cannot turn thinking back on)
//! is `codex-core`'s `force_off` suite; the switch only seeds that key.

#![allow(clippy::unwrap_used)]
use anyhow::Result;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex_exec::test_codex_exec;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::sync::Mutex;
use wiremock::Mock;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

const CHAT_SSE: &str = concat!(
    "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"nuwax-test-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"nuwax-test-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

const ANTHROPIC_SSE: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"nuwax-test-model\",\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":4,\"output_tokens\":0}}}\n\n",
    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
    "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":1}}\n\n",
    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
);

const RESPONSES_SSE: &str = concat!(
    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\",\"model\":\"nuwax-test-model\"}}\n\n",
    "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}],\"id\":\"msg_1\"}}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"usage\":{\"input_tokens\":4,\"output_tokens\":1,\"total_tokens\":5}}}\n\n",
);

/// The line `codex exec` prints for a request that fell back to the
/// deployment default (`exec/src/event_processor.rs`).
const NOTICE: &str =
    "thinking off was requested for this turn, but this model declares no way to turn it off";

/// A model the vendor catalog states never thinks: omitted, and not reported.
const NEVER_THINKS: &str = "MiniMaxAI/MiniMax-M2.5";

/// Captures every matched request.
#[derive(Clone, Default)]
struct RequestLog(Arc<Mutex<Vec<wiremock::Request>>>);

impl wiremock::Match for RequestLog {
    fn matches(&self, request: &wiremock::Request) -> bool {
        self.0.lock().unwrap().push(request.clone());
        true
    }
}

impl RequestLog {
    fn bodies(&self) -> Vec<serde_json::Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|request| serde_json::from_slice(&request.body).expect("body json"))
            .collect()
    }
}

struct Turn {
    status: std::process::ExitStatus,
    stderr: String,
    requests: Vec<serde_json::Value>,
}

/// One `codex exec` run on `wire_api` against a mock server that answers
/// `sse`, with the switch variables cleared and `switch` applied.
async fn run(
    wire_api: &str,
    expected_path: &str,
    sse: &str,
    model: &str,
    switch: Option<(&str, &str)>,
) -> Result<Turn> {
    let test = test_codex_exec();
    let server = start_mock_server().await;
    let repo_root = codex_utils_cargo_bin::repo_root()?;
    let log = RequestLog::default();
    Mock::given(method("POST"))
        .and(path(expected_path))
        .and(log.clone())
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(sse.to_string(), "text/event-stream"),
        )
        .mount(&server)
        .await;

    let mut command = test.cmd();
    // The complete startup group and both spellings of the switch: a leg that
    // clears only part of them is steered by the developer's own shell.
    for variable in [
        "NUWAX_BASE_URL",
        "NUWAX_WIRE_API",
        "NUWAX_API_KEY",
        "NUWAX_MODEL",
        "NUWAX_MAX_OUTPUT_TOKENS",
        "NUWAX_REQUEST_MAX_RETRIES",
        "NUWAX_STREAM_MAX_RETRIES",
        "NUWAX_STREAM_IDLE_TIMEOUT_MS",
        "NUWAX_BRIDGE",
        "NUWAX_DISABLE_THINKING",
        "CODEX_DISABLE_THINKING",
        "NUWAX_MODEL_REASONING_EFFORT",
        "CODEX_MODEL_REASONING_EFFORT",
        "NUWAX_THINKING_CONFIG",
        "NUWAX_REASONING_EFFORT_LEVELS",
        "NUWAX_THINKING_OFF_STYLE",
        "NUWAX_THINKING_OFF",
    ] {
        command.env_remove(variable);
    }
    command
        .arg("--skip-git-repo-check")
        .arg("-C")
        .arg(&repo_root)
        .arg("reply with ok")
        .env("NUWAX_BASE_URL", format!("{}/v1", server.uri()))
        .env("NUWAX_WIRE_API", wire_api)
        .env("NUWAX_API_KEY", "nuwax-test-key")
        .env("NUWAX_MODEL", model);
    if let Some((name, value)) = switch {
        command.env(name, value);
    }
    let output = tokio::task::spawn_blocking(move || command.output()).await??;
    Ok(Turn {
        status: output.status,
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        requests: log.bodies(),
    })
}

/// The thinking controls each wire could carry; all of them must be absent.
fn assert_no_thinking_parameter(wire_api: &str, body: &serde_json::Value) {
    for key in [
        "reasoning_effort",
        "chat_template_kwargs",
        "thinking",
        "output_config",
        "reasoning",
    ] {
        assert!(
            body.get(key).is_none(),
            "{wire_api} must carry no `{key}`, not even a null: {body}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nuwax_disable_thinking_alone_omits_the_parameter_and_prints_the_notice() -> Result<()> {
    for (wire_api, expected_path, sse) in [
        ("chat", "/v1/chat/completions", CHAT_SSE),
        ("anthropic", "/v1/messages", ANTHROPIC_SSE),
        ("responses", "/v1/responses", RESPONSES_SSE),
    ] {
        // Either spelling; the alias is the same switch.
        let switch = (wire_api == "anthropic")
            .then_some(("CODEX_DISABLE_THINKING", "on"))
            .unwrap_or(("NUWAX_DISABLE_THINKING", "1"));
        let turn = run(
            wire_api,
            expected_path,
            sse,
            "nuwax-test-model",
            Some(switch),
        )
        .await?;
        assert!(turn.status.success(), "{wire_api} failed: {}", turn.stderr);
        assert_eq!(turn.requests.len(), 1, "{wire_api}: one request");
        assert_no_thinking_parameter(wire_api, &turn.requests[0]);
        // One recognizable line on stderr, once for the request.
        let notices: Vec<&str> = turn
            .stderr
            .lines()
            .filter(|line| line.contains(NOTICE))
            .collect();
        assert_eq!(notices.len(), 1, "{wire_api}: {}", turn.stderr);
        assert!(
            notices[0].starts_with("warning: "),
            "{wire_api}: marked as a warning: {}",
            notices[0]
        );
    }
    Ok(())
}

/// A model the catalog states never thinks is omitted silently: a warning
/// there would say "could not be turned off" about a model that was never on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nuwax_disable_thinking_is_silent_for_a_model_that_never_thinks() -> Result<()> {
    let turn = run(
        "chat",
        "/v1/chat/completions",
        CHAT_SSE,
        NEVER_THINKS,
        Some(("NUWAX_DISABLE_THINKING", "true")),
    )
    .await?;
    assert!(turn.status.success(), "failed: {}", turn.stderr);
    assert_no_thinking_parameter("chat", &turn.requests[0]);
    assert!(
        !turn.stderr.contains("thinking off was requested"),
        "no notice for a non-reasoning model: {}",
        turn.stderr
    );
    Ok(())
}

/// `off` is not a statement: the request carries whatever the deployment
/// would send without the switch, and nothing is reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nuwax_disable_thinking_off_makes_no_statement() -> Result<()> {
    let turn = run(
        "chat",
        "/v1/chat/completions",
        CHAT_SSE,
        "nuwax-test-model",
        Some(("NUWAX_DISABLE_THINKING", "off")),
    )
    .await?;
    assert!(turn.status.success(), "failed: {}", turn.stderr);
    assert_no_thinking_parameter("chat", &turn.requests[0]);
    assert!(
        !turn.stderr.contains("thinking off was requested"),
        "nothing was requested: {}",
        turn.stderr
    );
    Ok(())
}

/// A misspelling fails at startup naming the variable that was set, before
/// any request leaves: reading it as "off" would leave thinking on with no
/// clue why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nuwax_disable_thinking_misspelling_fails_fast_naming_the_variable() -> Result<()> {
    for (name, other) in [
        ("NUWAX_DISABLE_THINKING", "CODEX_DISABLE_THINKING"),
        ("CODEX_DISABLE_THINKING", "NUWAX_DISABLE_THINKING"),
    ] {
        let turn = run(
            "chat",
            "/v1/chat/completions",
            CHAT_SSE,
            "nuwax-test-model",
            Some((name, "treu")),
        )
        .await?;
        assert!(!turn.status.success(), "{name}: must fail at startup");
        assert!(
            turn.stderr.contains(name) && turn.stderr.contains("treu"),
            "{name}: the error names the variable and the value: {}",
            turn.stderr
        );
        assert!(
            !turn.stderr.contains(other),
            "{name}: only the spelling that was set is named: {}",
            turn.stderr
        );
        assert!(turn.requests.is_empty(), "{name}: nothing reached the wire");
    }
    Ok(())
}
