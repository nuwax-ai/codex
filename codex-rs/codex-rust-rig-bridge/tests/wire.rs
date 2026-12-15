// Test fixtures should fail immediately when setup or captured data is invalid.
#![allow(clippy::expect_used, clippy::unwrap_used)]

#[path = "wire/auth_normalization_tests.rs"]
mod auth_normalization_tests;
#[path = "wire/auth_tests.rs"]
mod auth_tests;
#[path = "wire/cancellation_tests.rs"]
mod cancellation_tests;
#[path = "wire/chat_terminal_tests.rs"]
mod chat_terminal_tests;
#[path = "wire/effort_style_tests.rs"]
mod effort_style_tests;
#[path = "wire/error_tests.rs"]
mod error_tests;
#[path = "wire/history_tests.rs"]
mod history_tests;
#[path = "wire/hosted_tools/mod.rs"]
mod hosted_tools_wire_tests;
#[path = "wire/identity_replay_tests.rs"]
mod identity_replay_tests;
#[path = "wire/max_tokens_tests.rs"]
mod max_tokens_tests;
#[path = "wire/mcp_structured_media_tests.rs"]
mod mcp_structured_media_tests;
#[path = "wire/off_decision_all_wires_tests.rs"]
mod off_decision_all_wires_tests;
#[path = "wire/off_decision_tests.rs"]
mod off_decision_tests;
#[path = "wire/pause_turn_tests.rs"]
mod pause_turn_tests;
#[path = "wire/request_id_tests.rs"]
mod request_id_tests;
#[path = "wire/request_retry_tests.rs"]
mod request_retry_tests;
#[path = "wire/responses_regression_tests.rs"]
mod responses_regression_tests;
#[path = "wire/responses_wire_tests.rs"]
mod responses_wire_tests;
#[path = "wire/scope_replay_tests.rs"]
mod scope_replay_tests;
mod support;
#[path = "wire/terminal_tests.rs"]
mod terminal_tests;
#[path = "wire/usage_tests.rs"]
mod usage_tests;
#[path = "wire/version_tests.rs"]
mod version_tests;

use codex_api::Provider;
use codex_api::SharedAuthProvider;
use codex_rust_rig_bridge::stream_via_rig;
use std::sync::Arc;
use std::time::Duration;

use codex_api::Reasoning;
use codex_api::ResponseEvent;
use codex_api::TextControls;
use codex_api::TextFormat;
use codex_api::TextFormatType;
use codex_protocol::openai_models::ReasoningEffort;
use codex_rust_rig_bridge::RigProtocol;
use pretty_assertions::assert_eq;
use serde_json::json;
use support::IMAGE;
use support::capture;
use support::capture_refusal;
use support::capture_with_levels;
use support::request;
use support::set_tools;
use support::user;

#[tokio::test]
async fn final_chat_request_preserves_url_headers_role_effort_and_request_id() {
    let mut request = request(vec![
        json!({"type":"message","role":"developer","content":[{"type":"input_text","text":"developer rule"}]}),
        user(),
    ]);
    request.reasoning = Some(Reasoning {
        effort: Some(ReasoningEffort::Medium),
        summary: None,
        context: None,
    });
    let (wire, events, id) = capture(&request, RigProtocol::Chat).await;
    assert_eq!(
        wire["request_line"],
        "POST /v1/chat/completions?existing=a%26b&api-version=version+with+%26+spaces HTTP/1.1"
    );
    assert!(
        wire["headers"]
            .as_str()
            .unwrap()
            .contains("x-gateway-auth: Bearer local-test-dummy")
    );
    assert_eq!(
        wire["body"]["messages"][0],
        json!({"role":"system","content":"developer rule"})
    );
    assert_eq!(wire["body"]["reasoning_effort"], "medium");
    assert_eq!(id.as_deref(), Some("req-local"));
    assert!(events.iter().any(
        |event| matches!(event, ResponseEvent::ServerModel(model) if model == "server-model")
    ));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, ResponseEvent::Completed { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn output_schema_survives_first_tool_turn_on_both_protocols() {
    for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
        let mut request = request(vec![user()]);
        set_tools(
            &mut request,
            json!([{"type":"function","name":"lookup","strict":false,"parameters":{"type":"object","properties":{}}}]),
        );
        let schema = json!({"type":"object","properties":{"answer":{"type":"string"}},"required":["answer"],"additionalProperties":false});
        request.text = Some(TextControls {
            verbosity: None,
            format: Some(TextFormat {
                r#type: TextFormatType::JsonSchema,
                strict: false,
                name: "answer_shape".into(),
                schema: schema.clone(),
            }),
        });
        request.parallel_tool_calls = false;
        let (wire, _, _) = capture(&request, protocol).await;
        match protocol {
            RigProtocol::Responses => {
                // Passthrough fidelity is asserted exhaustively in the
                // responses wire suite; this conversion-matrix test stays
                // scoped to the converting wires below.
            }
            RigProtocol::Chat => {
                assert!(
                    wire["body"]["tools"][0]["function"].get("strict").is_none(),
                    "Chat must not expose strict:false in a model-visible tool: {wire}"
                );
                assert_eq!(wire["body"]["store"], false);
                assert_eq!(
                    wire["body"]["response_format"],
                    json!({"type":"json_schema","json_schema":{"name":"answer_shape","strict":false,"schema":schema}})
                );
            }
            RigProtocol::Anthropic => {
                assert_eq!(wire["body"]["output_config"]["format"]["schema"], schema);
                assert!(
                    wire["body"]["tools"][0].get("strict").is_none(),
                    "Anthropic must not expose strict:false in a model-visible tool: {wire}"
                );
                assert_eq!(
                    wire["body"]["tool_choice"]["disable_parallel_tool_use"],
                    true
                );
                assert!(wire["body"].get("parallel_tool_calls").is_none());
                assert_eq!(
                    wire["request_line"],
                    "POST /v1/messages?existing=a%26b&api-version=version+with+%26+spaces HTTP/1.1"
                );
            }
        }
    }
}

#[tokio::test]
async fn anthropic_wire_carries_effort_and_service_tier_where_they_overlap() {
    let cases = [
        (ReasoningEffort::Low, "low"),
        (ReasoningEffort::Minimal, "low"),
        (ReasoningEffort::Medium, "medium"),
        (ReasoningEffort::High, "high"),
        (ReasoningEffort::XHigh, "xhigh"),
        (ReasoningEffort::Max, "max"),
        (ReasoningEffort::Ultra, "max"),
    ];
    for (effort, expected) in cases {
        let mut req = request(vec![user()]);
        req.reasoning = Some(Reasoning {
            effort: Some(effort.clone()),
            summary: None,
            context: None,
        });
        // No declared tiers: rig answers from its own catalog, which lists
        // nothing for a gateway model, so the wire stays permissive and the
        // level goes out as asked.
        let (wire, _, _) = capture(&req, RigProtocol::Anthropic).await;
        assert_eq!(
            wire["body"]["output_config"]["effort"], expected,
            "effort {effort:?} should map to {expected}"
        );
    }
    // No-overlap values stay absent rather than risking gateway degradation.
    for effort in [ReasoningEffort::None, ReasoningEffort::Persistent] {
        let mut req = request(vec![user()]);
        req.reasoning = Some(Reasoning {
            effort: Some(effort.clone()),
            summary: None,
            context: None,
        });
        let (wire, _, _) = capture(&req, RigProtocol::Anthropic).await;
        assert!(
            wire["body"].get("output_config").is_none(),
            "{effort:?} must not inject output_config"
        );
    }
    // Service tiers: only the two matching semantics cross over.
    for (tier, expected) in [("auto", "auto"), ("standard", "standard_only")] {
        let mut req = request(vec![user()]);
        req.service_tier = Some(tier.into());
        let (wire, _, _) = capture(&req, RigProtocol::Anthropic).await;
        assert_eq!(wire["body"]["service_tier"], expected, "tier {tier}");
    }
    let mut req = request(vec![user()]);
    req.service_tier = Some("flex".into());
    let (wire, _, _) = capture(&req, RigProtocol::Anthropic).await;
    assert!(wire["body"].get("service_tier").is_none());
    // The chat wire keeps its own effort spelling and gains none of the above.
    let mut req = request(vec![user()]);
    req.reasoning = Some(Reasoning {
        effort: Some(ReasoningEffort::High),
        summary: None,
        context: None,
    });
    let (wire, _, _) = capture(&req, RigProtocol::Chat).await;
    assert_eq!(wire["body"]["reasoning_effort"], "high");
    assert!(wire["body"].get("output_config").is_none());
    // Chat carries the level alone and keeps the legacy output-cap spelling,
    // which is what a compatible gateway reads. Both are why Chat cannot take
    // rig's typed channel — see the note in `convert_request.rs`.
    assert!(
        wire["body"].get("thinking").is_none(),
        "the Chat wire carries the level alone: {}",
        wire["body"]
    );
    assert!(
        wire["body"].get("max_completion_tokens").is_none(),
        "the Chat wire must keep the legacy output-cap spelling: {}",
        wire["body"]
    );
}

/// The Chat wire's own gate. rig's Chat dialect couples "may I validate this
/// effort" to "rename the output cap", so the tier rule is the bridge's — but
/// it is the same rule, in the same vocabulary, refusing at the same point:
/// before the wire is built.
#[tokio::test]
async fn a_declared_tier_list_gates_the_chat_wire() {
    let declared = Some(vec!["low".to_owned(), "high".to_owned(), "max".to_owned()]);
    // A declared tier is sent, and the body is untouched by having declared it.
    let mut req = request(vec![user()]);
    req.reasoning = Some(Reasoning {
        effort: Some(ReasoningEffort::High),
        summary: None,
        context: None,
    });
    let (wire, _, _) = capture_with_levels(&req, RigProtocol::Chat, declared.clone()).await;
    assert_eq!(wire["body"]["reasoning_effort"], "high");
    assert!(wire["body"].get("max_completion_tokens").is_none());

    // A tier the model lacks is refused before anything is sent.
    let mut req = request(vec![user()]);
    req.reasoning = Some(Reasoning {
        effort: Some(ReasoningEffort::Medium),
        summary: None,
        context: None,
    });
    let (refusal, saw_request) = capture_refusal(&req, RigProtocol::Chat, declared.clone()).await;
    assert!(
        refusal.contains("`medium`") && refusal.contains("`max`"),
        "the missing tier and the ones the model takes must both be named: {refusal}"
    );
    assert!(
        !saw_request,
        "the refusal must happen before anything is sent: {refusal}"
    );

    // Turning reasoning off on a route that *says* it cannot be turned off is
    // refused before anything is sent (plan §2.0, 2026-12-05). A bare tier
    // list no longer implies "always thinks": an explicit off on a route with
    // no declaration falls back to the vendor default with a notice instead
    // (see off_decision_tests.rs).
    let mut req = request(vec![user()]);
    req.reasoning = Some(Reasoning {
        effort: Some(ReasoningEffort::None),
        summary: None,
        context: None,
    });
    let mut refused = local_provider_refusing_off(declared);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    refused.base_url = format!("http://{address}/v1");
    let server = tokio::spawn(async move {
        let accepted = tokio::time::timeout(Duration::from_millis(500), listener.accept()).await;
        accepted.is_ok()
    });
    let auth: SharedAuthProvider = Arc::new(support::DummyAuth);
    let started = stream_via_rig(
        &req,
        &refused,
        &auth,
        http::HeaderMap::new(),
        RigProtocol::Chat,
        Duration::from_secs(3),
    )
    .await;
    let refusal = match started {
        Err(error) => error.to_string(),
        Ok(_) => panic!("the route says it cannot be turned off: the turn must be refused"),
    };
    let saw_request = tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    assert!(
        refusal.contains("reasoning_can_disable = false")
            && refusal.contains("NUWAX_DISABLE_THINKING"),
        "turning thinking off must be refused naming the declaration and the switch: {refusal}"
    );
    assert!(!saw_request, "the refusal must happen before sending");
}

/// A loopback provider that declares tiers and says the model cannot be
/// turned off.
fn local_provider_refusing_off(effort_levels: Option<Vec<String>>) -> Provider {
    let mut provider = support::local_provider_for_test();
    provider.reasoning_effort_levels = effort_levels;
    provider.reasoning_can_disable = Some(false);
    provider
}

/// A tier word rig does not spell fails before the wire is built on either
/// protocol, naming the knob and rig's own vocabulary.
#[tokio::test]
async fn an_undeclared_tier_word_is_refused_on_both_wires() {
    for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
        let mut req = request(vec![user()]);
        req.reasoning = Some(Reasoning {
            effort: Some(ReasoningEffort::High),
            summary: None,
            context: None,
        });
        let (refusal, saw_request) = capture_refusal(
            &req,
            protocol,
            Some(vec!["low".to_owned(), "hih".to_owned()]),
        )
        .await;
        assert!(
            refusal.contains("`hih`") && refusal.contains("`xhigh`"),
            "{protocol:?}: the offending word and rig's accepted words must both be named: {refusal}"
        );
        assert!(
            !saw_request,
            "{protocol:?}: a bad tier word must fail before sending"
        );
    }
}

/// GLM-5.3-Flash takes `low`, `high` and `max` and nothing else, per Zhipu's
/// own tier table. Declaring that must stop `medium` *before* the wire is
/// built — the failure that used to surface only as low-effort output after
/// the gateway silently remapped the level. A request that turns thinking off
/// is refused on the same wire only when the provider says it cannot be.
#[tokio::test]
async fn a_declared_tier_list_gates_effort_before_the_request_is_sent() {
    let declared = Some(vec!["low".to_owned(), "high".to_owned(), "max".to_owned()]);
    for (effort, expected) in [
        (ReasoningEffort::Low, "low"),
        (ReasoningEffort::High, "high"),
        (ReasoningEffort::Max, "max"),
    ] {
        let mut req = request(vec![user()]);
        req.reasoning = Some(Reasoning {
            effort: Some(effort),
            summary: None,
            context: None,
        });
        let (wire, _, _) =
            capture_with_levels(&req, RigProtocol::Anthropic, declared.clone()).await;
        assert_eq!(wire["body"]["output_config"]["effort"], expected);
        // No `thinking` sibling: rig sends one for an Anthropic-dialect model
        // it does not list, which a GLM or MiMo endpoint does not take. The
        // bound spec must keep the gateway's own shape whether or not tiers
        // are declared.
        assert!(
            wire["body"].get("thinking").is_none(),
            "a gateway model sends the effort alone: {}",
            wire["body"]
        );
    }
    // The tiers the model lacks are refused, and never reach the gateway.
    for effort in [ReasoningEffort::Medium, ReasoningEffort::XHigh] {
        let mut req = request(vec![user()]);
        req.reasoning = Some(Reasoning {
            effort: Some(effort.clone()),
            summary: None,
            context: None,
        });
        let (refusal, saw_request) =
            capture_refusal(&req, RigProtocol::Anthropic, declared.clone()).await;
        assert!(
            refusal.contains(&format!("no `{}` effort level", effort_wire_word(&effort))),
            "{effort:?} must be refused naming the missing level: {refusal}"
        );
        assert!(
            !saw_request,
            "{effort:?} must be refused before anything is sent: {refusal}"
        );
    }
    // Turning reasoning off is refused before anything is sent only when the
    // provider says so. A bare tier list no longer implies "always thinks"
    // (2026-12-14, every wire): the declaration-less case is omitted with a
    // notice instead — see `off_decision_all_wires_tests.rs`.
    let mut req = request(vec![user()]);
    req.reasoning = Some(Reasoning {
        effort: Some(ReasoningEffort::None),
        summary: None,
        context: None,
    });
    let (body, events, error) =
        support::run_with_provider(RigProtocol::Anthropic, &req, |provider| {
            provider.reasoning_effort_levels = declared.clone();
            provider.reasoning_can_disable = Some(false);
        })
        .await;
    let refusal = error.expect("refused locally").to_string();
    assert!(
        refusal.contains("reasoning_can_disable") && refusal.contains("NUWAX_DISABLE_THINKING"),
        "turning thinking off must be refused naming the knob and the switch: {refusal}"
    );
    assert!(
        body.is_null(),
        "the refusal must happen before anything is sent: {body}"
    );
    assert!(events.is_empty(), "{events:?}");
}

/// Binding a spec for its effort tiers must not cost the request anything
/// else. Images are the case that would fail silently: rig reads a bound
/// spec's modalities to decide whether to drop image blocks, so a spec that
/// claimed text-only would strip every attachment with no error.
#[tokio::test]
async fn declaring_effort_tiers_does_not_drop_images() {
    let mut req = request(vec![json!({
        "type": "message",
        "role": "user",
        "content": [
            {"type": "input_text", "text": "what is in this image?"},
            {"type": "input_image", "image_url": IMAGE},
        ],
    })]);
    req.reasoning = Some(Reasoning {
        effort: Some(ReasoningEffort::High),
        summary: None,
        context: None,
    });
    let (wire, _, _) = capture_with_levels(
        &req,
        RigProtocol::Anthropic,
        Some(vec!["low".to_owned(), "high".to_owned(), "max".to_owned()]),
    )
    .await;
    let blocks = wire["body"]["messages"][0]["content"]
        .as_array()
        .expect("content blocks");
    assert!(
        blocks
            .iter()
            .any(|block| block["type"] == "image" && block["source"]["data"] == "aGVsbG8="),
        "the image block must survive the bound spec: {blocks:?}"
    );
}

fn effort_wire_word(effort: &ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Minimal | ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::XHigh => "xhigh",
        ReasoningEffort::Max | ReasoningEffort::Ultra => "max",
        ReasoningEffort::None | ReasoningEffort::Persistent | ReasoningEffort::Custom(_) => "off",
    }
}

#[tokio::test]
async fn function_and_custom_image_results_reach_both_protocols_as_images() {
    for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
        for custom in [false, true] {
            let (call, result) = if custom {
                (
                    json!({"type":"custom_tool_call","name":"exec","call_id":"c1","input":"image"}),
                    json!({"type":"custom_tool_call_output","call_id":"c1","output":[{"type":"input_image","image_url":IMAGE,"detail":"high"}]}),
                )
            } else {
                (
                    json!({"type":"function_call","name":"view_image","call_id":"c1","arguments":"{}"}),
                    json!({"type":"function_call_output","call_id":"c1","output":[{"type":"input_image","image_url":IMAGE,"detail":"high"}]}),
                )
            };
            let mut request = request(vec![user(), call, result]);
            // rig 0.44 folds tool history into text unless the request
            // declares tools; declare the tool the history exercised
            // (production requests always carry their function tools) so
            // the tool_use/tool_result image shapes stay on the wire.
            let tool = if custom {
                json!({"type":"custom","name":"exec","description":"exec"})
            } else {
                json!({"type":"function","name":"view_image","description":"view","parameters":{"type":"object","properties":{}}})
            };
            set_tools(&mut request, json!([tool]));
            let (wire, _, _) = capture(&request, protocol).await;
            let encoded = wire["body"]["messages"].to_string();
            assert!(
                !encoded.contains("\\\"image_url\\\""),
                "image JSON was inlined into text"
            );
            match protocol {
                RigProtocol::Responses => {
                    // No conversion: the image result item round-trips
                    // verbatim in `input`.
                    assert_eq!(
                        wire["body"]["input"][2]["output"][0],
                        json!({"type":"input_image","image_url":IMAGE,"detail":"high"})
                    );
                }
                RigProtocol::Chat => {
                    let messages = wire["body"]["messages"].as_array().unwrap();
                    let result_index = messages
                        .iter()
                        .position(|message| message["role"] == "tool")
                        .unwrap();
                    assert_eq!(messages[result_index]["tool_call_id"], "c1");
                    assert_eq!(
                        messages[result_index + 1]["content"][1]["image_url"],
                        json!({"url":IMAGE,"detail":"high"})
                    );
                }
                RigProtocol::Anthropic => {
                    let results: Vec<_> = wire["body"]["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|message| message["content"].as_array())
                        .flatten()
                        .filter(|part| part["type"] == "tool_result" && part["tool_use_id"] == "c1")
                        .collect();
                    assert_eq!(results.len(), 1);
                    assert_eq!(
                        results[0]["content"],
                        json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aGVsbG8="}}])
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn namespaced_additional_custom_tools_keep_wrapper_and_history_name() {
    let request = request(vec![
        user(),
        json!({"type":"additional_tools","role":"developer","tools":[{"type":"namespace","name":"functions","tools":[{"type":"custom","name":"apply_patch","format":{"type":"text"}}]}]}),
        json!({"type":"custom_tool_call","namespace":"functions","name":"apply_patch","call_id":"c1","input":"patch"}),
        json!({"type":"custom_tool_call_output","call_id":"c1","output":"applied"}),
    ]);
    let (wire, _, _) = capture(&request, RigProtocol::Chat).await;
    let tool = &wire["body"]["tools"][0]["function"];
    assert_eq!(tool["parameters"]["properties"]["input"]["type"], "string");
    let history = &wire["body"]["messages"][1]["tool_calls"][0]["function"];
    assert_eq!(history["name"], tool["name"]);
    assert_eq!(
        codex_rust_rig_bridge::extract_custom_tool_names(&request),
        [tool["name"].as_str().unwrap().to_string()]
            .into_iter()
            .collect()
    );
}

#[tokio::test]
async fn custom_grammar_and_namespace_contract_reach_both_provider_wires() {
    let definition = r#"\{"ok":true\}"#;
    for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
        let mut request = request(vec![user()]);
        set_tools(
            &mut request,
            json!([{"type":"namespace","name":"documents","description":"Emit JSON documents.","tools":[
                {"type":"custom","name":"emit","description":"Generate JSON text.",
                 "format":{"type":"grammar","syntax":"regex","definition":definition}}
            ]}]),
        );
        let (wire, _, _) = capture(&request, protocol).await;
        let (tool, schema_key) = match protocol {
            RigProtocol::Chat => (&wire["body"]["tools"][0]["function"], "parameters"),
            RigProtocol::Anthropic => (&wire["body"]["tools"][0], "input_schema"),
            RigProtocol::Responses => unreachable!("same-protocol passthrough is separate"),
        };
        assert_eq!(tool["name"], "documents__emit");
        assert_eq!(tool[schema_key]["properties"]["input"]["type"], "string");
        let description = tool["description"].as_str().expect("wire tool description");
        assert!(description.starts_with("Generate JSON text."));
        assert!(description.contains("Part of the `documents` tool group: Emit JSON documents."));
        assert!(description.contains("outer tool arguments are JSON"));
        assert!(description.ends_with(definition));
        assert!(!description.contains("NOT JSON"));
    }
}
