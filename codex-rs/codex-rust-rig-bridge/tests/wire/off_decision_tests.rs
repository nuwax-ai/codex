//! Chat wire: an explicit "reasoning off" intent is encoded from the resolved
//! Off decision (plan §2.0, fork 2026-12-04). Assertions sit on the final HTTP
//! body rig sends, after `additional_params` is merged and rewrites run.
use super::error_tests::provider;
use super::support;
use codex_api::ResponseEvent;
use codex_api::SharedAuthProvider;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::ReasoningControlFallbackReason;
use codex_rust_rig_bridge::RigProtocol;
use codex_rust_rig_bridge::reasoning_effort::{OffDecision, resolve_off_decision};
use codex_rust_rig_bridge::stream_via_rig;
use futures::StreamExt;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Run one Chat request with `effort` and the provider knobs, returning the
/// body the loopback server saw plus every event the bridge emitted.
async fn run(
    effort: Option<ReasoningEffort>,
    tweak: impl FnOnce(&mut codex_api::Provider),
) -> (
    serde_json::Value,
    Vec<ResponseEvent>,
    Option<codex_api::ApiError>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    tweak(&mut provider);
    let server =
        tokio::spawn(async move { support::serve_payload(&listener, support::CHAT_SSE).await });
    let mut request = support::request(vec![support::user()]);
    if let Some(effort) = effort {
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(effort),
            summary: None,
            context: None,
        });
    }
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let mut events = Vec::new();
    let mut error = None;
    match stream_via_rig(
        &request,
        &provider,
        &auth,
        http::HeaderMap::new(),
        RigProtocol::Chat,
        Duration::from_secs(5),
    )
    .await
    {
        Err(e) => error = Some(e),
        Ok(mut stream) => {
            while let Some(event) = stream.next().await {
                match event {
                    Ok(event) => events.push(event),
                    Err(e) => {
                        error = Some(e);
                        break;
                    }
                }
            }
        }
    }
    let wire = if error.is_some() && events.is_empty() {
        // A local refusal never reaches the wire; the server task still waits
        // for a connection, so time it out rather than block.
        match tokio::time::timeout(Duration::from_millis(300), server).await {
            Ok(Ok(body)) => body,
            _ => serde_json::Value::Null,
        }
    } else {
        server.await.unwrap()
    };
    let body = match wire {
        serde_json::Value::Null => serde_json::Value::Null,
        wrapper => wrapper["body"].clone(),
    };
    (body, events, error)
}

fn knobs(body: &serde_json::Value) -> Vec<String> {
    let mut keys: Vec<String> = [
        "reasoning_effort",
        "thinking",
        "chat_template_kwargs",
        "max_tokens",
        "max_completion_tokens",
    ]
    .iter()
    .filter(|k| body.get(**k).is_some())
    .map(|k| k.to_string())
    .collect();
    keys.sort();
    keys
}

#[tokio::test]
async fn vendor_default_omits_every_reasoning_field() {
    let (body, _, _) = run(None, |_| {}).await;
    assert!(
        knobs(&body).is_empty(),
        "unset effort sends no reasoning field (Chat sets no cap by default): {body}"
    );
}

#[tokio::test]
async fn declared_mechanism_sends_the_template_switch_and_no_effort() {
    let (body, events, error) = run(Some(ReasoningEffort::None), |p| {
        p.thinking_off = Some(HashMap::from([(
            "review-model".to_owned(),
            codex_client::ThinkingOff::ChatTemplateKwargs,
        )]));
    })
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        body["chat_template_kwargs"],
        serde_json::json!({"enable_thinking": false})
    );
    assert_eq!(
        knobs(&body),
        vec!["chat_template_kwargs".to_string()],
        "the switch alone, no effort word: {body}"
    );
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, ResponseEvent::ReasoningControl(_))),
        "an explicit encoding is not a fallback"
    );
}

#[tokio::test]
async fn declared_none_mechanism_sends_the_word_alone() {
    // `thinking_off = { "<model>" = "none" }` is the operator's statement that
    // this deployment takes the OpenAI spelling — the engine infers it for no
    // endpoint or model name (2026-12-05).
    let (body, events, error) = run(Some(ReasoningEffort::None), |p| {
        p.thinking_off = Some(HashMap::from([(
            "review-model".to_owned(),
            codex_client::ThinkingOff::EffortNone,
        )]));
    })
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(body["reasoning_effort"], "none");
    assert_eq!(
        knobs(&body),
        vec!["reasoning_effort".to_string()],
        "the word alone, no template switch: {body}"
    );
    assert!(body.get("chat_template_kwargs").is_none());
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, ResponseEvent::ReasoningControl(_))),
        "a declared encoding is not a fallback"
    );
}

#[tokio::test]
async fn no_endpoint_or_model_name_inference() {
    // The endpoints probed on 2026-12-05 are deliberately absent from code:
    // with nothing declared, MiMo's, Qwen3.8's and GLM's real hosts resolve to
    // the vendor default like any other route, whatever the model is called.
    // (Decision-level only: the request itself is not sent to a real host.)
    for (base, model) in [
        ("https://token-plan-cn.xiaomimimo.com/v1", "mimo-v2.6-flash"),
        ("https://token-plan-cn.xiaomimimo.com/v1", "mimo-v2.6-pro"),
        (
            "https://505fa7696d4844e6963414c4b68f6538-link.nuwao.com/v1",
            "qwen3.8-27b",
        ),
        (
            "https://open.bigmodel.cn/api/coding/paas/v4",
            "GLM-5.3-Flash",
        ),
    ] {
        let mut provider = provider("127.0.0.1:9".parse().expect("loopback"));
        provider.base_url = base.to_owned();
        assert_eq!(
            resolve_off_decision(&provider, model),
            OffDecision::VendorDefault(ReasoningControlFallbackReason::OffEncodingUnknown),
            "{base} {model}: no built-in knowledge of this route"
        );
    }
}

#[tokio::test]
async fn a_template_prefilled_think_block_streams_as_reasoning_with_the_declaration() {
    // Fork (2026-12-11): a vLLM/Qwen template prefills the opening `<think>`;
    // the model's content carries the thinking, a closing `</think>`, then the
    // answer. With the provider's `thinking_inline` declaration the Chat wire
    // splits that span into a reasoning item; without it the stream is left
    // as the message (opt-in: a deployment that does not prefill would
    // otherwise have its first sentence shown as thinking).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = super::error_tests::provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\" thinking\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{\"content\":\" more </think> the answer\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                data: [DONE]\n\n";
    let server = tokio::spawn(async move { support::serve_payload(&listener, body).await });
    let mut request = support::request(vec![support::user()]);
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let mut stream = stream_via_rig(
        &request,
        &provider,
        &auth,
        http::HeaderMap::new(),
        RigProtocol::Chat,
        Duration::from_secs(5),
    )
    .await
    .expect("reaches the wire");
    let mut reasoning = String::new();
    let mut answer = String::new();
    while let Some(Ok(event)) = stream.next().await {
        match event {
            ResponseEvent::ReasoningContentDelta { delta, .. } => reasoning.push_str(&delta),
            ResponseEvent::OutputTextDelta(delta) => answer.push_str(&delta),
            _ => {}
        }
    }
    server.await.unwrap();
    assert_eq!(reasoning, " thinking more ");
    assert_eq!(answer, "the answer");
}

#[tokio::test]
async fn explicit_false_refuses_before_any_request() {
    let (body, _, error) = run(Some(ReasoningEffort::None), |p| {
        p.reasoning_can_disable = Some(false);
        p.reasoning_effort_levels = Some(vec!["low".into(), "high".into()]);
    })
    .await;
    let error = error.expect("refused locally");
    let message = error.to_string();
    assert!(
        message.contains("review-model") && message.contains("reasoning_can_disable"),
        "{message}"
    );
    assert!(
        body.is_null(),
        "a local refusal must not reach the wire: {body}"
    );
}

/// The verified `none` route keeps the old word. The loopback address is not
/// in the table, so this exercises the fallback instead; the table itself is
/// covered by the unit tests (`off_decision_follows_the_five_steps`).
#[tokio::test]
async fn unknown_route_falls_back_to_vendor_default_and_reports_once() {
    let (body, events, error) = run(Some(ReasoningEffort::None), |p| {
        // Declared tiers used to refuse `none` right here; an unknown route
        // must now fall back instead.
        p.reasoning_effort_levels = Some(vec!["low".into(), "high".into()]);
    })
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(knobs(&body).is_empty(), "no effort word, no switch: {body}");
    let notices: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, ResponseEvent::ReasoningControl(_)))
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "exactly one fallback notice for the request"
    );
    match &notices[0] {
        ResponseEvent::ReasoningControl(event) => {
            assert_eq!(event.requested, ReasoningEffort::None);
            assert_eq!(
                event.effective,
                codex_protocol::protocol::ReasoningControlEffective::VendorDefault
            );
            assert_eq!(
                event.reason,
                Some(codex_protocol::protocol::ReasoningControlFallbackReason::OffEncodingUnknown)
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

/// Positive tiers are untouched by the off decision: the tier gate still
/// refuses an undeclared tier and the effort word is still sent for a declared one.
#[tokio::test]
async fn positive_tiers_keep_the_tier_gate_and_encoding() {
    let (body, _, error) = run(Some(ReasoningEffort::High), |p| {
        p.thinking_off = Some(HashMap::from([(
            "review-model".to_owned(),
            codex_client::ThinkingOff::ChatTemplateKwargs,
        )]));
    })
    .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(body["reasoning_effort"], "high");
    assert!(body.get("chat_template_kwargs").is_none());

    let (_, _, error) = run(Some(ReasoningEffort::Medium), |p| {
        p.reasoning_effort_levels = Some(vec!["low".into(), "high".into()]);
    })
    .await;
    let message = error.expect("undeclared tier refused").to_string();
    assert!(message.contains("`medium`"), "{message}");
}
