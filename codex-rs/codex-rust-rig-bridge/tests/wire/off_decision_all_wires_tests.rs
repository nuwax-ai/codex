//! Anthropic and Responses wires: an explicit "reasoning off" intent follows
//! the one decision the Chat wire already had (plan 2026-12-14 §3.2) instead
//! of each wire improvising — Anthropic sent rig's `thinking: disabled`, or
//! was refused while rig built the request, and Responses passed
//! `effort: "none"` through. Assertions sit on the final HTTP body the bridge
//! sends. The Chat wire's own cases are in `off_decision_tests.rs`.

use super::support;
use codex_api::Reasoning;
use codex_api::ReasoningControlEvent;
use codex_api::ResponseEvent;
use codex_api::ResponsesApiRequest;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::ReasoningControlEffective;
use codex_protocol::protocol::ReasoningControlFallbackReason;
use codex_rust_rig_bridge::RigProtocol;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;

const WIRES: [RigProtocol; 2] = [RigProtocol::Anthropic, RigProtocol::Responses];
/// A gateway model: no catalog row.
const UNKNOWN: &str = "review-model";
/// The catalog states `reasoning: false` for it, under one vendor.
const NEVER_THINKS: &str = "MiniMaxAI/MiniMax-M2.5";
/// The catalog records a `toggle` for it, and that is all.
const CATALOG_TOGGLE: &str = "deepseek-v4-pro";
/// The catalog says it always thinks.
const ALWAYS_THINKS: &str = "glm-5.3";

fn request(model: &str, effort: Option<ReasoningEffort>) -> ResponsesApiRequest {
    let mut request = support::request(vec![support::user()]);
    request.model = model.to_owned();
    if let Some(effort) = effort {
        request.reasoning = Some(Reasoning {
            effort: Some(effort),
            summary: None,
            context: None,
        });
    }
    request
}

fn off(model: &str) -> ResponsesApiRequest {
    request(model, Some(ReasoningEffort::None))
}

fn declared_levels() -> Vec<String> {
    vec!["low".into(), "high".into()]
}

/// What an Anthropic body says about reasoning: the effort and the thinking
/// switch, whichever are present.
fn anthropic_knobs(body: &Value) -> Vec<&'static str> {
    ["thinking", "output_config"]
        .into_iter()
        .filter(|key| body.get(*key).is_some())
        .collect()
}

fn notices(events: &[ResponseEvent]) -> Vec<ReasoningControlEvent> {
    events
        .iter()
        .filter_map(|event| match event {
            ResponseEvent::ReasoningControl(event) => Some(event.clone()),
            _ => None,
        })
        .collect()
}

/// The off request left nothing behind on the wire.
fn assert_omitted(wire: RigProtocol, body: &Value) {
    match wire {
        RigProtocol::Anthropic => assert!(
            anthropic_knobs(body).is_empty(),
            "no thinking switch, no effort: {body}"
        ),
        _ => assert!(
            body.get("reasoning").is_none(),
            "the whole field is absent, not a null: {body}"
        ),
    }
}

fn assert_one_notice(events: &[ResponseEvent], reason: ReasoningControlFallbackReason) {
    let notices = notices(events);
    assert_eq!(
        notices.len(),
        1,
        "exactly one notice for the request: {notices:?}"
    );
    assert_eq!(notices[0].requested, ReasoningEffort::None);
    assert_eq!(
        notices[0].effective,
        ReasoningControlEffective::VendorDefault
    );
    assert_eq!(notices[0].reason, Some(reason));
}

/// The precondition: only an explicit off intent enters the decision. A
/// positive tier travels exactly as before, whatever the provider says about
/// turning reasoning off — a declared `false` refuses nothing but off.
#[tokio::test]
async fn positive_tiers_are_untouched_on_both_wires() {
    for wire in WIRES {
        for effort in [&ReasoningEffort::High, &ReasoningEffort::Low] {
            let mut bodies = Vec::new();
            for can_disable in [None, Some(false), Some(true)] {
                let (body, events, error) = support::run_with_provider(
                    wire,
                    &request(UNKNOWN, Some(effort.clone())),
                    |p| {
                        p.reasoning_can_disable = can_disable;
                    },
                )
                .await;
                assert!(
                    error.is_none(),
                    "{wire:?} {effort:?} {can_disable:?}: {error:?}"
                );
                assert!(
                    notices(&events).is_empty(),
                    "{wire:?} {effort:?}: a positive tier is never a fallback"
                );
                match wire {
                    RigProtocol::Anthropic => {
                        assert_eq!(
                            body["output_config"],
                            json!({"effort": effort.as_str()}),
                            "{can_disable:?}: {body}"
                        );
                        assert!(body.get("thinking").is_none(), "{body}");
                    }
                    _ => assert_eq!(
                        body,
                        serde_json::to_value(&request(UNKNOWN, Some(effort.clone())))
                            .expect("serialize request"),
                        "{can_disable:?}: the passthrough stays verbatim"
                    ),
                }
                bodies.push(body);
            }
            assert_eq!(bodies[0], bodies[1], "{wire:?}: `false` changes no tier");
            assert_eq!(bodies[0], bodies[2], "{wire:?}: `true` changes no tier");
        }
    }
}

/// Nothing declared: no parameter is sent and the user is told once that the
/// request used the deployment default — on Anthropic with or without
/// declared tiers (the tiers used to make rig refuse the request).
#[tokio::test]
async fn an_undeclared_route_omits_the_parameter_and_reports_once() {
    for wire in WIRES {
        for levels in [None, Some(declared_levels())] {
            let (body, events, error) =
                support::run_with_provider(wire, &off(UNKNOWN), |provider| {
                    provider.reasoning_effort_levels = levels.clone();
                })
                .await;
            assert!(error.is_none(), "{wire:?} {levels:?}: {error:?}");
            assert_omitted(wire, &body);
            assert_one_notice(&events, ReasoningControlFallbackReason::OffEncodingUnknown);
        }
    }
}

/// The catalog decides nothing that is sent. A model it says always thinks
/// was refused here while rig built the request; a model it records a
/// `toggle` for was sent `thinking: disabled`. Both are omitted now, with the
/// notice, until the operator declares the capability.
#[tokio::test]
async fn the_catalog_decides_nothing_that_is_sent() {
    for wire in WIRES {
        for model in [ALWAYS_THINKS, CATALOG_TOGGLE] {
            let (body, events, error) = support::run_with_provider(wire, &off(model), |provider| {
                provider.reasoning_effort_levels = Some(declared_levels());
            })
            .await;
            assert!(error.is_none(), "{wire:?} {model}: {error:?}");
            assert_omitted(wire, &body);
            assert_one_notice(&events, ReasoningControlFallbackReason::OffEncodingUnknown);
        }
    }
}

/// A model the catalog states never thinks is omitted silently: a notice
/// there would say "could not be turned off" about a model that was never on.
#[tokio::test]
async fn a_model_that_never_thinks_is_omitted_silently() {
    for wire in WIRES {
        let (body, events, error) =
            support::run_with_provider(wire, &off(NEVER_THINKS), |provider| {
                provider.reasoning_effort_levels = Some(declared_levels());
            })
            .await;
        assert!(error.is_none(), "{wire:?}: {error:?}");
        assert_omitted(wire, &body);
        assert!(
            notices(&events).is_empty(),
            "{wire:?}: no notice for a non-reasoning model"
        );
    }
}

/// Stating the capability sends the wire's standard spelling — Anthropic
/// `thinking: disabled` whatever tiers are declared, Responses the request as
/// it came — and nothing is reported.
#[tokio::test]
async fn a_declared_capability_sends_the_standard_spelling() {
    for levels in [None, Some(declared_levels())] {
        let (body, events, error) =
            support::run_with_provider(RigProtocol::Anthropic, &off(UNKNOWN), |provider| {
                provider.reasoning_can_disable = Some(true);
                provider.reasoning_effort_levels = levels.clone();
            })
            .await;
        assert!(error.is_none(), "{levels:?}: {error:?}");
        assert_eq!(
            body["thinking"],
            json!({"type": "disabled"}),
            "{levels:?}: {body}"
        );
        assert!(body.get("output_config").is_none(), "{body}");
        assert!(notices(&events).is_empty(), "{levels:?}");
    }
    let (body, events, error) =
        support::run_with_provider(RigProtocol::Responses, &off(UNKNOWN), |provider| {
            provider.reasoning_can_disable = Some(true);
        })
        .await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        body,
        serde_json::to_value(&off(UNKNOWN)).expect("serialize request"),
        "verbatim"
    );
    assert_eq!(body["reasoning"]["effort"], "none");
    assert!(notices(&events).is_empty());
}

/// A declared `false` is refused before any request leaves, on both wires,
/// and the refusal says what to unset.
#[tokio::test]
async fn a_declared_false_refuses_before_any_request() {
    for wire in WIRES {
        let (body, events, error) = support::run_with_provider(wire, &off(UNKNOWN), |provider| {
            provider.reasoning_can_disable = Some(false);
        })
        .await;
        let error = error.expect("refused locally");
        let message = error.to_string();
        assert!(
            message.contains(UNKNOWN)
                && message.contains("reasoning_can_disable")
                && message.contains("NUWAX_DISABLE_THINKING"),
            "{wire:?}: {message}"
        );
        assert!(body.is_null(), "{wire:?}: nothing reached the wire: {body}");
        assert!(events.is_empty(), "{wire:?}: {events:?}");
    }
}

/// Responses omits the whole `reasoning` field: a summary configured beside
/// the off effort goes with it, and the field is absent rather than `null`.
#[tokio::test]
async fn responses_omits_the_whole_reasoning_field() {
    let mut request = off(UNKNOWN);
    request.reasoning.as_mut().expect("off request").summary = Some(ReasoningSummary::Auto);
    let (body, events, error) =
        support::run_with_provider(RigProtocol::Responses, &request, |_| {}).await;
    assert!(error.is_none(), "{error:?}");
    assert_eq!(
        serde_json::to_value(&request).expect("serialize request")["reasoning"],
        json!({"effort": "none", "summary": "auto"}),
        "the fixture carries both"
    );
    assert_omitted(RigProtocol::Responses, &body);
    assert_one_notice(&events, ReasoningControlFallbackReason::OffEncodingUnknown);
}
