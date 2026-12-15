//! Small Rig transport decorator. The SDK owns provider serialization and SSE;
//! Codex retains URL targeting, custom trust roots and response request IDs.

use bytes::Bytes;
use futures::StreamExt;
use rig_core::http_client::Error;
use rig_core::http_client::HttpClientExt;
use rig_core::http_client::LazyBody;
use rig_core::http_client::MultipartForm;
use rig_core::http_client::Request;
use rig_core::http_client::Response;
use rig_core::http_client::StreamingResponse;
use rig_core::wasm_compat::WasmCompatSend;
use std::sync::Arc;
use std::sync::Mutex;

#[path = "wire_text.rs"]
mod wire_text;

#[derive(Clone, Default)]
pub(crate) struct RigHttpClient {
    pub(crate) inner: reqwest_rig::Client,
    pub(crate) network_permit: Option<codex_http_client::NetworkPermit>,
    pub(crate) retry: Option<codex_api::RetryConfig>,
    /// Per-attempt headers; never retained in the shared connection pool.
    pub(crate) request_headers: http::HeaderMap,
    /// Actual per-attempt primary headers; absence removes SDK-synthesized auth.
    pub(crate) wire_auth: Option<crate::wire_auth::WireAuth>,
    pub(crate) query: Vec<(String, String)>,
    pub(crate) disable_anthropic_parallel: bool,
    pub(crate) tool_strict: std::collections::HashMap<String, bool>,
    pub(crate) tool_result_errors: std::collections::HashMap<String, bool>,
    /// Anthropic `service_tier`, mapped from the two semantically matching
    /// OpenAI values. `None` leaves the field untouched.
    pub(crate) anthropic_service_tier: Option<String>,
    /// Anthropic wire shape of the Responses `tool_choice`, restored when
    /// post-injected server tools left the serialized body without one (rig's
    /// streaming path drops `tool_choice` alongside an empty typed tool list).
    /// `None` leaves the serialized choice untouched.
    pub(crate) anthropic_tool_choice: Option<serde_json::Value>,
    /// Chat wire only: the request advertised no function tools (hosted tools
    /// are dropped on Chat), so a serialized `tool_choice` would dangle and
    /// providers reject it — it is removed instead of widening behavior.
    pub(crate) chat_drop_orphan_tool_choice: bool,
    /// Anthropic wire only: persisted web-search wire pairs to splice into
    /// their assistant message's content array ((assistant-message index,
    /// raw blocks in history order)).
    pub(crate) anthropic_websearch_replay: Vec<crate::hosted_replay::ReplayGroup>,
    /// Translated Anthropic server-tool entries for the request's hosted
    /// (Responses) tools; empty when none translate. Chat keeps dropping
    /// hosted tools — they have no Chat Completions representation.
    pub(crate) anthropic_server_tools: Vec<serde_json::Value>,
    pub(crate) request_id: Arc<Mutex<Option<String>>>,
    pub(crate) authorization_override: Option<http::HeaderValue>,
    pub(crate) protocol: crate::RigProtocol,
    pub(crate) anthropic_usage: Arc<Mutex<crate::usage::AnthropicUsage>>,
    /// Wire usage accumulator for Chat terminals (see [`crate::usage::ChatUsage`]).
    pub(crate) chat_usage: Arc<Mutex<crate::usage::ChatUsage>>,
    /// Responses passthrough only: tee the raw wire SSE bytes for cassette
    /// recording. `None` in production.
    pub(crate) responses_sse_recorder: Option<Arc<Mutex<Vec<u8>>>>,
    pub(crate) wire_budget: crate::wire_budget::WireBudget,
    /// Explicit diagnostic capture, default None. Authentication headers are
    /// excluded and URL credentials masked; bodies may contain sensitive data.
    pub(crate) final_request_recorder: crate::request_capture::FinalRequestRecorder,
    /// Anthropic wire only: tee the raw wire SSE bytes so the stream pump can
    /// recover server-tool blocks rig never exposes on its public streaming
    /// surface. `None` in production for the other protocols.
    pub(crate) anthropic_sse_tee: Option<Arc<Mutex<Vec<u8>>>>,
    /// Raw pause responses append to the original request prefix in attempt
    /// order; earlier assistant content is never replaced.
    pub(crate) anthropic_pause_raw_content: Option<Vec<Vec<serde_json::Value>>>,
}

impl std::fmt::Debug for RigHttpClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Query strings and headers may carry credentials.
        formatter
            .debug_struct("RigHttpClient")
            .finish_non_exhaustive()
    }
}

impl RigHttpClient {
    fn prepare<T>(&self, mut request: Request<T>) -> Result<Request<T>, Error> {
        for (name, value) in &self.request_headers {
            // Match reqwest default-header precedence: explicit SDK/request
            // headers win over caller defaults.
            if !request.headers().contains_key(name) {
                request.headers_mut().insert(name.clone(), value.clone());
            }
        }
        if let Some(value) = &self.authorization_override {
            request
                .headers_mut()
                .insert(http::header::AUTHORIZATION, value.clone());
        }
        if let Some(auth) = &self.wire_auth {
            for name in [
                http::header::AUTHORIZATION,
                http::HeaderName::from_static("x-api-key"),
            ] {
                if name == "x-api-key" && self.protocol != crate::RigProtocol::Anthropic {
                    continue;
                }
                match auth.headers.get(&name) {
                    Some(value) => {
                        request.headers_mut().insert(name, value.clone());
                    }
                    None => {
                        request.headers_mut().remove(name);
                    }
                }
            }
        }
        if !self.query.is_empty() {
            let mut url =
                reqwest_rig::Url::parse(&request.uri().to_string()).map_err(Error::permanent)?;
            url.query_pairs_mut().extend_pairs(&self.query);
            *request.uri_mut() = url.as_str().parse().map_err(Error::permanent)?;
        }
        Ok(request)
    }

    /// Borrows this request's Chat/Anthropic rewrite knobs for [`send_streaming`].
    fn chat_family_rewrite(&self) -> ChatFamilyRewrite<'_> {
        ChatFamilyRewrite {
            protocol: self.protocol,
            websearch_replay: &self.anthropic_websearch_replay,
            anthropic_pause_raw_content: self.anthropic_pause_raw_content.as_deref(),
            disable_anthropic_parallel: self.disable_anthropic_parallel,
            tool_strict: &self.tool_strict,
            tool_result_errors: &self.tool_result_errors,
            anthropic_server_tools: &self.anthropic_server_tools,
            anthropic_tool_choice: self.anthropic_tool_choice.as_ref(),
            anthropic_service_tier: self.anthropic_service_tier.as_ref(),
            chat_drop_orphan_tool_choice: self.chat_drop_orphan_tool_choice,
        }
    }
}

/// One Chat/Anthropic wire rewrite of the serialized request body. Kept as a
/// standalone borrow-only struct so the exact body transformation is testable
/// without standing up an HTTP stack; [`send_streaming`] is its only caller.
struct ChatFamilyRewrite<'a> {
    protocol: crate::RigProtocol,
    websearch_replay: &'a [crate::hosted_replay::ReplayGroup],
    /// Complete paused assistant responses appended after the original input.
    anthropic_pause_raw_content: Option<&'a [Vec<serde_json::Value>]>,
    disable_anthropic_parallel: bool,
    tool_strict: &'a std::collections::HashMap<String, bool>,
    tool_result_errors: &'a std::collections::HashMap<String, bool>,
    anthropic_server_tools: &'a [serde_json::Value],
    anthropic_tool_choice: Option<&'a serde_json::Value>,
    anthropic_service_tier: Option<&'a String>,
    chat_drop_orphan_tool_choice: bool,
}

impl ChatFamilyRewrite<'_> {
    fn needed(&self) -> bool {
        match self.protocol {
            crate::RigProtocol::Responses => false,
            // Raw-content anchors must be cleaned even when replay is
            // disabled; pause replacement applies its own rewrite.
            crate::RigProtocol::Anthropic => true,
            crate::RigProtocol::Chat => {
                self.disable_anthropic_parallel
                    || self.chat_drop_orphan_tool_choice
                    || !self.tool_strict.is_empty()
                    || !self.websearch_replay.is_empty()
                    || self.anthropic_service_tier.is_some()
            }
        }
    }

    fn apply(&self, body: &mut serde_json::Value) {
        // rig's streaming path drops a caller-set `tool_choice` when its typed
        // tool list is empty (Anthropic rejects the dangling field). The
        // server tools injected below re-advertise tools, so the requested
        // choice is restored alongside them — never widened to `auto`.
        if self.protocol == crate::RigProtocol::Anthropic
            && !self.anthropic_server_tools.is_empty()
            && let Some(choice) = self.anthropic_tool_choice
            && body.get("tool_choice").is_none()
            && let Some(body_map) = body.as_object_mut()
        {
            body_map.insert("tool_choice".into(), choice.clone());
        }
        // A hosted-only request drops every Chat tool, leaving the serialized
        // `tool_choice` dangling; providers reject that shape, so it is
        // removed rather than silently widening what the model may call.
        if self.chat_drop_orphan_tool_choice
            && let Some(body_map) = body.as_object_mut()
            && body_map.remove("tool_choice").is_some()
        {
            tracing::warn!(
                "no function tools are advertised on the Chat wire; dropping tool_choice"
            );
        }
        if self.disable_anthropic_parallel
            && let Some(choice) = body
                .get_mut("tool_choice")
                .and_then(serde_json::Value::as_object_mut)
            && choice.get("type").and_then(serde_json::Value::as_str) != Some("none")
        {
            choice.insert("disable_parallel_tool_use".into(), true.into());
        }
        if let Some(tools) = body
            .get_mut("tools")
            .and_then(serde_json::Value::as_array_mut)
        {
            for tool in tools {
                // Chat nests the name under `function`; Anthropic
                // tools carry it (and their `strict` flag) at the
                // top level. Responses never enters this rewrite.
                let name = match self.protocol {
                    crate::RigProtocol::Chat => tool
                        .get("function")
                        .and_then(|function| function.get("name")),
                    crate::RigProtocol::Anthropic => tool.get("name"),
                    crate::RigProtocol::Responses => None,
                }
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
                let Some(value) = name.as_deref().and_then(|name| self.tool_strict.get(name))
                else {
                    continue;
                };
                let target = match self.protocol {
                    crate::RigProtocol::Chat => tool
                        .get_mut("function")
                        .and_then(serde_json::Value::as_object_mut),
                    crate::RigProtocol::Anthropic => tool.as_object_mut(),
                    crate::RigProtocol::Responses => None,
                };
                if let Some(target) = target {
                    // Fork (2026-12-15): an explicit false is the default on
                    // both Chat and Anthropic, and some gateways render tool
                    // definitions into the model-visible prompt. Write the
                    // field only for strict mode; never expose a false.
                    if *value {
                        target.insert("strict".into(), true.into());
                    } else {
                        target.remove("strict");
                    }
                }
            }
        }
        if let Some(tier) = self.anthropic_service_tier
            && let Some(body_map) = body.as_object_mut()
        {
            body_map.insert("service_tier".into(), (*tier).clone().into());
        }
        if self.protocol == crate::RigProtocol::Anthropic
            && let Some(messages) = body
                .get_mut("messages")
                .and_then(serde_json::Value::as_array_mut)
        {
            for message in messages.iter_mut() {
                let assistant = message["role"] == "assistant";
                if let Some(content) = message
                    .get_mut("content")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    if assistant {
                        // Anchor residue only: the SDK marker text block and
                        // any server_tool_use entry; full raw blocks
                        // (including unknown fields) are restored below, or
                        // dropped when replay is disabled.
                        content.retain(|block| {
                            block["type"] != "server_tool_use"
                                && !(block["type"] == "text"
                                    && block["text"].as_str()
                                        == Some(crate::hosted_replay::SDK_ANCHOR_TEXT))
                        });
                    }
                    for block in content {
                        if block["type"] == "tool_result"
                            && block.get("is_error").is_none()
                            && block["tool_use_id"]
                                .as_str()
                                .and_then(|id| self.tool_result_errors.get(id))
                                == Some(&false)
                        {
                            // Failure follows the typed result through SDK ID
                            // renames. Original-ID metadata only restores an
                            // explicit success flag omitted by the encoder.
                            block["is_error"] = false.into();
                        }
                    }
                }
            }
            // Fork (nuwax-codex): splice persisted web-search wire blocks
            // (verbatim incl. encrypted content) into the content array of
            // the assistant message each group followed in history. The
            // index counts assistant-role messages, matching how history
            // conversion numbered them. v2 groups rebuild their response's
            // text/pair order from the captured identity layout; v1 groups
            // splice pair blocks in order and drop their citations (no
            // identity, no honest attribution).
            if !self.websearch_replay.is_empty() {
                let mut assistant_seen = 0usize;
                let mut pending: Vec<&crate::hosted_replay::ReplayGroup> =
                    self.websearch_replay.iter().collect();
                for message in messages.iter_mut() {
                    if message.get("role").and_then(serde_json::Value::as_str) != Some("assistant")
                    {
                        continue;
                    }
                    let current = assistant_seen;
                    assistant_seen += 1;
                    let groups: Vec<&crate::hosted_replay::ReplayGroup> = pending
                        .iter()
                        .filter(|group| group.index == current)
                        .copied()
                        .collect();
                    if groups.is_empty() {
                        continue;
                    }
                    pending.retain(|group| group.index != current);
                    let Some(content) = message
                        .get_mut("content")
                        .and_then(serde_json::Value::as_array_mut)
                    else {
                        tracing::warn!(
                            index = current,
                            "assistant message has no content array; web-search replay skipped"
                        );
                        continue;
                    };
                    for group in groups {
                        if group.has_identity() {
                            crate::transport_identity::splice_identity(content, group);
                        } else {
                            if !group.cited_text.is_empty() {
                                tracing::warn!(
                                    cited = group.cited_text.len(),
                                    "v1 web-search replay carries citations without block \
                                     identity; replaying pairs only, not injecting citations"
                                );
                            }
                            content.extend(group.blocks.iter().cloned());
                        }
                    }
                }
                if !pending.is_empty() {
                    tracing::warn!(
                        pairs = pending.len(),
                        "web-search replay pairs reference unknown assistant messages; dropped"
                    );
                }
            }
            messages.retain(|message| {
                message["role"] != "assistant"
                    || !message["content"].as_array().is_some_and(Vec::is_empty)
            });
            if let Some(paused_messages) = self.anthropic_pause_raw_content {
                messages.extend(paused_messages.iter().map(|content| {
                    serde_json::json!({
                        "role": "assistant", "content": content,
                    })
                }));
            }
        }
    }
}

impl HttpClientExt for RigHttpClient {
    fn send(
        &self,
        request: Request<Bytes>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + WasmCompatSend + 'static {
        let request = self.prepare(request);
        let inner = rig_reqwest::ReqwestClient::from(self.inner.clone());
        // The future must be `'static`, so copy the wire name out of `self`.
        let protocol = self.protocol;
        let request_permit = self.network_permit.clone();
        async move {
            let request = request?;
            // Debug-only: record the exact request and response bytes.
            let wire_slot = crate::wire_capture::begin_for(&request, wire_protocol_name(protocol));
            let sent = match request_permit.as_ref() {
                Some(permit) => permit
                    .run(HttpClientExt::send(&inner, request))
                    .await
                    .map_err(Error::permanent)?,
                None => HttpClientExt::send(&inner, request).await,
            };
            let sent = sent.map_err(sanitize_error).map(|response| {
                let permit = request_permit.clone();
                response.map(|body| {
                    Box::pin(async move {
                        let bytes = match permit.as_ref() {
                            Some(permit) => permit.run(body).await.map_err(Error::permanent)?,
                            None => body.await,
                        };
                        bytes.map_err(sanitize_error)
                    }) as rig_core::http_client::LazyBody
                })
            });
            match (sent, wire_slot) {
                (Ok(response), Some(slot)) => Ok(response.map(|body| slot.tee_lazy(body))),
                (Ok(response), None) => Ok(response),
                (Err(error), Some(slot)) => {
                    slot.record_error(&error.to_string());
                    Err(error)
                }
                (Err(error), None) => Err(error),
            }
        }
    }

    fn send_multipart(
        &self,
        request: Request<MultipartForm>,
    ) -> impl Future<Output = Result<Response<LazyBody>, Error>> + WasmCompatSend + 'static {
        let request = self.prepare(request);
        let inner = rig_reqwest::ReqwestClient::from(self.inner.clone());
        let request_permit = self.network_permit.clone();
        async move {
            let sent = match request_permit.as_ref() {
                Some(permit) => permit
                    .run(HttpClientExt::send_multipart(&inner, request?))
                    .await
                    .map_err(Error::permanent)?,
                None => HttpClientExt::send_multipart(&inner, request?).await,
            };
            sent.map_err(sanitize_error).map(sanitize_response)
        }
    }

    fn send_streaming(
        &self,
        request: Request<Bytes>,
    ) -> impl Future<Output = Result<StreamingResponse, Error>> + WasmCompatSend {
        let request = self.prepare(request);
        async move {
            let mut request: Request<Bytes> = request?;
            // Responses passthrough sends Codex's serialized request verbatim:
            // no Chat/Anthropic-specific body injections (tool strict flags,
            // parallel-tool-use gating, thinking toggles, effort/tier merges,
            // tool-result error markers, tool-choice repair) may touch it.
            let rewrite = self.chat_family_rewrite();
            let chat_family_rewrite = rewrite.needed();
            // The context budget needs the parsed body to separate inline
            // image payloads from text (wire_images). Reuse the rewrite's
            // parse when it runs, and normalize Chat text before measurement.
            let budget_measures_body = self.wire_budget.context_window_tokens.is_some();
            let chat_text_rewrite = self.protocol == crate::RigProtocol::Chat;
            let mut measured_body: Option<serde_json::Value> = None;
            if chat_family_rewrite || chat_text_rewrite || budget_measures_body {
                match serde_json::from_slice(request.body()) {
                    Ok(mut body) => {
                        if chat_family_rewrite {
                            rewrite.apply(&mut body);
                        }
                        let text_changed =
                            chat_text_rewrite && wire_text::normalize_chat_text(&mut body);
                        if chat_family_rewrite || text_changed {
                            *request.body_mut() =
                                serde_json::to_vec(&body).map_err(Error::permanent)?.into();
                            request.headers_mut().remove(http::header::CONTENT_LENGTH);
                        }
                        measured_body = Some(body);
                    }
                    // A required rewrite keeps its hard parse error; an
                    // optional text/measurement parse failure falls back to
                    // the legacy whole-body estimate rather than rejecting a
                    // request the provider might accept.
                    Err(error) if !chat_family_rewrite => {
                        tracing::warn!(
                            ?error,
                            "wire body is not measurable JSON; context budget falls back to the whole-body text estimate"
                        );
                    }
                    Err(error) => return Err(Error::permanent(error)),
                }
            }
            // Fork (2026-11-19): Chat/Anthropic bodies only exist after rig
            // serializes them, so the "shrink the output cap to the room that is
            // actually left" step happens here, on the final body. Without it
            // these two wires hard-failed on requests the Responses wire sends
            // successfully (window 8000: input 5732 + cap 4000 > 8000, although
            // 5732 + 2268 fits) and triggered a needless compaction.
            let mut budget = self.wire_budget;
            if self.protocol != crate::RigProtocol::Responses
                && budget
                    .context_window_tokens
                    .is_some_and(|window| window > 0)
                && let Some(body) = measured_body.as_mut()
            {
                let costs = crate::wire_images::measure(self.protocol, body);
                if let Some(tightened) =
                    budget.tightened_output_tokens(request.body().len(), Some(costs))
                    && let Some(slot) = body.get_mut("max_tokens")
                {
                    *slot = serde_json::json!(tightened);
                    *request.body_mut() =
                        serde_json::to_vec(body).map_err(Error::permanent)?.into();
                    request.headers_mut().remove(http::header::CONTENT_LENGTH);
                    budget.output_tokens = Some(tightened);
                    tracing::debug!(
                        tightened_output_tokens = tightened,
                        protocol = ?self.protocol,
                        "output cap tightened to the remaining context room"
                    );
                }
            }
            let image_costs = if budget_measures_body {
                measured_body
                    .as_ref()
                    .map(|body| crate::wire_images::measure(self.protocol, body))
            } else {
                None
            };
            budget.check_body(request.body().len(), image_costs)?;
            // Debug-only capture happens per attempt inside the retry loop, so a
            // recovered failure is still on disk.
            let capture_protocol =
                crate::wire_capture::enabled().map(|_| wire_protocol_name(self.protocol));
            let response = match crate::request_retry::send_streaming(
                &self.inner,
                request,
                self.retry.as_ref(),
                &self.final_request_recorder,
                capture_protocol,
                self.network_permit.clone(),
            )
            .await
            .map_err(sanitize_error)
            {
                Ok(response) => response,
                Err(error) => return Err(error),
            };
            // Compatible gateways may expose only a trace/log correlation ID.
            // Keep canonical request IDs first; this never replaces the model's
            // response ID carried in the SSE body.
            let id = ["x-request-id", "request-id", "x-trace-id", "x-log-id"]
                .into_iter()
                .find_map(|name| {
                    response
                        .headers()
                        .get(name)
                        .and_then(|value| value.to_str().ok())
                        .filter(|value| !value.trim().is_empty())
                        .map(str::to_string)
                });
            if let Ok(mut slot) = self.request_id.lock() {
                *slot = id;
            }
            let check_terminal = response.status().is_success();
            let sse_recorder = self.responses_sse_recorder.clone();
            let anthropic_sse_tee = self.anthropic_sse_tee.clone();
            Ok(response.map(move |body| {
                let body = Box::pin(body.map(|chunk| chunk.map_err(sanitize_error)))
                    as rig_core::http_client::BoxedStream;
                match self.protocol {
                    // Responses passthrough consumes the raw SSE bytes with
                    // codex-api's decoder and its own strict terminal policy;
                    // no [DONE]/terminal rewriting at this layer. In record
                    // mode, tee the exact wire bytes for offline replay.
                    crate::RigProtocol::Responses => tee_wire_bytes(body, sse_recorder),
                    // rig never exposes server-tool blocks on its public
                    // streaming surface, so the Anthropic pump re-reads them
                    // from the teed wire bytes at terminal time.
                    crate::RigProtocol::Anthropic => crate::sse::with_terminal_check(
                        tee_wire_bytes(body, anthropic_sse_tee),
                        self.protocol,
                        crate::sse::WireUsageObserver::Anthropic(self.anthropic_usage.clone()),
                    ),
                    protocol if check_terminal => crate::sse::with_terminal_check(
                        body,
                        protocol,
                        crate::sse::WireUsageObserver::Chat(self.chat_usage.clone()),
                    ),
                    _ => body,
                }
            }))
        }
    }
}

pub(crate) fn guard_stream_body(
    body: rig_core::http_client::BoxedStream,
    permit: Option<codex_http_client::NetworkPermit>,
) -> rig_core::http_client::BoxedStream {
    let Some(permit) = permit else {
        return body;
    };
    Box::pin(futures::stream::unfold(
        Some((body, permit)),
        |state| async move {
            let Some((mut body, permit)) = state else {
                return None;
            };
            match permit.run(body.next()).await {
                Err(denied) => Some((Err(Error::permanent(denied)), None)),
                Ok(None) => None,
                Ok(Some(Ok(bytes))) => Some((Ok(bytes), Some((body, permit)))),
                Ok(Some(Err(error))) => Some((Err(error), None)),
            }
        },
    ))
}

/// Upper bound for a wire tee buffer. The tee exists to recover Anthropic
/// server-tool blocks and to record cassettes — an unbounded copy of a
/// runaway stream is a memory hazard, so capture stops (with a warning)
/// once the cap is hit. Degradation is graceful: block recovery parses only
/// complete SSE frames, so a truncated tail can never produce a half block.
const WIRE_TEE_CAP_BYTES: usize = 8 * 1024 * 1024;

/// Copies wire chunks into the shared buffer while passing the stream
/// through unchanged, up to [`WIRE_TEE_CAP_BYTES`]. Recording only; `None`
/// returns the stream untouched.
fn tee_wire_bytes(
    body: rig_core::http_client::BoxedStream,
    recorder: Option<Arc<Mutex<Vec<u8>>>>,
) -> rig_core::http_client::BoxedStream {
    match recorder {
        Some(recorder) => {
            let mut capped = false;
            Box::pin(body.map(move |chunk| {
                if let Ok(bytes) = &chunk
                && !capped
                && let Ok(mut buffer) = recorder.lock()
            {
                    if buffer.len() >= WIRE_TEE_CAP_BYTES {
                        capped = true;
                        tracing::warn!(
                            cap_bytes = WIRE_TEE_CAP_BYTES,
                            "wire tee buffer cap reached; server-tool recovery and                              cassette recording stop here (the stream itself is unaffected)"
                        );
                    } else {
                        let remaining = WIRE_TEE_CAP_BYTES - buffer.len();
                        let take = remaining.min(bytes.len());
                        buffer.extend_from_slice(&bytes[..take]);
                        if take < bytes.len() {
                            capped = true;
                            tracing::warn!(
                                cap_bytes = WIRE_TEE_CAP_BYTES,
                                "wire tee buffer cap reached; server-tool recovery and                                  cassette recording stop here (the stream itself is unaffected)"
                            );
                        }
                    }
                }
                chunk
            })) as rig_core::http_client::BoxedStream
        }
        None => body,
    }
}

/// Stable file-name token for a wire's capture files.
fn wire_protocol_name(protocol: crate::RigProtocol) -> &'static str {
    match protocol {
        crate::RigProtocol::Responses => "responses",
        crate::RigProtocol::Chat => "chat",
        crate::RigProtocol::Anthropic => "anthropic",
    }
}

fn sanitize_error(error: Error) -> Error {
    match error {
        Error::InvalidStatusCodeWithDetails {
            status,
            body,
            headers,
        } if body.starts_with("failed to read error response body:") => {
            // Rig 0.42 has already formatted reqwest's URL-bearing read error.
            // No response body was obtained; retain status/headers, not that URL.
            Error::InvalidStatusCodeWithDetails {
                status,
                headers,
                body: "failed to read error response body".into(),
            }
        }
        Error::Transient(source) => Error::Transient(sanitize_boxed(source)),
        Error::Permanent(source) => Error::Permanent(sanitize_boxed(source)),
        error => error,
    }
}

fn sanitize_boxed(source: rig_core::http_client::BoxError) -> rig_core::http_client::BoxError {
    match source.downcast::<reqwest_rig::Error>() {
        Ok(error) => Box::new(error.without_url()),
        Err(source) => source,
    }
}

fn sanitize_response(response: Response<LazyBody>) -> Response<LazyBody> {
    response.map(|body| Box::pin(async move { body.await.map_err(sanitize_error) }) as LazyBody)
}

#[cfg(test)]
#[path = "transport_rewrite_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "wire_text_tests.rs"]
mod wire_text_tests;
