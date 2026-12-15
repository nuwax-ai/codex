//! Fork (nuwax-codex, 2026-12-06): the operator-declared spelling of a
//! positive effort on the Anthropic wire, asserted on the final HTTP body.
//!
//! The Messages gateways accept every shape with a 200 and honour only one —
//! GLM-5.3 the effort alone, MiMo and MiniMax the effort beside
//! `thinking: {"type": "adaptive"}` — so a wrong shape is silent. The engine
//! infers none of it; `model_providers.<id>.thinking_effort_style` states it.

use super::support;
use codex_api::SharedAuthProvider;
use codex_protocol::openai_models::ReasoningEffort;
use codex_rust_rig_bridge::RigProtocol;
use codex_rust_rig_bridge::stream_via_rig;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use std::time::Duration;

fn provider(
    address: std::net::SocketAddr,
    effort_levels: Option<Vec<String>>,
    style: Option<&str>,
) -> codex_api::Provider {
    let mut provider = support::local_provider_for_test();
    provider.base_url = format!("http://{address}/v1");
    provider.query_params = None;
    provider.reasoning_effort_levels = effort_levels;
    provider.thinking_effort_style = style.and_then(|style| style.parse().ok());
    provider
}

async fn run(
    effort: Option<ReasoningEffort>,
    levels: Option<Vec<String>>,
    style: Option<&str>,
) -> serde_json::Value {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap(), levels, style);
    let server =
        tokio::spawn(
            async move { support::serve_payload(&listener, support::ANTHROPIC_SSE).await },
        );
    let mut request = support::request(vec![support::user()]);
    if let Some(effort) = effort {
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(effort),
            summary: None,
            context: None,
        });
    }
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let mut stream = stream_via_rig(
        &request,
        &provider,
        &auth,
        http::HeaderMap::new(),
        RigProtocol::Anthropic,
        Duration::from_secs(5),
    )
    .await
    .expect("the request reaches the wire");
    while (futures::StreamExt::next(&mut stream).await.is_some()) {}
    let wire = server.await.unwrap();
    wire["body"].clone()
}

#[tokio::test]
async fn unset_keeps_the_effort_alone() {
    // The pre-existing shape: a gateway model has no catalog row, and
    // "nothing known" spells the effort as `output_config.effort` alone.
    let body = run(
        Some(ReasoningEffort::High),
        Some(vec!["low".into(), "high".into()]),
        None,
    )
    .await;
    assert_eq!(body["output_config"], serde_json::json!({"effort": "high"}));
    assert!(body.get("thinking").is_none(), "{body}");
}

#[tokio::test]
async fn adaptive_puts_the_effort_beside_adaptive_thinking() {
    // MiMo Token Plan and MiniMax honour the effort only in this shape.
    let body = run(
        Some(ReasoningEffort::High),
        Some(vec!["low".into(), "high".into()]),
        Some("adaptive"),
    )
    .await;
    assert_eq!(body["thinking"], serde_json::json!({"type": "adaptive"}));
    assert_eq!(body["output_config"], serde_json::json!({"effort": "high"}));
}

#[tokio::test]
async fn output_config_wins_over_a_catalog_row_that_says_adaptive() {
    // The declaration is about the deployment; it overrides the row.
    let body = run(
        Some(ReasoningEffort::High),
        Some(vec!["low".into(), "high".into()]),
        Some("output_config"),
    )
    .await;
    assert_eq!(body["output_config"], serde_json::json!({"effort": "high"}));
    assert!(body.get("thinking").is_none(), "{body}");
}

#[tokio::test]
async fn an_explicit_off_is_untouched_by_the_style() {
    // The style is about positive tiers only; an off keeps rig's
    // `thinking: disabled` spelling whatever the style says. Since
    // 2026-12-14 that spelling goes out only when the operator states the
    // capability; see `off_decision_all_wires_tests.rs` for the rest.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap(), None, Some("adaptive"));
    provider.reasoning_can_disable = Some(true);
    let server =
        tokio::spawn(
            async move { support::serve_payload(&listener, support::ANTHROPIC_SSE).await },
        );
    let mut request = support::request(vec![support::user()]);
    request.reasoning = Some(codex_api::Reasoning {
        effort: Some(ReasoningEffort::None),
        summary: None,
        context: None,
    });
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let mut stream = stream_via_rig(
        &request,
        &provider,
        &auth,
        http::HeaderMap::new(),
        RigProtocol::Anthropic,
        Duration::from_secs(5),
    )
    .await
    .expect("the request reaches the wire");
    while futures::StreamExt::next(&mut stream).await.is_some() {}
    let body = server.await.unwrap()["body"].clone();
    assert_eq!(body["thinking"], serde_json::json!({"type": "disabled"}));
    assert!(body.get("output_config").is_none(), "{body}");
}

#[tokio::test]
async fn the_tier_gate_still_applies_with_a_style() {
    // Declaring a spelling does not loosen which tiers may pass.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(
        listener.local_addr().unwrap(),
        Some(vec!["low".into(), "high".into()]),
        Some("adaptive"),
    );
    let server = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_millis(300), listener.accept()).await
    });
    let mut request = support::request(vec![support::user()]);
    request.reasoning = Some(codex_api::Reasoning {
        effort: Some(ReasoningEffort::Medium),
        summary: None,
        context: None,
    });
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let error = match stream_via_rig(
        &request,
        &provider,
        &auth,
        http::HeaderMap::new(),
        RigProtocol::Anthropic,
        Duration::from_secs(1),
    )
    .await
    {
        Err(error) => error.to_string(),
        Ok(_) => panic!("`medium` is not a declared tier"),
    };
    assert!(error.contains("`medium`"), "{error}");
    let saw_request = tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap()
        .is_ok();
    assert!(!saw_request, "the refusal must happen before sending");
}
