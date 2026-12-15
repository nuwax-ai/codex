//! Same-protocol Responses passthrough over rig.
//!
//! Serializes Codex's `ResponsesApiRequest` verbatim and sends it through
//! rig's OpenAI Responses client (`post_sse` + `HttpClientExt::send_streaming`),
//! then decodes the raw SSE bytes with codex-api's Responses decoder under a
//! STRICT terminal policy scoped to this path. The Chat/Anthropic conversion
//! pipeline (role rewriting, message merging, tool filtering, reasoning
//! envelopes) is never entered.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Duration;

use codex_api::AccessPrograms;
use codex_api::ApiError;
use codex_api::Provider;
use codex_api::Reasoning;
use codex_api::ResponseEvent;
use codex_api::ResponseStream;
use codex_api::ResponsesApiRequest;
use codex_api::ResponsesApiTools;
use codex_api::SharedAuthProvider;
use codex_api::StreamOptions;
use codex_api::StreamResponse;
use codex_api::TextControls;
use codex_api::TransportError;
use codex_protocol::models::{FunctionCallOutputBody, ResponseItem};
use futures::StreamExt;
use http::HeaderMap;
use rig_core::http_client::HttpClientExt;
use serde::Serialize;

/// Cassette handle the stream pump fills with the raw wire SSE bytes when
/// recording (same shape as the Chat/Anthropic event recorder). `None` = no
/// recording overhead.
pub type RigSseRecorder = Option<Arc<std::sync::Mutex<Vec<u8>>>>;

/// One streaming turn on the Responses wire via rig.
pub(crate) async fn stream_responses_via_rig(
    request: &ResponsesApiRequest,
    api_provider: &Provider,
    api_auth: &SharedAuthProvider,
    extra_headers: HeaderMap,
    idle_timeout: Duration,
    turn_state: Option<Arc<OnceLock<String>>>,
) -> Result<ResponseStream, ApiError> {
    stream_responses_via_rig_inner(
        request,
        api_provider,
        api_auth,
        extra_headers,
        idle_timeout,
        None,
        turn_state,
        None,
        crate::wire_budget::RigCallContext::default(),
    )
    .await
}

/// Same as [`stream_responses_via_rig`], additionally teeing the raw wire SSE
/// bytes into the recorder (live-cassette recording).
pub async fn stream_responses_via_rig_with_sse_recording(
    request: &ResponsesApiRequest,
    api_provider: &Provider,
    api_auth: &SharedAuthProvider,
    extra_headers: HeaderMap,
    idle_timeout: Duration,
    recorder: RigSseRecorder,
) -> Result<ResponseStream, ApiError> {
    stream_responses_via_rig_inner(
        request,
        api_provider,
        api_auth,
        extra_headers,
        idle_timeout,
        recorder,
        /*turn_state*/ None,
        None,
        crate::wire_budget::RigCallContext::default(),
    )
    .await
}

/// Records each final HTTP request in addition to raw Responses events.
#[allow(clippy::too_many_arguments)]
pub async fn stream_responses_via_rig_with_capture(
    request: &ResponsesApiRequest,
    api_provider: &Provider,
    api_auth: &SharedAuthProvider,
    extra_headers: HeaderMap,
    idle_timeout: Duration,
    sse_recorder: RigSseRecorder,
    turn_state: Option<Arc<OnceLock<String>>>,
    final_request_recorder: crate::FinalRequestRecorder,
) -> Result<ResponseStream, ApiError> {
    stream_responses_via_rig_with_context(
        request,
        api_provider,
        api_auth,
        extra_headers,
        idle_timeout,
        sse_recorder,
        turn_state,
        final_request_recorder,
        crate::wire_budget::RigCallContext::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_responses_via_rig_with_context(
    request: &ResponsesApiRequest,
    api_provider: &Provider,
    api_auth: &SharedAuthProvider,
    extra_headers: HeaderMap,
    idle_timeout: Duration,
    sse_recorder: RigSseRecorder,
    turn_state: Option<Arc<OnceLock<String>>>,
    final_request_recorder: crate::FinalRequestRecorder,
    context: crate::wire_budget::RigCallContext,
) -> Result<ResponseStream, ApiError> {
    stream_responses_via_rig_inner(
        request,
        api_provider,
        api_auth,
        extra_headers,
        idle_timeout,
        sse_recorder,
        turn_state,
        final_request_recorder,
        context,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn stream_responses_via_rig_inner(
    request: &ResponsesApiRequest,
    api_provider: &Provider,
    api_auth: &SharedAuthProvider,
    extra_headers: HeaderMap,
    idle_timeout: Duration,
    sse_recorder: RigSseRecorder,
    turn_state: Option<Arc<OnceLock<String>>>,
    final_request_recorder: crate::FinalRequestRecorder,
    context: crate::wire_budget::RigCallContext,
) -> Result<ResponseStream, ApiError> {
    // Fork (2026-12-14): an explicit off request follows the same decision
    // here as on the Chat and Anthropic wires. A declared `false` is refused
    // before anything leaves; an omission leaves the whole `reasoning` field
    // out of the body (`serialize_wire_request`) and is reported once the
    // request is accepted. `ProtocolDefault` — the operator declared the
    // capability — is the verbatim passthrough as before.
    let off_decision = crate::reasoning_effort::is_explicit_off(request).then(|| {
        crate::reasoning_effort::resolve_off_decision(
            api_provider,
            &request.model,
            crate::RigProtocol::Responses,
        )
    });
    if matches!(
        off_decision,
        Some(crate::reasoning_effort::OffDecision::Refuse)
    ) {
        return Err(ApiError::InvalidRequest {
            message: crate::reasoning_effort::OffDecision::declared_false_message(&request.model),
        });
    }
    let omit_reasoning = matches!(
        off_decision,
        Some(crate::reasoning_effort::OffDecision::Omit { .. })
    );
    let network_permit = context.acquire_network_permit(api_provider.base_url.as_str())?;
    let (base_url, query) = crate::client::endpoint(&api_provider.base_url, api_provider)?;
    let mut headers = crate::client::with_identity_headers(api_provider.headers.clone());
    headers.extend(extra_headers);
    // Resolve once: refreshable credentials and gateway conflict checks are
    // part of the outbound auth contract, not the synchronous telemetry snapshot.
    headers.extend(
        api_auth
            .resolve_auth_headers()
            .await
            .map_err(|error| ApiError::Transport(error.into()))?,
    );
    let mut budget = crate::wire_budget::WireBudget {
        context_window_tokens: context.context_window_tokens,
        // 这里必须是"实际会发出去的上限":下面的 tightening 会基于它收敛,
        // transport 的最终校验也用同一个值,避免"检查用预留、实发用另一套"。
        output_tokens: wire_output_cap(
            request.max_output_tokens.or(api_provider.max_output_tokens),
            context.context_window_tokens,
        ),
        // The passthrough serializes Codex's request verbatim, so
        // `detail: "original"` reaches the wire walk intact and is
        // already priced there by the same estimator the floor uses.
        vision_floor_tokens: 0,
    };

    // Clone-and-project at the TYPE level, then serialize the copy once.
    // A serde_json::Value round-trip would reorder keys (BTreeMap without
    // `preserve_order`) and re-encode the raw `tools` JSON through Value —
    // a fidelity loss for large integers in tool schemas. Cloning keeps the
    // original byte-for-byte serialization semantics; the Arc<RawValue>
    // tools field clones without copying.
    let mut wire_request = request.clone();
    wire_request.max_output_tokens = budget.output_tokens;
    // Fork (2026-11-17): mirror the Chat/Anthropic clamp — a catalog or
    // platform output cap can exceed the deployment window (deepseek-v4: 384k
    // cap vs a 243k gateway window) and such a request is rejected upstream.
    if let (Some(window), Some(max_output_tokens)) = (
        context.context_window_tokens.filter(|window| *window > 0),
        wire_request.max_output_tokens,
    ) {
        let cap = u64::try_from(window).unwrap_or(u64::MAX) / 2;
        if max_output_tokens > cap {
            wire_request.max_output_tokens = Some(cap.max(1));
        }
    }
    let projected = project_cross_protocol_history(&mut wire_request.input);
    // Fork (nuwax-codex, 2026-11-13): Zhipu's official `/v1/responses` rejects
    // a conversation whose final input item is a `function_call_output` —
    // `400 messages 参数非法。请检查文档。` — regardless of output shape, tools,
    // or streaming. Standard OpenAI Responses semantics allow it, and every
    // image-reading tool (view_image et al.) ends its turn with exactly that
    // shape, so append a minimal user turn after a trailing tool result.
    // Verified against open.bigmodel.cn/api/v1/responses and harmless on MiMo
    // (my-docs/proxy-responses-image-bug-2026-11-13.md).
    // Default ON: the array form breaks several gateway Responses
    // converters (Zhipu verified; the array shape is new enough that other
    // implementations likely share the gap), while the moved shape is valid
    // everywhere including OpenAI-official. Providers can opt out with
    // `responses_trailing_tool_result_user_turn = false`.
    // Fork (nuwax-codex, 2026-11-23): many gateway `/v1/responses`
    // implementations serve only the function half of the Responses tool model
    // and reject `type: "custom"` outright — MiMo token-plan answers `400
    // responses_feature_not_supported: custom tools require MiMo freeform
    // Responses lite mode`, and the turn dies before the model runs. Codex
    // declares `apply_patch` as a custom (freeform) tool, so every request
    // carried one and no such gateway could serve this wire at all.
    //
    // Default: rewrite those declarations into the function wrapper the
    // Chat/Anthropic wires already send (one `input` string, grammar in the
    // description). `NUWAX_FREEFORM_TOOLS=1` (alias `CODEX_FREEFORM_TOOLS`)
    // keeps the verbatim custom declaration for gateways that implement it.
    prepare_responses_input(
        &mut wire_request,
        /*freeform_tools*/ freeform_tools_enabled()?,
        api_provider.trailing_tool_result_user_turn.unwrap_or(true),
    )?;

    let model = request.model.clone();
    tracing::info!(
        model = %model,
        protocol = "responses",
        bridge = "rig",
        endpoint = "POST /responses",
        input_items = request.input.len(),
        projected_history_payloads = projected,
        "Dispatching responses stream via rig"
    );
    // Fork (2026-11-19): tighten the declared output cap to the room left after
    // this body, using the same estimator the wire budget charges. Without it a
    // request can pass the local check (which reserved `min(cap, room)`) while
    // the wire still declares `min(requested, window/2)` — a gateway validating
    // input+output then rejects it (window 1100 / input 875 / sent 550).
    let mut body = serialize_wire_request(&wire_request, omit_reasoning).map_err(|error| {
        ApiError::InvalidRequest {
            message: format!("failed to serialize responses request: {error}"),
        }
    })?;
    if budget
        .context_window_tokens
        .is_some_and(|window| window > 0)
    {
        let image_costs = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .map(|value| crate::wire_images::measure(crate::RigProtocol::Responses, &value));
        if let Some(tightened) = budget.tightened_output_tokens(body.len(), image_costs) {
            wire_request.max_output_tokens = Some(tightened);
            body = serialize_wire_request(&wire_request, omit_reasoning).map_err(|error| {
                ApiError::InvalidRequest {
                    message: format!("failed to serialize responses request: {error}"),
                }
            })?;
            budget.output_tokens = Some(tightened);
            tracing::debug!(
                tightened_output_tokens = tightened,
                "responses output cap tightened to the remaining context room"
            );
        }
    }

    // rig 0.44 has no provider post_sse builder: the passthrough assembles
    // the request itself. The transport decorator owns auth synthesis
    // (wire_auth), query joining, and per-attempt headers on send — the
    // URI carries no query, `prepare` appends the provider's pairs.
    let request_id = Arc::new(std::sync::Mutex::new(None));
    let http = crate::transport::RigHttpClient {
        retry: Some(api_provider.retry.clone()),
        inner: crate::client::http_client(crate::RigProtocol::Responses)?,
        network_permit,
        request_headers: crate::client::request_headers(&headers, crate::RigProtocol::Responses),
        wire_auth: None,
        anthropic_pause_raw_content: None,
        query: query.clone(),
        request_id: request_id.clone(),
        authorization_override: headers
            .get(http::header::AUTHORIZATION)
            .filter(|_| crate::client::bearer_token(&headers).is_none())
            .cloned(),
        protocol: crate::RigProtocol::Responses,
        // Chat/Anthropic-only knobs; all empty on the Responses wire.
        disable_anthropic_parallel: false,
        anthropic_service_tier: None,
        anthropic_tool_choice: None,
        chat_drop_orphan_tool_choice: false,
        anthropic_websearch_replay: Vec::new(),
        tool_strict: Default::default(),
        tool_result_errors: Default::default(),
        anthropic_server_tools: Vec::new(),
        anthropic_usage: Arc::new(std::sync::Mutex::new(Default::default())),
        chat_usage: Arc::new(std::sync::Mutex::new(Default::default())),
        final_request_recorder,
        wire_budget: budget.clone(),
        responses_sse_recorder: sse_recorder,
        anthropic_sse_tee: None,
    };

    let client = crate::client::build_responses_client(&base_url, &headers, http)?;

    let uri = format!("{}/responses", base_url.trim_end_matches('/'));
    let mut stream_request = http::Request::builder()
        .method(http::Method::POST)
        .uri(uri)
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::ACCEPT, "text/event-stream")
        .body(bytes::Bytes::from(body))
        .map_err(|error| {
            ApiError::Transport(TransportError::Network(format!(
                "rig responses request build failed: {error}"
            )))
        })?;
    // Preserve the resolved auth scheme exactly: wire_auth keeps what the
    // provider configured; an explicit caller header wins over synthesis.
    match headers.get(http::header::AUTHORIZATION) {
        Some(value) => {
            stream_request
                .headers_mut()
                .insert(http::header::AUTHORIZATION, value.clone());
        }
        None => {
            stream_request
                .headers_mut()
                .remove(http::header::AUTHORIZATION);
        }
    }
    // The decorator owns provider-configured HTTP retries. This existing
    // handshake deadline also bounds Retry-After waits; Core independently
    // owns subsequent sampling retries after a failed stream.
    let response = tokio::time::timeout(
        idle_timeout,
        HttpClientExt::send_streaming(&client, stream_request),
    )
    .await
    .map_err(|_| ApiError::Transport(TransportError::Timeout))?
    .map_err(map_http_error)?;

    let (parts, body_stream) = response.into_parts();
    let bytes = adapt_body_stream(body_stream);
    let stream_response = StreamResponse {
        status: parts.status,
        headers: parts.headers,
        bytes,
    };

    // Use the complete Codex decoder: headers and metadata events carry
    // model selection, rate limits, and moderation state outside item events.
    // An omitted off request is the stream's first event (fork 2026-12-14):
    // the request has been accepted by now, and nothing in the body says it.
    let mut stream = codex_api::spawn_strict_response_stream_with_lead(
        stream_response,
        idle_timeout,
        turn_state,
        off_decision.and_then(crate::reasoning_effort::OffDecision::omission_notice),
    );
    stream.upstream_request_id = request_id.lock().ok().and_then(|slot| slot.clone());
    Ok(stream)
}

/// A Responses request as the passthrough serializes it: the same fields in
/// `ResponsesApiRequest`'s declaration order, borrowed. It exists for one
/// case — an omitted off request must leave the whole `reasoning` field out,
/// and the owned struct has no `skip_serializing_if` on it, so `None` there
/// would send `"reasoning": null`. Borrowing keeps the owned struct's
/// byte-for-byte serialization (the raw tools JSON included); a
/// `serde_json::Value` round-trip would reorder keys and re-encode numbers.
#[derive(Serialize)]
struct WireRequest<'a> {
    model: &'a str,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<&'a str>,
    input: &'a [ResponseItem],
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<&'a ResponsesApiTools>,
    tool_choice: &'a str,
    parallel_tool_calls: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<&'a Reasoning>,
    store: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<&'a StreamOptions>,
    include: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a TextControls>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_metadata: Option<&'a HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    access_programs: Option<&'a AccessPrograms>,
}

impl<'a> From<&'a ResponsesApiRequest> for WireRequest<'a> {
    fn from(request: &'a ResponsesApiRequest) -> Self {
        // Exhaustive on purpose: a field added upstream fails to compile here
        // instead of being dropped from the projected body.
        let ResponsesApiRequest {
            model,
            stream,
            service_tier,
            input,
            tools,
            tool_choice,
            parallel_tool_calls,
            max_output_tokens,
            reasoning,
            store,
            stream_options,
            include,
            prompt_cache_key,
            text,
            client_metadata,
            access_programs,
        } = request;
        Self {
            model,
            stream: *stream,
            service_tier: service_tier.as_deref(),
            input,
            tools: tools.as_ref(),
            tool_choice,
            parallel_tool_calls: *parallel_tool_calls,
            max_output_tokens: *max_output_tokens,
            reasoning: reasoning.as_ref(),
            store: *store,
            stream_options: stream_options.as_ref(),
            include,
            prompt_cache_key: prompt_cache_key.as_deref(),
            text: text.as_ref(),
            client_metadata: client_metadata.as_ref(),
            access_programs: access_programs.as_ref(),
        }
    }
}

/// Serialize a Responses request for the wire in the owned struct's exact
/// shape. `omit_reasoning` leaves the whole `reasoning` field out; every
/// other case takes the owned struct's own serialization untouched.
fn serialize_wire_request(
    request: &ResponsesApiRequest,
    omit_reasoning: bool,
) -> Result<Vec<u8>, serde_json::Error> {
    if !omit_reasoning {
        return serde_json::to_vec(request);
    }
    let mut wire_request = WireRequest::from(request);
    wire_request.reasoning = None;
    serde_json::to_vec(&wire_request)
}

/// Request-time cross-protocol projection: history recorded on the
// Fork (nuwax-codex, 2026-11-13): Zhipu's official `/v1/responses` rejects
// a conversation whose final input item is a `function_call_output` —
// `400 messages 参数非法。请检查文档。` — regardless of output shape, tools,
// or streaming. Standard OpenAI Responses semantics allow it, and every
// image-reading tool (view_image et al.) ends its turn with exactly that
// shape, so append a minimal user turn after a trailing tool result.
// Verified against open.bigmodel.cn/api/v1/responses and harmless on MiMo
// (my-docs/proxy-responses-image-bug-2026-11-13.md).
// Fork (nuwax-codex, 2026-11-13): the Nuwax model proxy rejects every
// `function_call_output` whose `output` is a content-parts array — even a
// text-only one (`messages 参数非法`; verified matrix A-E in
// my-docs/proxy-responses-image-bug-2026-11-13.md). Standard shape puts
// view_image's screenshot there, so every image-reading turn would fail and
// poison the rest of the session (every later turn replays the array).
///
// Rewrite: images (and the result's text) move into a user message inserted
// right after the tool result; the tool result keeps a plain-string output.
// This is the exact shape the proxy accepts (matrix E) and OpenAI-official
// treats as equivalent — the model sees the image right after the call.
// Plain-string outputs are untouched.
// Fork (nuwax-codex, 2026-11-14): Zhipu's `/v1/responses` rejects
// `input_image` with `detail: "original"` outright (`400 API 调用参数有误`,
// any image size — verified matrix in my-docs/proxy-responses-image-bug-
// 2026-11-13.md). The Chat bridge already rewrites original → high for the
// same reason; the Responses passthrough must match, or every image-carrying
// turn on a detail-original provider 400s. The safe neutral target is
// `auto`: legal on OpenAI official, accepted by Zhipu, and it lets each
// model pick a detail it actually supports (some reject `high`).
pub(crate) fn downgrade_original_detail_to_auto(input: &mut [ResponseItem]) {
    for item in input {
        if let ResponseItem::Message { content, .. } = item {
            for part in content {
                if let codex_protocol::models::ContentItem::InputImage { detail, .. } = part
                    && matches!(detail, Some(codex_protocol::models::ImageDetail::Original))
                {
                    // `auto` lets the model pick a detail it supports —
                    // safer than `high`, which some models reject.
                    *detail = Some(codex_protocol::models::ImageDetail::Auto);
                }
            }
        }
        if let ResponseItem::FunctionCallOutput {
            output:
                codex_protocol::models::FunctionCallOutputPayload {
                    body: FunctionCallOutputBody::ContentItems(parts),
                    ..
                },
            ..
        } = item
        {
            for part in parts {
                if let codex_protocol::models::FunctionCallOutputContentItem::InputImage {
                    detail,
                    ..
                } = part
                    && matches!(detail, Some(codex_protocol::models::ImageDetail::Original))
                {
                    // `auto` lets the model pick a detail it supports —
                    // safer than `high`, which some models reject.
                    *detail = Some(codex_protocol::models::ImageDetail::Auto);
                }
            }
        }
    }
}

pub(crate) fn move_tool_result_arrays_to_user_turns(input: &mut Vec<ResponseItem>) {
    let mut rebuilt = Vec::with_capacity(input.len() + 4);
    for item in input.drain(..) {
        let ResponseItem::FunctionCallOutput {
            id,
            call_id,
            name,
            namespace,
            output,
            internal_chat_message_metadata_passthrough,
        } = item
        else {
            rebuilt.push(item);
            continue;
        };
        let FunctionCallOutputBody::ContentItems(parts) = output.body else {
            rebuilt.push(ResponseItem::FunctionCallOutput {
                id,
                call_id,
                name,
                namespace,
                output,
                internal_chat_message_metadata_passthrough,
            });
            continue;
        };
        let mut images = Vec::new();
        let mut audios = Vec::new();
        let mut texts = Vec::new();
        for part in parts {
            match part {
                codex_protocol::models::FunctionCallOutputContentItem::InputImage {
                    image,
                    detail,
                } => images.push((image, detail)),
                codex_protocol::models::FunctionCallOutputContentItem::InputText { text } => {
                    texts.push(text)
                }
                codex_protocol::models::FunctionCallOutputContentItem::EncryptedContent {
                    ..
                } => {
                    // Provider-encrypted bytes are opaque to this wire; a
                    // placeholder keeps the tool result visible without
                    // replaying blobs it cannot decode.
                    texts.push("(encrypted content omitted)".into())
                }
                codex_protocol::models::FunctionCallOutputContentItem::InputAudio { audio_url } => {
                    audios.push(codex_protocol::models::ContentItem::InputAudio {
                        audio: codex_protocol::models::AudioReference::Inline { audio_url },
                    })
                }
            }
        }
        let text = if texts.is_empty() {
            "(The tool returned the image(s) attached to the next message.)".to_string()
        } else {
            texts.join("\n")
        };
        rebuilt.push(ResponseItem::FunctionCallOutput {
            id,
            call_id: call_id.clone(),
            name: name.clone(),
            namespace,
            output: codex_protocol::models::FunctionCallOutputPayload {
                body: FunctionCallOutputBody::Text(text),
                success: output.success,
            },
            internal_chat_message_metadata_passthrough,
        });
        if !images.is_empty() || !audios.is_empty() {
            let mut content: Vec<codex_protocol::models::ContentItem> = images
                .into_iter()
                .map(
                    |(image, detail)| codex_protocol::models::ContentItem::InputImage {
                        image,
                        detail,
                    },
                )
                .chain(audios)
                .collect();
            content.push(codex_protocol::models::ContentItem::InputText {
                text: match &name {
                    Some(name) => format!("(image(s)/audio above are the result of tool {name}.)"),
                    None => "(image(s)/audio above are a tool result.)".into(),
                },
            });
            rebuilt.push(ResponseItem::Message {
                id: None,
                role: "user".into(),
                content,
                phase: None,
                internal_chat_message_metadata_passthrough: None,
                encrypted_content: None,
                status: None,
            });
        }
    }
    *input = rebuilt;
}

pub(crate) fn append_trailing_tool_result_user_turn(
    input: &mut Vec<codex_protocol::models::ResponseItem>,
) {
    if matches!(
        input.last(),
        Some(codex_protocol::models::ResponseItem::FunctionCallOutput { .. })
    ) {
        input.push(codex_protocol::models::ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![codex_protocol::models::ContentItem::InputText {
                text: "(The tool results above are complete. Continue based on them.)".into(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        });
    }
}

/// Chat/Anthropic wires carries this bridge's replay envelopes in
/// `Reasoning.encrypted_content`. Those payloads are bridge-internal and
/// vendor-specific signatures that must not be replayed on the Responses
/// wire, so the request COPY clears the field (serializing as `null`, the
/// same on-wire shape as any reasoning item without ciphertext) while
/// keeping the item, its summary, and its identity. Everything else —
/// including non-envelope ciphertext whose origin is not known here —
/// passes through verbatim; cross-provider ciphertext may be rejected. The persisted rollout is never
/// rewritten. Anthropic search wire blocks are also cleared from the copy;
/// returns the number of projected items.
pub(crate) fn project_cross_protocol_history(
    input: &mut [codex_protocol::models::ResponseItem],
) -> usize {
    let mut projected = 0;
    for item in input {
        // This fork's persisted Anthropic payload is not a Responses field.
        // Keep the search item itself and clear only the request copy.
        if let codex_protocol::models::ResponseItem::WebSearchCall { wire_blocks, .. } = item {
            if wire_blocks.take().is_some() {
                projected += 1;
            }
            continue;
        }
        if let codex_protocol::models::ResponseItem::Reasoning {
            encrypted_content, ..
        } = item
            && encrypted_content
                .as_deref()
                .is_some_and(crate::reasoning::is_replay_envelope)
        {
            *encrypted_content = None;
            projected += 1;
        }
    }
    projected
}

/// Maps rig transport errors onto codex's taxonomy. Non-2xx provider
/// responses arrive as `InvalidStatusCodeWithDetails` carrying status,
/// headers, and body; preserving them keeps codex-core's 401-recovery loop
/// and Retry-After handling working.
pub(crate) fn map_http_error(error: rig_core::http_client::Error) -> ApiError {
    if crate::request_retry::is_redirect_error(&error) {
        return ApiError::InvalidRequest {
            message: "rig redirect refused".into(),
        };
    }
    if let Some(error) =
        crate::wire_budget::api_error(&error).or_else(|| crate::request_capture::api_error(&error))
    {
        return error;
    }
    if let rig_core::http_client::Error::InvalidStatusCodeWithDetails {
        status,
        body,
        headers,
    } = error
    {
        let retry_after = codex_http_client::RetryAfter::from_headers(&headers);
        return ApiError::Transport(TransportError::Http {
            status,
            url: None,
            headers: Some(headers),
            body: Some(body),
            retry_after,
        });
    }
    ApiError::Transport(TransportError::Network(format!(
        "rig responses request failed: {error}"
    )))
}

/// Converts rig's byte stream into codex's. Stream errors already passed
/// through the transport's URL sanitization; wrap them as network errors.
fn adapt_body_stream(body: rig_core::http_client::BoxedStream) -> codex_api::ByteStream {
    Box::pin(body.map(|chunk| {
        chunk.map_err(|error| TransportError::Network(format!("rig responses stream: {error}")))
    }))
}

#[cfg(test)]
#[path = "responses_tests.rs"]
mod tests;

/// Offline replay of a recorded raw Responses SSE body through the same
/// strict terminal policy the live path uses (cassette parity with the
/// Chat/Anthropic `replay_fixture_events`). The SSE text must be the wire
/// bytes exactly as captured.
pub async fn replay_responses_sse(sse: &str) -> Result<Vec<ResponseEvent>, ApiError> {
    let bytes = bytes::Bytes::copy_from_slice(sse.as_bytes());
    let stream: codex_api::ByteStream =
        Box::pin(futures::stream::iter(vec![Ok::<_, TransportError>(bytes)]));
    let mut stream = codex_api::spawn_strict_response_stream(
        StreamResponse {
            status: http::StatusCode::OK,
            headers: HeaderMap::new(),
            bytes: stream,
        },
        Duration::from_secs(30),
        /*turn_state*/ None,
    );
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        match event {
            Ok(event) => events.push(event),
            Err(error) => return Err(error),
        }
    }
    Ok(events)
}

/// 实发输出上限：请求值(或 provider 默认)与"窗口一半"取小。
/// 384k 的目录上限对 243k 窗口的网关必然被拒，这一层先把它压下来；
/// 更紧的"剩余空间"收敛由 `WireBudget::tightened_output_tokens` 负责。
pub(crate) fn wire_output_cap(
    requested: Option<u64>,
    context_window_tokens: Option<i64>,
) -> Option<u64> {
    let capped = match context_window_tokens.filter(|window| *window > 0) {
        Some(window) => {
            let half = u64::try_from(window).unwrap_or(u64::MAX) / 2;
            Some(requested.map_or(half.max(1), |cap| cap.min(half).max(1)))
        }
        None => requested,
    };
    capped.map(floor_output_tokens)
}

/// Smallest output cap we are willing to put on the wire.
///
/// Gateways enforce provider-specific lower bounds and reject the whole request
/// otherwise: DeepSeek answers `Invalid 'max_output_tokens': must be greater than
/// or equal to 16, got 1.` A probe or a misconfigured model would therefore look
/// like a broken model. 32 leaves room for a real token while still being cheap.
pub(crate) const MIN_WIRE_OUTPUT_TOKENS: u64 = 32;

fn floor_output_tokens(cap: u64) -> u64 {
    if cap < MIN_WIRE_OUTPUT_TOKENS {
        // Observable rather than silent: the caller asked for something upstream
        // will refuse, and the value we send is the one that actually applies.
        tracing::warn!(
            requested = cap,
            floor = MIN_WIRE_OUTPUT_TOKENS,
            "max_output_tokens is below the provider-safe floor; raising it"
        );
        return MIN_WIRE_OUTPUT_TOKENS;
    }
    cap
}

#[cfg(test)]
#[path = "responses_cap_tests.rs"]
mod cap_tests;

#[cfg(test)]
#[path = "responses_freeform_tests.rs"]
mod freeform_tests;

/// Whether this process keeps Responses `type: "custom"` (freeform) tool
/// declarations on the wire. Default `false`: the passthrough rewrites them as
/// functions, because a custom-only declaration makes gateways that implement
/// just the function half reject the whole request (see the call site).
///
/// `NUWAX_FREEFORM_TOOLS=1` / `CODEX_FREEFORM_TOOLS=1` opts back in; the
/// aliased pair follows the shared rules — both set to the same value is fine,
/// both set to different values is a hard error naming both.
fn freeform_tools_enabled() -> Result<bool, ApiError> {
    let resolved = codex_utils_home_dir::env_alias::resolve_env_alias(
        "NUWAX_FREEFORM_TOOLS",
        "CODEX_FREEFORM_TOOLS",
    )
    .map_err(|message| ApiError::InvalidRequest { message })?;
    let Some((value, from_nuwax)) = resolved else {
        return Ok(false);
    };
    let name = if from_nuwax {
        "NUWAX_FREEFORM_TOOLS"
    } else {
        "CODEX_FREEFORM_TOOLS"
    };
    let Some(text) = value.to_str() else {
        return Err(ApiError::InvalidRequest {
            message: format!("{name} must be valid UTF-8"),
        });
    };
    parse_freeform_tools_flag(text).map_err(|message| ApiError::InvalidRequest {
        message: format!("{name}={message}"),
    })
}

/// Pure parser for the flag's value, shared with the tests.
fn parse_freeform_tools_flag(text: &str) -> Result<bool, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => Err(format!(
            "{other:?} is not a boolean; use 1/0, true/false, yes/no, or on/off"
        )),
    }
}

/// Applies the request-local repairs this fork adds for stricter
/// `/v1/responses` gateways, in the only order that keeps them consistent.
///
/// 1. Custom tool HISTORY becomes function history when the tool model is
///    function-only ([`downgrade_custom_tool_history`]).
/// 2. The trailing-tool-result repair runs next, because it keys on
///    `function_call_output`: a custom result converted in step 1 is one by
///    then, while a custom result left verbatim (free-form wire) is not a
///    trailing tool result for that repair's purposes either way.
/// 3. Custom tool DECLARATIONS become function declarations last
///    ([`downgrade_custom_tools`]), so the request never advertises a
///    different tool model than the history it carries.
fn prepare_responses_input(
    request: &mut ResponsesApiRequest,
    freeform_tools: bool,
    repair_trailing_tool_result: bool,
) -> Result<(), ApiError> {
    if !freeform_tools {
        let downgraded = downgrade_custom_tool_history(&mut request.input);
        if downgraded > 0 {
            tracing::debug!(
                downgraded_custom_history_items = downgraded,
                "responses wire rewrote custom tool history as function history \
                 (NUWAX_FREEFORM_TOOLS=1 keeps it verbatim)"
            );
        }
    }
    if repair_trailing_tool_result {
        downgrade_original_detail_to_auto(&mut request.input);
        move_tool_result_arrays_to_user_turns(&mut request.input);
        append_trailing_tool_result_user_turn(&mut request.input);
    }
    if !freeform_tools {
        downgrade_custom_tools(request)?;
    }
    Ok(())
}

/// Rewrites the request's custom-tool HISTORY into the function shapes the
/// downgraded declarations promise, leaving every other item untouched.
///
/// [`downgrade_custom_tools`] only rewrites declarations, so a thread that
/// recorded `custom_tool_call` items — on the Chat/Anthropic wire, which keeps
/// the custom declaration and restores the call as such, or under
/// `NUWAX_FREEFORM_TOOLS=1` — would otherwise replay `type: "custom_tool_call"`
/// to a gateway that was told every tool is a function. A gateway that serves
/// only the function half rejects that history, exactly as it rejects the
/// declaration (MiMo token-plan:
/// `custom tools require MiMo freeform Responses lite mode`).
///
/// The wrapper matches [`crate::request_tools::custom_input_schema`]: the
/// free-form text rides one `input` string, which is what the downgraded
/// declaration tells the model to produce. `call_id` is preserved so the
/// paired output still resolves, and the repair helpers that run after this
/// (`move_tool_result_arrays_to_user_turns`, `append_trailing_tool_result_user_turn`)
/// see a plain `function_call_output` for a converted result.
fn downgrade_custom_tool_history(input: &mut [codex_protocol::models::ResponseItem]) -> usize {
    use codex_protocol::models::ResponseItem;

    let mut downgraded = 0usize;
    for item in input {
        match item {
            ResponseItem::CustomToolCall {
                encrypted_content,
                id,
                status,
                call_id,
                name,
                namespace,
                input: freeform_input,
                internal_chat_message_metadata_passthrough,
            } => {
                let arguments = serde_json::json!({ "input": freeform_input }).to_string();
                *item = ResponseItem::FunctionCall {
                    encrypted_content: encrypted_content.take(),
                    status: status.take(),
                    id: id.take(),
                    name: name.clone(),
                    namespace: namespace.clone(),
                    arguments,
                    encrypted_function_args: None,
                    call_id: call_id.clone(),
                    internal_chat_message_metadata_passthrough:
                        internal_chat_message_metadata_passthrough.take(),
                };
                downgraded += 1;
            }
            ResponseItem::CustomToolCallOutput {
                id,
                call_id,
                name,
                output,
                internal_chat_message_metadata_passthrough,
            } => {
                *item = ResponseItem::FunctionCallOutput {
                    id: id.take(),
                    call_id: Some(call_id.clone()),
                    name: name.clone(),
                    namespace: None,
                    output: output.clone(),
                    internal_chat_message_metadata_passthrough:
                        internal_chat_message_metadata_passthrough.take(),
                };
                downgraded += 1;
            }
            _ => {}
        }
    }
    downgraded
}

/// Rewrites every `type: "custom"` tool declaration into the function wrapper
/// the Chat/Anthropic wires use, leaving other declarations untouched.
///
/// A no-op when the request carries no custom tools, so function-only requests
/// keep their bytes (and their large-integer fidelity: untouched entries are
/// cloned values, not re-encoded through a fresh tree).
fn downgrade_custom_tools(request: &mut ResponsesApiRequest) -> Result<(), ApiError> {
    let Some(tools) = request.tools.as_ref() else {
        return Ok(());
    };
    let value = serde_json::to_value(tools).map_err(|error| ApiError::InvalidRequest {
        message: format!("failed to read the tool declarations for the Responses wire: {error}"),
    })?;
    let Some(items) = value.as_array() else {
        return Ok(());
    };
    let mut rewritten = Vec::with_capacity(items.len());
    let mut downgraded = 0usize;
    for tool in items {
        match crate::request_tools::custom_tool_as_function(tool)? {
            Some(function) => {
                downgraded += 1;
                rewritten.push(function);
            }
            None => rewritten.push(tool.clone()),
        }
    }
    if downgraded == 0 {
        return Ok(());
    }
    let raw =
        serde_json::value::to_raw_value(&serde_json::Value::Array(rewritten)).map_err(|error| {
            ApiError::InvalidRequest {
                message: format!("failed to serialize the rewritten tool declarations: {error}"),
            }
        })?;
    request.tools = Some(codex_api::ResponsesApiTools::from(Arc::from(raw)));
    tracing::debug!(
        downgraded_custom_tools = downgraded,
        "responses wire rewrote custom tools as function tools (NUWAX_FREEFORM_TOOLS=1 keeps them verbatim)"
    );
    Ok(())
}
