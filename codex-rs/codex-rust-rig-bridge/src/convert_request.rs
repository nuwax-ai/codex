//! Protocol-specific request controls. History and tool conversion live in sibling modules.
use crate::client::RigProtocol;
use crate::request_messages::convert_response_items;
use codex_api::ApiError;
use codex_api::ResponsesApiRequest;
use rig_core::completion::CompletionRequest;
use rig_core::completion::message::ToolChoice;
use serde_json::Value;
use serde_json::json;

/// Shared by the entry guard and the exhaustive protocol match below: the
/// Responses wire is served by the same-protocol passthrough, never here.
const RESPONSES_NOT_CONVERTIBLE_MSG: &str = "the Chat/Anthropic conversion pipeline \
                                             cannot serve the Responses wire; use the \
                                             same-protocol passthrough in `responses.rs`";

/// The pre-2026-12-04 entry point, kept for tests: a route with no declared
/// Chat mechanism converts exactly as it did before `thinking_off` existed.
#[cfg(test)]
pub(crate) fn responses_request_to_completion_request(
    request: &ResponsesApiRequest,
    protocol: RigProtocol,
    source: &str,
) -> Result<(CompletionRequest, crate::request_tools::ToolMeta), ApiError> {
    responses_request_to_completion_request_with_off_decision(request, protocol, source, None)
}

/// `off_decision` is the wires' resolved response to an explicit "reasoning
/// off" intent ([`crate::reasoning_effort::resolve_off_decision`]); `None`
/// when the request is not that intent. An off intent without a decision is
/// refused: the encoder never decides for itself, so no path sends an effort
/// word for "off" that nobody declared.
pub(crate) fn responses_request_to_completion_request_with_off_decision(
    request: &ResponsesApiRequest,
    protocol: RigProtocol,
    source: &str,
    off_decision: Option<crate::reasoning_effort::OffDecision>,
) -> Result<(CompletionRequest, crate::request_tools::ToolMeta), ApiError> {
    if protocol == RigProtocol::Responses {
        return Err(ApiError::InvalidRequest {
            message: RESPONSES_NOT_CONVERTIBLE_MSG.into(),
        });
    }
    if !request.stream {
        return Err(ApiError::InvalidRequest {
            message: "The Rig bridge requires a streaming request".into(),
        });
    }
    // Log names only: metadata, cache keys and payloads can be sensitive.
    let mut omitted = Vec::new();
    if request
        .reasoning
        .as_ref()
        .is_some_and(|value| value.summary.is_some())
    {
        omitted.push("reasoning.summary");
    }
    if request
        .reasoning
        .as_ref()
        .is_some_and(|value| value.context.is_some())
    {
        omitted.push("reasoning.context");
    }
    if !request.include.is_empty() {
        omitted.push("include");
    }
    if request.stream_options.is_some() {
        omitted.push("stream_options (Rig supplies its own)");
    }
    if request.client_metadata.is_some() {
        omitted.push("client_metadata");
    }
    if request.access_programs.is_some() {
        omitted.push("access_programs");
    }
    if protocol == RigProtocol::Anthropic {
        if request.store {
            omitted.push("store");
        }
        if request.prompt_cache_key.is_some() {
            omitted.push("prompt_cache_key");
        }
        if let Some(text) = &request.text {
            if text.verbosity.is_some() {
                omitted.push("text.verbosity");
            }
            if text.format.is_some() {
                omitted.push("text.format.name/strict (Anthropic format has neither)");
            }
        }
    }
    if !omitted.is_empty() {
        tracing::debug!(
            ?protocol,
            ?omitted,
            "Responses controls without a Rig wire equivalent"
        );
    }
    let mut websearch_replay = Vec::new();
    let mut chat_history =
        convert_response_items(&request.input, protocol, source, &mut websearch_replay)?;
    if chat_history.is_empty() {
        return Err(ApiError::InvalidRequest {
            message: "No convertible messages in request".into(),
        });
    }
    let selection = crate::request_tools::request_tools(request)?;
    let advertised: Vec<&str> = selection
        .definitions
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    validate_tool_choice(&request.tool_choice, &advertised)?;
    let effort = request
        .reasoning
        .as_ref()
        .and_then(|reasoning| reasoning.effort.as_ref());
    if matches!(
        effort,
        Some(codex_protocol::openai_models::ReasoningEffort::None)
    ) && off_decision.is_none()
    {
        return Err(ApiError::InvalidRequest {
            message: "an explicit off request reached the encoder without an off decision".into(),
        });
    }
    let mut params = serde_json::Map::new();
    // Hosted server tools ride as raw `additional_params["tools"]`: rig 0.44's
    // encoder serializes them verbatim into the Anthropic tools array, and
    // their presence marks the request as declaring tools so `adapt` keeps
    // tool-call history as calls instead of folding it into text.
    if protocol == RigProtocol::Anthropic {
        let server_tools =
            crate::hosted_tools::translate_anthropic_server_tools(&selection.meta.hosted_tools)?;
        if !server_tools.is_empty() {
            params.insert("tools".into(), json!(server_tools));
        }
    }
    let format = request.text.as_ref().and_then(|text| text.format.as_ref());
    let output_schema = match protocol {
        RigProtocol::Chat => {
            if let Some(format) = format {
                // The typed Rig schema both gates first-tool-turn output and forces
                // strict=true/name rewriting. Preserve the caller's full wire contract.
                params.insert("response_format".into(), json!({
                    "type": "json_schema",
                    "json_schema": { "name": format.name, "strict": format.strict, "schema": format.schema }
                }));
            }
            if let Some(verbosity) = request
                .text
                .as_ref()
                .and_then(|text| text.verbosity.as_ref())
            {
                params.insert("verbosity".into(), json!(verbosity));
            }
            // Chat keeps its effort as a raw body key. Routing it through rig's
            // typed channel is not a drop-in: binding a spec makes
            // `reasons(facts, model)` answer `Some(true)`, and rig's
            // `Rewrite::OutputCapRename` then renames `max_tokens` to
            // `max_completion_tokens` — an OpenAI-only spelling a compatible
            // gateway ignores, so the configured output cap would silently stop
            // applying. rig scopes that rename to the model precisely because
            // this wire reaches compatible servers; an unbound wire is what
            // keeps it scoped. See FORK.md §10.
            // The off intent is encoded from the resolved decision, never from
            // the raw effort: a mechanism goes out as its own field and never
            // beside `reasoning_effort` (a vLLM that validates the field twice
            // 400s on the pair), a declared `none` keeps the old word, and an
            // omission sends nothing so the deployment default decides.
            // Positive tiers are unchanged.
            use crate::reasoning_effort::OffDecision;
            match (effort, off_decision) {
                (
                    Some(codex_protocol::openai_models::ReasoningEffort::None),
                    Some(OffDecision::Mechanism(codex_client::ThinkingOff::ChatTemplateKwargs)),
                ) => {
                    params.insert(
                        "chat_template_kwargs".into(),
                        json!({"enable_thinking": false}),
                    );
                }
                // The operator declared the OpenAI spelling for this exact
                // model on this deployment; it is sent as that word alone.
                (
                    Some(codex_protocol::openai_models::ReasoningEffort::None),
                    Some(OffDecision::Mechanism(codex_client::ThinkingOff::EffortNone)),
                ) => {
                    params.insert("reasoning_effort".into(), json!("none"));
                }
                // Chat has no standard off spelling (`ProtocolDefault` is
                // never decided for it), and `Refuse` is refused upstream.
                (
                    Some(codex_protocol::openai_models::ReasoningEffort::None),
                    Some(
                        OffDecision::Omit { .. }
                        | OffDecision::ProtocolDefault
                        | OffDecision::Refuse,
                    ),
                ) => {}
                (Some(effort), _) => {
                    params.insert("reasoning_effort".into(), json!(effort.as_str()));
                }
                (None, _) => {}
            }
            if let Some(tier) = &request.service_tier {
                params.insert("service_tier".into(), json!(tier));
            }
            if let Some(key) = &request.prompt_cache_key {
                params.insert("prompt_cache_key".into(), json!(key));
            }
            params.insert(
                "parallel_tool_calls".into(),
                json!(request.parallel_tool_calls),
            );
            params.insert("store".into(), json!(request.store));
            None
        }
        RigProtocol::Anthropic => {
            // OpenAI knobs must not leak onto the Messages wire. Anthropic has
            // its own tool_choice parallelism control, applied below the SDK.
            if let Some(format) = format {
                // Rig's typed schema sanitizer makes optional properties required
                // and removes numeric constraints. Keep the caller's schema:
                // unsupported constraints should fail at the provider, not vanish.
                params.insert(
                    "output_config".into(),
                    json!({
                        "format": { "type": "json_schema", "schema": format.schema }
                    }),
                );
            }
            None
        }
        // Exhaustiveness: rejected by the entry guard above.
        RigProtocol::Responses => {
            return Err(ApiError::InvalidRequest {
                message: RESPONSES_NOT_CONVERTIBLE_MSG.into(),
            });
        }
    };
    // Authoritative request-side caps and shape checks (spec §3): count
    // real pairs — not assistant groups — reject malformed payloads, and
    // drop oversized or oldest pairs whole. Runs on every request build, so
    // resumed or imported history passes the same validation.
    let websearch_replay = crate::hosted_replay::sanitize_for_request(websearch_replay);
    let mut selection = selection;
    selection.meta.websearch_replay = websearch_replay;
    // `CompletionRequest` is `#[non_exhaustive]`; start from the public
    // constructor and layer the converted fields on top so new upstream
    // fields keep their defaults.
    let prompt = chat_history.pop().ok_or_else(|| ApiError::InvalidRequest {
        message: "No convertible messages in request".into(),
    })?;
    let mut completion = CompletionRequest::new(prompt);
    // rig 0.45 stores history and tools as `Arc`-shared entries; the freshly
    // built values are unique, so wrapping and `Arc::make_mut` never clone.
    let mut history: Vec<std::sync::Arc<_>> =
        chat_history.into_iter().map(std::sync::Arc::new).collect();
    history.extend(std::mem::take(&mut completion.chat_history));
    completion.chat_history = history;
    completion.model = Some(request.model.clone());
    completion.tools = selection
        .definitions
        .into_iter()
        .map(std::sync::Arc::new)
        .collect();
    completion.max_tokens =
        (protocol == RigProtocol::Anthropic).then_some(crate::client::DEFAULT_ANTHROPIC_MAX_TOKENS);
    // Reasoning rides rig's typed channel on the Anthropic wire, never a body
    // injection: rig answers it from the model's declared tiers
    // (`reasoning_effort`), so a level the model does not take fails the
    // request build here rather than reaching the gateway, which accepts
    // anything and may apply a different tier than the one asked for. Chat
    // cannot take the same route; see the note where its raw key is set.
    //
    // Fork (2026-12-14): an explicit off request reaches rig as `Off` only as
    // the wire's standard spelling, when the operator declared the capability
    // (`ProtocolDefault`). An omission sends nothing, so no `thinking` appears
    // in the request, and rig's own "this model cannot be turned off" refusal
    // no longer decides anything.
    if protocol == RigProtocol::Anthropic {
        completion.options.reasoning = match off_decision {
            Some(crate::reasoning_effort::OffDecision::ProtocolDefault) => {
                Some(rig_core::completion::Reasoning::Off)
            }
            Some(
                crate::reasoning_effort::OffDecision::Omit { .. }
                | crate::reasoning_effort::OffDecision::Refuse
                | crate::reasoning_effort::OffDecision::Mechanism(_),
            ) => None,
            // Not an off intent: the effort as rig spells it.
            None => crate::reasoning_effort::rig_reasoning(effort),
        };
    }
    completion.tool_choice = map_tool_choice(&request.tool_choice)?;
    completion.additional_params = (!params.is_empty()).then_some(Value::Object(params));
    completion.output_schema = output_schema;
    completion.record_telemetry_content = false;
    // Both wires need the origin to retain reasoning as reasoning and to
    // preserve provider call IDs. The source gate already checked opaque
    // replay against this endpoint, model and authorization domain. Anthropic
    // context-bound models default to adaptive thinking here, so Rig asks the
    // provider to drop unbound blocks instead of comparing a fingerprint.
    let (api, provider) = match protocol {
        RigProtocol::Chat => ("openai.chat", rig_core::providers::openai::PROVIDER_NAME),
        RigProtocol::Anthropic => (
            "anthropic.messages",
            rig_core::providers::anthropic::PROVIDER_NAME,
        ),
        RigProtocol::Responses => {
            return Err(ApiError::InvalidRequest {
                message: RESPONSES_NOT_CONVERTIBLE_MSG.into(),
            });
        }
    };
    let origin = rig_core::completion::message::Origin::new(api, provider, &request.model);
    for message in &mut completion.chat_history {
        if let rig_core::completion::message::Message::Assistant(turn) =
            std::sync::Arc::make_mut(message)
        {
            turn.origin = Some(origin.clone());
        }
    }
    Ok((completion, selection.meta))
}

fn map_tool_choice(choice: &str) -> Result<Option<ToolChoice>, ApiError> {
    Ok(Some(match choice {
        "auto" => ToolChoice::Auto,
        "none" => ToolChoice::None,
        "required" => ToolChoice::Required,
        other => ToolChoice::Specific {
            function_names: vec![
                rig_core::completion::message::ToolName::new(other.to_string()).map_err(|_| {
                    ApiError::InvalidRequest {
                        message: "tool_choice references a tool with an empty name".into(),
                    }
                })?,
            ],
        },
    }))
}

/// Fails fast when the Responses `tool_choice` cannot be honored on the
/// chat-family wire: `required` or a specific tool name needs at least one
/// advertised function tool. Hosted (server-side) tools cannot be forced, so
/// a hosted-only request cannot satisfy those choices — an explicit error
/// beats silently widening to `auto`.
pub(crate) fn validate_tool_choice(
    choice: &str,
    function_tool_names: &[&str],
) -> Result<(), ApiError> {
    match choice {
        "auto" | "none" => Ok(()),
        "required" if function_tool_names.is_empty() => Err(ApiError::InvalidRequest {
            message: "tool_choice \"required\" needs at least one function tool; hosted \
                      server tools cannot be forced — use \"auto\" or \"none\""
                .into(),
        }),
        "required" => Ok(()),
        name if !function_tool_names.contains(&name) => Err(ApiError::InvalidRequest {
            message: format!(
                "tool_choice references tool {name:?} which is not an advertised function tool"
            ),
        }),
        _ => Ok(()),
    }
}

/// The Anthropic wire shape of the Responses `tool_choice`, restored by the
/// transport when post-injected server tools left the serialized body without
/// one (rig's streaming path drops `tool_choice` when its typed tool list is
/// empty, and the transport re-advertises the tools afterwards).
pub(crate) fn anthropic_tool_choice(
    choice: &str,
    function_tool_names: &[&str],
) -> Result<Value, ApiError> {
    validate_tool_choice(choice, function_tool_names)?;
    Ok(match choice {
        "auto" => json!({"type": "auto"}),
        "none" => json!({"type": "none"}),
        "required" => json!({"type": "any"}),
        name => json!({"type": "tool", "name": name}),
    })
}

/// Only the semantically matching OpenAI tiers cross over; `flex` and
/// `priority` are OpenAI pricing concepts with no Messages equivalent.
pub(crate) fn anthropic_service_tier(request: &ResponsesApiRequest) -> Option<String> {
    match request.service_tier.as_deref() {
        Some("auto") => Some("auto".into()),
        Some("default" | "standard") => Some("standard_only".into()),
        Some(_) => {
            tracing::warn!("Requested service tier has no Anthropic equivalent; omitting it");
            None
        }
        None => None,
    }
}

/// Adds the agent-pattern cache point for Anthropic prompt caching: mark
/// where the PREVIOUS turn ended, so the next request repeats the same
/// boundary and the whole conversation prefix stays cacheable. Manual
/// caching's tool/system/last-message markers leave exactly one of
/// Anthropic's four markers for this point. No-op on single-turn requests.
pub(crate) fn add_agent_cache_point(request: &mut CompletionRequest) {
    let turns = request
        .chat_history
        .iter()
        .filter(|message| {
            !matches!(
                message.as_ref(),
                rig_core::completion::message::Message::System { .. }
            )
        })
        .count();
    if turns >= 2 {
        request
            .cache_points
            .push(rig_core::completion::CachePoint::Messages(turns - 1));
    }
}

#[cfg(test)]
#[path = "convert_request_tests.rs"]
mod tests;
