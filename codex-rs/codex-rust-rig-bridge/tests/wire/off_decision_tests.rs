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
            resolve_off_decision(&provider, model, RigProtocol::Chat),
            OffDecision::Omit {
                notice: Some(ReasoningControlFallbackReason::OffEncodingUnknown)
            },
            "{base} {model}: no built-in knowledge of this route"
        );
        // (2026-12-14) The other two wires, same route, nothing declared: no
        // parameter either, and the user is told. Stating the capability is
        // what makes their standard spelling go out.
        for wire in [RigProtocol::Anthropic, RigProtocol::Responses] {
            assert_eq!(
                resolve_off_decision(&provider, model, wire),
                OffDecision::Omit {
                    notice: Some(ReasoningControlFallbackReason::OffEncodingUnknown)
                },
                "{base} {model} {wire:?}: the catalog decides nothing that is sent"
            );
            provider.reasoning_can_disable = Some(true);
            assert_eq!(
                resolve_off_decision(&provider, model, wire),
                OffDecision::ProtocolDefault,
                "{base} {model} {wire:?}"
            );
            provider.reasoning_can_disable = None;
        }
    }
}

#[tokio::test]
async fn a_template_prefilled_think_block_streams_as_reasoning_with_the_declaration() {
    // Fork (2026-12-11): a vLLM/Qwen template prefills the opening `<think>`;
    // the model's content carries the thinking, a closing `</think>`, then the
    // answer. With the provider's `thinking_inline` declaration the Chat wire
    // splits that span into a reasoning item; without it the stream is left
    // as the message (opt-in: a deployment that does not prefill would
    // otherwise have its first sentence shown as thinking). Since 2026-12-14
    // the declaration splits from the first stream only when the request
    // carries a positive tier — the condition measured to prefill.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = super::error_tests::provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\" thinking\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{\"content\":\" more </think> the answer\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                data: [DONE]\n\n";
    let server = tokio::spawn(async move { support::serve_payload(&listener, body).await });
    let mut request = support::request(vec![support::user()]);
    request.reasoning = Some(codex_api::Reasoning {
        effort: Some(ReasoningEffort::High),
        summary: None,
        context: None,
    });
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

/// Fork (2026-12-14): the split follows the switch this request actually
/// sent. With `thinking_inline = true` declared and an off request encoded as
/// a template switch, a deployment that honours the switch answers directly —
/// the forced split used to file that whole answer under thinking and the
/// turn ended with no message at all. Nothing is assumed about the first
/// sentence, nothing is learned, and an explicit tag still splits.
#[tokio::test]
async fn an_encoded_off_disables_the_declared_prefill_assumption() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = super::error_tests::provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    provider.thinking_off = Some(HashMap::from([(
        "review-model".to_owned(),
        codex_client::ThinkingOff::ChatTemplateKwargs,
    )]));
    let direct = "data: {\"choices\":[{\"delta\":{\"content\":\"81\"}}]}\n\n\
                  data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                  data: [DONE]\n\n";
    let (reasoning, answer) = chat_round_trip(
        &listener,
        &provider,
        "review-model",
        Some(ReasoningEffort::None),
        direct,
    )
    .await;
    assert_eq!(reasoning, "", "the answer is not prefilled thinking");
    assert_eq!(answer, "81");

    // A tag the model does write is still a thinking span.
    let explicit = "data: {\"choices\":[{\"delta\":{\"content\":\"<think>real</think> 81\"}}]}\n\n\
                    data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                    data: [DONE]\n\n";
    let (reasoning, answer) = chat_round_trip(
        &listener,
        &provider,
        "review-model",
        Some(ReasoningEffort::None),
        explicit,
    )
    .await;
    assert_eq!(reasoning, "real");
    assert_eq!(
        answer, "81",
        "the text after the tag, its leading space dropped"
    );
}

/// The `none` word is the other off encoding. The loopback here accepts it;
/// the real gateway that refuses it is out of the picture — what matters is
/// that the split reads the switch, not which spelling carried it.
#[tokio::test]
async fn an_encoded_off_word_disables_the_declared_prefill_assumption() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = super::error_tests::provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    provider.thinking_off = Some(HashMap::from([(
        "review-model".to_owned(),
        codex_client::ThinkingOff::EffortNone,
    )]));
    let direct = "data: {\"choices\":[{\"delta\":{\"content\":\"81\"}}]}\n\n\
                  data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                  data: [DONE]\n\n";
    let (reasoning, answer) = chat_round_trip(
        &listener,
        &provider,
        "review-model",
        Some(ReasoningEffort::None),
        direct,
    )
    .await;
    assert_eq!(reasoning, "");
    assert_eq!(answer, "81");
}

/// Declared tiers alone do not pick a tier: the request that chose nothing
/// carries no effort word even when the deployment offers `low` and `high`.
#[tokio::test]
async fn declared_levels_with_no_choice_send_no_effort() {
    let (body, _, error) = run(None, |p| {
        p.reasoning_effort_levels = Some(vec!["low".into(), "high".into()]);
    })
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(knobs(&body).is_empty(), "{body}");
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
/// covered by the unit tests (`off_decision_follows_the_steps_on_the_chat_wire`).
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

/// Fork (2026-12-14): a model the catalog says never thinks is omitted
/// silently. Nothing is sent for the off request, and no notice claims the
/// request was not honoured — a warning there would mislead.
#[tokio::test]
async fn a_model_the_catalog_says_never_thinks_is_omitted_silently() {
    let mut request = support::request(vec![support::user()]);
    request.model = "MiniMaxAI/MiniMax-M2.5".to_owned();
    request.reasoning = Some(codex_api::Reasoning {
        effort: Some(ReasoningEffort::None),
        summary: None,
        context: None,
    });
    let (body, events, error) = support::run_with_provider(RigProtocol::Chat, &request, |p| {
        // Declared tiers used to refuse `none` for such a model.
        p.reasoning_effort_levels = Some(vec!["low".into(), "high".into()]);
    })
    .await;
    assert!(error.is_none(), "{error:?}");
    assert!(knobs(&body).is_empty(), "no effort word, no switch: {body}");
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, ResponseEvent::ReasoningControl(_))),
        "a non-reasoning model is no fallback: {events:?}"
    );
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

/// One Chat round trip against a loopback that answers `body`; returns what
/// the host would see: (reasoning text, answer text).
async fn chat_round_trip(
    listener: &tokio::net::TcpListener,
    provider: &codex_api::Provider,
    model: &str,
    effort: Option<ReasoningEffort>,
    body: &'static str,
) -> (String, String) {
    let mut request = support::request(vec![support::user()]);
    request.model = model.to_owned();
    if let Some(effort) = effort {
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(effort),
            summary: None,
            context: None,
        });
    }
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    // The scripted server and the client run on one task, so the helper can
    // borrow its listener and serve a sequence of requests one after another.
    let (served, seen) = tokio::join!(support::serve_payload(listener, body), async {
        let mut stream = stream_via_rig(
            &request,
            provider,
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
        (reasoning, answer)
    });
    drop(served);
    seen
}

const PREFILLED_STREAM: &str = "data: {\"choices\":[{\"delta\":{\"content\":\" thinking\"}}]}\n\n\
     data: {\"choices\":[{\"delta\":{\"content\":\" more </think> the answer\"}}]}\n\n\
     data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
     data: [DONE]\n\n";

/// Fork (2026-12-12): nothing is declared. The first stream with these thinking
/// knobs passes through unchanged and is observed: a lone `</think>` is direct
/// evidence that the deployment prefills the tag, so the next request splits
/// the thinking from the answer and streams it as reasoning.
#[tokio::test]
async fn a_lone_closing_tag_is_learned_and_the_next_request_splits() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    assert!(
        !provider.thinking_inline_declared,
        "nothing declared: the streams decide"
    );
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "learn-model", None, PREFILLED_STREAM).await;
    assert_eq!(
        reasoning, "",
        "the first stream is passed through as before"
    );
    assert_eq!(answer, " thinking more </think> the answer");
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "learn-model", None, PREFILLED_STREAM).await;
    assert_eq!(reasoning, " thinking more ");
    assert_eq!(answer, "the answer");
}

/// A deployment that contradicts what was learned — a split stream that never
/// closes the tag — is dropped for the rest of the process: pass-through again,
/// and a later lone closing tag does not relearn it.
#[tokio::test]
async fn a_split_stream_that_never_closes_drops_what_was_learned_for_good() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    chat_round_trip(&listener, &provider, "flip-model", None, PREFILLED_STREAM).await;
    let never_closes = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "flip-model", None, never_closes).await;
    // The one request that pays for the wrong guess: shown as reasoning.
    assert_eq!(reasoning, " a plain answer");
    assert_eq!(answer, "");
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "flip-model", None, PREFILLED_STREAM).await;
    assert_eq!(reasoning, "", "dropped: back to pass-through");
    assert_eq!(answer, " thinking more </think> the answer");
}

/// A deployment that never shows a lone closing tag is never learned, however
/// many requests it serves; its streams stay exactly as before.
#[tokio::test]
async fn a_plain_deployment_is_never_learned() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let plain = "data: {\"choices\":[{\"delta\":{\"content\":\"<think>real tag</think> plain answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    // An explicit tag always splits; it is no evidence about a prefilled template.
    // The whitespace between the tag and the answer is not part of the answer.
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "plain-model", None, plain).await;
    assert_eq!(reasoning, "real tag");
    assert_eq!(answer, "plain answer");
    let no_tags = "data: {\"choices\":[{\"delta\":{\"content\":\" no tags here\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "plain-model", None, no_tags).await;
    assert_eq!(reasoning, "", "not learned from an explicit tag");
    assert_eq!(answer, " no tags here");
}

/// Declared off: the deployment's evidence is ignored and nothing is split —
/// not the prefilled span, not an explicit tag. The behaviour before the split.
#[tokio::test]
async fn a_declared_off_provider_does_not_learn() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    provider.thinking_inline = false;
    provider.thinking_inline_declared = true;
    for _ in 0..2 {
        let (reasoning, answer) = chat_round_trip(
            &listener,
            &provider,
            "off-model",
            Some(ReasoningEffort::High),
            PREFILLED_STREAM,
        )
        .await;
        assert_eq!(reasoning, "");
        assert_eq!(answer, " thinking more </think> the answer");
    }
    let explicit = "data: {\"choices\":[{\"delta\":{\"content\":\"<think>real tag</think> plain answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "off-model", None, explicit).await;
    assert_eq!(reasoning, "");
    assert_eq!(answer, "<think>real tag</think> plain answer");
}

/// A `<think>` the model writes mid-answer (it is asked about the tag) is not
/// a thinking span: the rest of the answer stays in the message.
#[tokio::test]
async fn a_tag_the_answer_quotes_mid_stream_stays_in_the_message() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let quoted = "data: {\"choices\":[{\"delta\":{\"content\":\"A chat template opens with \"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{\"content\":\"<think> and closes with </think>.\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    for _ in 0..2 {
        let (reasoning, answer) =
            chat_round_trip(&listener, &provider, "quoted-model", None, quoted).await;
        assert_eq!(reasoning, "");
        assert_eq!(
            answer,
            "A chat template opens with <think> and closes with </think>."
        );
    }
}

/// An explicit declaration wins over whatever the deployment would answer: `false`
/// keeps a prefilled template's inline thinking in the message, with no probe at all.
#[tokio::test]
async fn an_explicit_false_overrides_the_template() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = super::error_tests::provider(listener.local_addr().unwrap());
    provider.thinking_inline = false;
    provider.thinking_inline_declared = true;
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\" thinking\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{\"content\":\" more </think> the answer\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                data: [DONE]\n\n";
    let server = tokio::spawn(async move { support::serve_payload(&listener, body).await });
    let mut request = support::request(vec![support::user()]);
    request.model = "declared-false-model".to_owned();
    request.reasoning = Some(codex_api::Reasoning {
        effort: Some(ReasoningEffort::High),
        summary: None,
        context: None,
    });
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
    assert_eq!(reasoning, "", "declared false: no split");
    assert_eq!(answer, " thinking more </think> the answer");
}

/// How the server chunks the text changes nothing: a tag the answer quotes
/// stays in the message in one delta or in two, and a real opening tag split
/// across deltas at the stream's start is still recognised.
#[tokio::test]
async fn the_start_rule_does_not_depend_on_how_the_server_chunks_the_text() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let quoted = "data: {\"choices\":[{\"delta\":{\"content\":\"Example: <think>literal</think> complete\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "chunk-model", None, quoted).await;
    assert_eq!(reasoning, "");
    assert_eq!(answer, "Example: <think>literal</think> complete");

    let split_open = "data: {\"choices\":[{\"delta\":{\"content\":\"\\n<thi\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{\"content\":\"nk>real</think> the answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "chunk-model", None, split_open).await;
    assert_eq!(reasoning, "real");
    assert_eq!(answer, "the answer");
}

/// The tag rules describe OpenAI-compatible chat content. On the Anthropic
/// wire a literal `<think>` at the start of the text is the message, untouched.
#[tokio::test]
async fn another_wire_never_splits_tags() {
    let payload = support::ANTHROPIC_SSE.replace(
        "\"text\":\"ok\"",
        "\"text\":\"<think>literal</think> complete\"",
    );
    assert!(
        payload.contains("<think>literal"),
        "the fixture text was replaced"
    );
    let (address, server) = support::sequence_server(vec![payload]).await;
    let provider = provider(address);
    let request = support::request(vec![support::user()]);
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
    assert_eq!(reasoning, "");
    assert_eq!(answer, "<think>literal</think> complete");
}

/// A forced split is evidence for nobody: a declared `true` with a positive
/// tier must not be able to contradict what the automatic mode learned for the
/// same deployment and knobs.
#[tokio::test]
async fn a_forced_split_leaves_what_the_automatic_mode_learned_alone() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "shared-model", None, PREFILLED_STREAM).await;
    assert_eq!(
        reasoning, "",
        "no tier: the automatic mode, first stream as is"
    );
    assert_eq!(answer, " thinking more </think> the answer");
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "shared-model", None, PREFILLED_STREAM).await;
    assert_eq!(answer, "the answer", "learned: the automatic mode splits");
    assert_eq!(reasoning, " thinking more ");

    // A positive tier splits from the first stream; its stream never closes.
    let never_closes = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    for _ in 0..2 {
        let (reasoning, _) = chat_round_trip(
            &listener,
            &provider,
            "shared-model",
            Some(ReasoningEffort::High),
            never_closes,
        )
        .await;
        assert_eq!(reasoning, " a plain answer", "the declaration still splits");
    }

    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "shared-model", None, PREFILLED_STREAM).await;
    assert_eq!(
        reasoning, " thinking more ",
        "what the automatic mode learned is untouched by the forced splits"
    );
    assert_eq!(answer, "the answer");
}

/// Fork (2026-12-14): `thinking_inline = true` splits from the first stream
/// only when the request carries a positive tier — the condition under which
/// the measured deployment prefills the tag. Without a tier the declaration
/// hands the request to the automatic mode: a direct answer stays the answer,
/// a prefilled stream is learned like an undeclared provider's.
#[tokio::test]
async fn a_declared_true_without_a_tier_follows_the_automatic_mode() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    // Measured on m10092 at the default tier: the template does not prefill.
    let direct = "data: {\"choices\":[{\"delta\":{\"content\":\" 49\"}}]}\n\n\
                  data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                  data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "unset-model", None, direct).await;
    assert_eq!(
        reasoning, "",
        "nothing was assumed about the first sentence"
    );
    assert_eq!(answer, " 49");
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "unset-model", None, PREFILLED_STREAM).await;
    assert_eq!(
        reasoning, "",
        "the first prefilled stream is observed, not split"
    );
    assert_eq!(answer, " thinking more </think> the answer");
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "unset-model", None, PREFILLED_STREAM).await;
    assert_eq!(
        reasoning, " thinking more ",
        "learned from the stream before"
    );
    assert_eq!(answer, "the answer");
}

/// The user asked to turn thinking off and nothing could be encoded: the
/// request carries no thinking field, so it is the automatic mode plus the one
/// fallback notice — not a forced split, not a closed switch.
#[tokio::test]
async fn a_declared_true_with_an_unknown_off_encoding_falls_back_to_the_automatic_mode() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    let direct = "data: {\"choices\":[{\"delta\":{\"content\":\" 81\"}}]}\n\n\
                  data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                  data: [DONE]\n\n";
    let mut request = support::request(vec![support::user()]);
    request.model = "fallback-model".to_owned();
    request.reasoning = Some(codex_api::Reasoning {
        effort: Some(ReasoningEffort::None),
        summary: None,
        context: None,
    });
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let (served, seen) = tokio::join!(support::serve_payload(&listener, direct), async {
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
        let mut notices = 0;
        while let Some(Ok(event)) = stream.next().await {
            match event {
                ResponseEvent::ReasoningContentDelta { delta, .. } => reasoning.push_str(&delta),
                ResponseEvent::OutputTextDelta(delta) => answer.push_str(&delta),
                ResponseEvent::ReasoningControl(_) => notices += 1,
                _ => {}
            }
        }
        (reasoning, answer, notices)
    });
    let body = served["body"].clone();
    assert!(body.get("reasoning_effort").is_none() && body.get("chat_template_kwargs").is_none());
    assert_eq!(seen, (String::new(), " 81".to_owned(), 1));
}

/// The measured sequence: high → none → default → high on one deployment.
/// Each request is read as it was sent — a tier splits from the first stream,
/// the encoded switch is answered directly, no tier is the automatic mode.
#[tokio::test]
async fn high_none_default_high_follows_each_request() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    provider.thinking_off = Some(HashMap::from([(
        "seq-model".to_owned(),
        codex_client::ThinkingOff::ChatTemplateKwargs,
    )]));
    let sse = |text: &str| {
        let chunk = serde_json::json!({"choices": [{"index": 0, "delta": {"content": text}}]});
        let stop = r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#;
        format!("data: {chunk}\n\ndata: {stop}\n\ndata: [DONE]\n\n").leak()
    };
    let prefilled = sse(" plan </think> 81");
    let direct = |n: u32| sse(&format!(" {n}"));
    let d64 = direct(64);
    let d49 = direct(49);
    let (reasoning, answer) = chat_round_trip(
        &listener,
        &provider,
        "seq-model",
        Some(ReasoningEffort::High),
        prefilled,
    )
    .await;
    assert_eq!((reasoning.as_str(), answer.as_str()), (" plan ", "81"));
    let (reasoning, answer) = chat_round_trip(
        &listener,
        &provider,
        "seq-model",
        Some(ReasoningEffort::None),
        d64,
    )
    .await;
    assert_eq!((reasoning.as_str(), answer.as_str()), ("", " 64"));
    let (reasoning, answer) = chat_round_trip(&listener, &provider, "seq-model", None, d49).await;
    assert_eq!((reasoning.as_str(), answer.as_str()), ("", " 49"));
    let (reasoning, answer) = chat_round_trip(
        &listener,
        &provider,
        "seq-model",
        Some(ReasoningEffort::High),
        prefilled,
    )
    .await;
    assert_eq!((reasoning.as_str(), answer.as_str()), (" plan ", "81"));
}

/// A split stream whose thinking span closed with nothing after it: the
/// answer stays empty as the gateway sent it — the thinking is not recovered
/// into the answer — and the cause is reported on stderr.
#[tokio::test]
async fn a_closed_tag_with_no_answer_leaves_the_answer_empty() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\" thinking </think>\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
                data: [DONE]\n\n";
    let (reasoning, answer) = chat_round_trip(
        &listener,
        &provider,
        "empty-model",
        Some(ReasoningEffort::High),
        body,
    )
    .await;
    assert_eq!(reasoning, " thinking ");
    assert_eq!(answer, "", "nothing is recovered from the thinking");
}

/// Under the declaration the split reads the bytes, not the deltas: the same
/// text in one delta and in three gives the same reasoning and answer, and
/// the answer keeps its indentation after the tag.
#[tokio::test]
async fn under_a_declaration_the_split_does_not_depend_on_chunking_either() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = provider(listener.local_addr().unwrap());
    provider.thinking_inline = true;
    provider.thinking_inline_declared = true;
    let one = "data: {\"choices\":[{\"delta\":{\"content\":\"<b>reason</b></think>\\n    code\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let three = "data: {\"choices\":[{\"delta\":{\"content\":\"<b>\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{\"content\":\"reason</b></think>\\n\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{\"content\":\"    code\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    for body in [one, three] {
        let (reasoning, answer) = chat_round_trip(
            &listener,
            &provider,
            "chunk-declared-model",
            Some(ReasoningEffort::High),
            body,
        )
        .await;
        assert_eq!(reasoning, "<b>reason</b>");
        assert_eq!(answer, "    code");
    }
}

/// A backtick run of another length does not end inline code, so a tag shown
/// inside it is not evidence: the next round's ordinary answer stays whole.
#[tokio::test]
async fn a_tag_shown_inside_inline_code_does_not_poison_the_next_round() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let shown = "data: {\"choices\":[{\"delta\":{\"content\":\"`a `` b </think> c` more\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "tick-model", None, shown).await;
    assert_eq!(reasoning, "");
    assert_eq!(answer, "`a `` b </think> c` more");
    let plain = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "tick-model", None, plain).await;
    assert_eq!(
        reasoning, "",
        "nothing was learned from a tag inside inline code"
    );
    assert_eq!(answer, " a plain answer");
}

/// A closing tag inside an indented code block — a blank line, then four
/// columns — is code, not evidence: the next round's ordinary answer stays whole.
#[tokio::test]
async fn a_tag_in_an_indented_code_block_does_not_poison_the_next_round() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let shown = "data: {\"choices\":[{\"delta\":{\"content\":\"Example:\\n\\n    </think>\\n\\nthat closes it\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "indent-model", None, shown).await;
    assert_eq!(reasoning, "");
    assert_eq!(answer, "Example:\n\n    </think>\n\nthat closes it");
    let plain = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "indent-model", None, plain).await;
    assert_eq!(
        reasoning, "",
        "nothing was learned from a tag inside an indented code block"
    );
    assert_eq!(answer, " a plain answer");
}

/// A closing tag indented right after a heading or a thematic break is code —
/// those are single-line blocks, which no paragraph continues — and so is no
/// evidence: the next round's ordinary answer stays whole.
#[tokio::test]
async fn a_tag_indented_after_a_heading_or_a_rule_does_not_poison_the_next_round() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let stop = r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    for (model, shown) in [
        ("heading-model", "# Title\n    </think>\n\nthat closes it"),
        ("rule-model", "---\n    </think>\n\nthat closes it"),
    ] {
        let chunk = serde_json::json!({"choices": [{"delta": {"content": shown}}]});
        let body: &'static str =
            format!("data: {chunk}\n\ndata: {stop}\n\ndata: [DONE]\n\n").leak();
        let (reasoning, answer) = chat_round_trip(&listener, &provider, model, None, body).await;
        assert_eq!(reasoning, "", "{model}");
        assert_eq!(answer, shown, "{model}");

        let plain = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
             data: [DONE]\n\n";
        let (reasoning, answer) = chat_round_trip(&listener, &provider, model, None, plain).await;
        assert_eq!(reasoning, "", "{model}: nothing was learned from code");
        assert_eq!(answer, " a plain answer", "{model}");
    }
}

/// One Chat round trip with a function tool declared. `frames` are the chunk
/// objects of the scripted reply; returns every event the stream produced.
async fn tooled_round_trip(
    listener: &tokio::net::TcpListener,
    provider: &codex_api::Provider,
    model: &str,
    frames: Vec<serde_json::Value>,
) -> Vec<Result<ResponseEvent, codex_api::ApiError>> {
    let mut payload: String = frames
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect();
    payload.push_str("data: [DONE]\n\n");
    let mut request = support::request(vec![support::user()]);
    request.model = model.to_owned();
    support::set_tools(
        &mut request,
        serde_json::json!([{"type":"function","name":"lookup","parameters":{"type":"object","properties":{}}}]),
    );
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let (served, events) = tokio::join!(support::serve_payload(listener, &payload), async {
        let mut stream = stream_via_rig(
            &request,
            provider,
            &auth,
            http::HeaderMap::new(),
            RigProtocol::Chat,
            Duration::from_secs(5),
        )
        .await
        .expect("reaches the wire");
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event);
        }
        events
    });
    drop(served);
    events
}

fn chunk(delta: serde_json::Value, finish: Option<&str>) -> serde_json::Value {
    let mut choice = serde_json::json!({"index":0,"delta":delta});
    if let Some(finish) = finish {
        choice["finish_reason"] = serde_json::json!(finish);
    }
    serde_json::json!({"choices":[choice]})
}

const LOOKUP_CALL: &str =
    r#"{"index":0,"id":"call-1","type":"function","function":{"name":"lookup","arguments":"{}"}}"#;

/// The answer text before a tool call and the text after it are two message
/// items: a closing tag half of which came on each side was never written.
#[tokio::test]
async fn a_tag_stitched_across_a_tool_call_is_no_evidence() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let frames = vec![
        chunk(serde_json::json!({"content":"</thi"}), None),
        chunk(
            serde_json::json!({"tool_calls":[serde_json::from_str::<serde_json::Value>(LOOKUP_CALL).expect("call")]}),
            None,
        ),
        chunk(serde_json::json!({"content":"nk> tail"}), None),
        chunk(serde_json::json!({}), Some("tool_calls")),
    ];
    let events = tooled_round_trip(&listener, &provider, "stitch-model", frames).await;
    let mut reasoning = String::new();
    let mut answer = String::new();
    for event in events.into_iter().flatten() {
        match event {
            ResponseEvent::ReasoningContentDelta { delta, .. } => reasoning.push_str(&delta),
            ResponseEvent::OutputTextDelta(delta) => answer.push_str(&delta),
            _ => {}
        }
    }
    assert_eq!(reasoning, "");
    assert_eq!(answer, "</think> tail", "two items, shown as they came");
    let plain = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "stitch-model", None, plain).await;
    assert_eq!(
        reasoning, "",
        "a tag stitched across two items taught nothing"
    );
    assert_eq!(answer, " a plain answer");
}

fn call_with(arguments: &str) -> serde_json::Value {
    serde_json::json!({"tool_calls":[{"index":0,"id":"call-1","type":"function","function":{"name":"lookup","arguments":arguments}}]})
}

async fn text_reasoning_answer(
    listener: &tokio::net::TcpListener,
    provider: &codex_api::Provider,
    model: &str,
    frames: Vec<serde_json::Value>,
) -> (String, String, bool) {
    let events = tooled_round_trip(listener, provider, model, frames).await;
    let failed = events.iter().any(|event| event.is_err());
    let mut reasoning = String::new();
    let mut answer = String::new();
    for event in events.into_iter().flatten() {
        match event {
            ResponseEvent::ReasoningContentDelta { delta, .. } => reasoning.push_str(&delta),
            ResponseEvent::OutputTextDelta(delta) => answer.push_str(&delta),
            _ => {}
        }
    }
    (reasoning, answer, failed)
}

const PLAIN_SSE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
     data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
     data: [DONE]\n\n";

/// A stream whose tool call carried arguments nothing can parse completes at
/// the bridge — the tool layer answers the model — but the request that
/// continues the turn fails on them. It is no evidence.
#[tokio::test]
async fn a_stream_whose_tool_arguments_nothing_parses_is_no_evidence() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let frames = vec![
        chunk(
            serde_json::json!({"content":"thinking </think> answer"}),
            None,
        ),
        chunk(call_with("{"), None),
        chunk(serde_json::json!({}), Some("stop")),
    ];
    let (reasoning, answer, failed) =
        text_reasoning_answer(&listener, &provider, "unparsable-model", frames).await;
    assert!(!failed, "the stream itself completes");
    assert_eq!(reasoning, "");
    assert_eq!(answer, "thinking </think> answer");
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "unparsable-model", None, PLAIN_SSE).await;
    assert_eq!(
        reasoning, "",
        "nothing learned from a stream the turn cannot continue"
    );
    assert_eq!(answer, " a plain answer");
}

/// Half a closing tag before a tool call and half after it: the span stays
/// open, and nothing of the later item's text is swallowed as a tag.
#[tokio::test]
async fn a_half_closing_tag_inside_the_span_is_not_stitched_across_a_tool_call() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let frames = vec![
        chunk(serde_json::json!({"content":"<think>plan </thi"}), None),
        chunk(call_with("{}"), None),
        chunk(serde_json::json!({"content":"nk> ordinary"}), None),
        chunk(serde_json::json!({}), Some("stop")),
    ];
    let (reasoning, answer, failed) =
        text_reasoning_answer(&listener, &provider, "half-close-model", frames).await;
    assert!(!failed);
    assert_eq!(
        reasoning, "plan </think> ordinary",
        "all of it is thinking: the span never closed"
    );
    assert_eq!(answer, "");
}

/// Half an opening tag on each side of a tool call is not an opening tag: it
/// cancels nothing, and the lone closing tag of the second item is evidence.
#[tokio::test]
async fn an_opening_tag_stitched_across_items_cancels_nothing() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let frames = vec![
        chunk(serde_json::json!({"content":"<thi"}), None),
        chunk(call_with("{}"), None),
        chunk(serde_json::json!({"content":"nk>a</think>b"}), None),
        chunk(serde_json::json!({}), Some("stop")),
    ];
    let (reasoning, answer, failed) =
        text_reasoning_answer(&listener, &provider, "half-open-model", frames).await;
    assert!(!failed);
    assert_eq!(reasoning, "");
    assert_eq!(answer, "<think>a</think>b", "shown as it came");
    let prefilled = "data: {\"choices\":[{\"delta\":{\"content\":\" thinking\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{\"content\":\" more </think> the answer\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
         data: [DONE]\n\n";
    let (reasoning, answer) =
        chat_round_trip(&listener, &provider, "half-open-model", None, prefilled).await;
    assert_eq!(
        reasoning, " thinking more ",
        "learned from the second item's own closing tag"
    );
    assert_eq!(answer, "the answer");
}

/// A thinking span interrupted by a tool call ends its reasoning item at the
/// call and continues in a new one. Core treats a delta that arrives for an
/// item after its `Done` as a protocol fault, so the order matters.
#[tokio::test]
async fn a_span_straddling_a_tool_call_is_two_well_ordered_reasoning_items() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    let frames = vec![
        chunk(serde_json::json!({"content":"<think>plan </thi"}), None),
        chunk(call_with("{}"), None),
        chunk(
            serde_json::json!({"content":"nk> still</think> the answer"}),
            None,
        ),
        chunk(serde_json::json!({}), Some("stop")),
    ];
    let events = tooled_round_trip(&listener, &provider, "straddle-model", frames).await;
    let mut trace: Vec<String> = Vec::new();
    let mut open_reasoning = 0usize;
    let mut open_message = 0usize;
    for event in events {
        let event = event.expect("the stream completes");
        match &event {
            ResponseEvent::OutputItemAdded(item) => {
                match item {
                    codex_protocol::models::ResponseItem::Reasoning { .. } => open_reasoning += 1,
                    codex_protocol::models::ResponseItem::Message { .. } => open_message += 1,
                    _ => {}
                }
                trace.push("added".to_owned());
            }
            ResponseEvent::OutputItemDone(item) => {
                match item {
                    codex_protocol::models::ResponseItem::Reasoning { .. } => {
                        assert!(
                            open_reasoning > 0,
                            "a reasoning Done with no reasoning item open"
                        );
                        open_reasoning -= 1;
                    }
                    codex_protocol::models::ResponseItem::Message { .. } => {
                        assert!(open_message > 0, "a message Done with no message item open");
                        open_message -= 1;
                    }
                    _ => {}
                }
                trace.push("done".to_owned());
            }
            ResponseEvent::ReasoningContentDelta { delta, .. } => {
                assert!(
                    open_reasoning > 0,
                    "a reasoning delta after its item's Done: {trace:?}"
                );
                trace.push(format!("think:{delta:?}"));
            }
            ResponseEvent::OutputTextDelta(delta) => {
                assert!(
                    open_message > 0,
                    "a text delta after its item's Done: {trace:?}"
                );
                trace.push(format!("text:{delta:?}"));
            }
            ResponseEvent::ToolCallInputDelta { .. } => trace.push("call".to_owned()),
            _ => {}
        }
    }
    assert_eq!(
        trace,
        [
            "added",
            "think:\"plan \"",
            "think:\"</thi\"",
            "done",
            "added",
            "call",
            "done",
            "added",
            "think:\"nk> still\"",
            "done",
            "added",
            "text:\"the answer\"",
            "done",
        ],
    );
}

/// After the route learned a prefilled template, a reply that is nothing but
/// a partial closing tag shows an empty answer: the stream's end flushes the
/// held text to reasoning. That contradicts what was learned, so the key is
/// dropped — and the next ordinary answer stays whole, not one turn later.
#[tokio::test]
async fn a_reply_of_only_a_partial_tag_drops_the_learned_key_at_its_end() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = provider(listener.local_addr().unwrap());
    for (model, body) in [
        (
            "partial-model",
            "data: {\"choices\":[{\"delta\":{\"content\":\"</thi\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
             data: [DONE]\n\n",
        ),
        (
            "partial-model-two-deltas",
            "data: {\"choices\":[{\"delta\":{\"content\":\"<\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"/thi\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
             data: [DONE]\n\n",
        ),
    ] {
        // Learn the prefilled route first (a dropped key is never relearned,
        // so each shape gets a route of its own).
        chat_round_trip(&listener, &provider, model, None, PREFILLED_STREAM).await;
        let (_, answer) =
            chat_round_trip(&listener, &provider, model, None, PREFILLED_STREAM).await;
        assert_eq!(answer, "the answer", "{model}: learned, the route splits");

        let (reasoning, answer) = chat_round_trip(&listener, &provider, model, None, body).await;
        assert_eq!(
            reasoning, "</thi",
            "{model}: the whole reply went to reasoning"
        );
        assert_eq!(answer, "", "{model}: and the answer is empty");
        let plain = "data: {\"choices\":[{\"delta\":{\"content\":\" a plain answer\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
             data: [DONE]\n\n";
        let (reasoning, answer) = chat_round_trip(&listener, &provider, model, None, plain).await;
        assert_eq!(
            reasoning, "",
            "{model}: the key was dropped at the end of that reply"
        );
        assert_eq!(answer, " a plain answer");
    }
}
