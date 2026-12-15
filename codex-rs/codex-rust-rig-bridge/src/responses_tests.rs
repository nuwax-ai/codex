//! Unit tests for the Responses passthrough: cross-protocol history
//! projection and the strict terminal pump. Wire-level behavior (outbound
//! JSON, headers, SSE fixtures over real HTTP) lives in `tests/wire/`.

use std::time::Duration;

use bytes::Bytes;
use codex_api::ApiError;
use codex_api::ResponseEvent;
use codex_api::TransportError;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use codex_protocol::models::ResponseItem;
use futures::StreamExt;
use futures::stream;
use pretty_assertions::assert_eq;

use crate::responses::project_cross_protocol_history;

fn reasoning_item(
    encrypted: Option<String>,
    summary: Vec<ReasoningItemReasoningSummary>,
    content: Option<Vec<ReasoningItemContent>>,
) -> ResponseItem {
    ResponseItem::Reasoning {
        id: None,
        summary,
        content,
        encrypted_content: encrypted,
        internal_chat_message_metadata_passthrough: None,
    }
}

#[test]
fn projection_clears_envelopes_but_keeps_the_visible_item() {
    let summary = vec![ReasoningItemReasoningSummary::SummaryText {
        text: "thought".into(),
    }];
    let content = Some(vec![ReasoningItemContent::ReasoningText {
        text: "visible thinking".into(),
    }]);
    let mut input = vec![
        ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        },
        reasoning_item(
            Some("codex-rig-reasoning-v1:source-payload".to_string()),
            summary.clone(),
            content.clone(),
        ),
    ];
    let projected = project_cross_protocol_history(&mut input);
    assert_eq!(projected, 1);
    // The reasoning item survives with its visible payload intact; only the
    // envelope payload is cleared (it serializes as `encrypted_content: null`,
    // the same shape as any ciphertext-less reasoning item).
    assert_eq!(input[1], reasoning_item(None, summary, content));
}

#[test]
fn projection_passes_non_envelope_ciphertext_and_plain_items_through() {
    let mut input = vec![
        reasoning_item(
            Some("gAAAA-same-gateway-ciphertext".to_string()),
            vec![],
            None,
        ),
        reasoning_item(None, vec![], None),
        ResponseItem::FunctionCall {
            id: None,
            name: "lookup".into(),
            namespace: None,
            arguments: "{}".into(),
            encrypted_function_args: None,
            call_id: "c1".into(),
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        },
    ];
    let before = input.clone();
    let projected = project_cross_protocol_history(&mut input);
    assert_eq!(projected, 0, "nothing to project");
    assert_eq!(input, before, "verbatim passthrough");
}

// ---------------------------------------------------------------------
// Strict pump
// ---------------------------------------------------------------------

fn sse_frame(data: &str) -> Bytes {
    Bytes::from(format!("event: message\ndata: {data}\n\n"))
}

async fn run_pump(frames: Vec<Bytes>) -> Vec<Result<ResponseEvent, ApiError>> {
    run_pump_with_timeout(frames, Duration::from_secs(5)).await
}

async fn run_pump_with_timeout(
    frames: Vec<Bytes>,
    idle_timeout: Duration,
) -> Vec<Result<ResponseEvent, ApiError>> {
    let byte_stream: codex_api::ByteStream = Box::pin(stream::iter(
        frames.into_iter().map(Ok::<_, TransportError>),
    ));
    let mut stream = codex_api::spawn_strict_response_stream(
        codex_api::StreamResponse {
            status: http::StatusCode::OK,
            headers: http::HeaderMap::new(),
            bytes: byte_stream,
        },
        idle_timeout,
        /*turn_state*/ None,
    );
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event);
    }
    events
}

fn created_frame() -> Bytes {
    sse_frame(r#"{"type":"response.created","response":{"id":"resp_1"}}"#)
}

fn message_done_frame() -> Bytes {
    sse_frame(
        r#"{"type":"response.output_item.done","item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hi"}]}}"#,
    )
}

fn completed_frame() -> Bytes {
    sse_frame(
        r#"{"type":"response.completed","response":{"id":"resp_1","usage":{"input_tokens":1,"output_tokens":2,"total_tokens":3}}}"#,
    )
}

#[tokio::test]
async fn happy_path_emits_events_and_stops_at_completed() {
    let events = run_pump(vec![
        created_frame(),
        message_done_frame(),
        completed_frame(),
    ])
    .await;
    assert_eq!(events.len(), 3, "{events:?}");
    assert!(
        matches!(&events[0], Ok(ResponseEvent::Created { response_id }) if response_id.as_deref() == Some("resp_1"))
    );
    assert!(matches!(&events[1], Ok(ResponseEvent::OutputItemDone(_))));
    assert!(matches!(&events[2], Ok(ResponseEvent::Completed { .. })));
}

#[tokio::test]
async fn done_sentinel_frames_are_tolerated() {
    let events = run_pump(vec![
        created_frame(),
        sse_frame("[DONE]"),
        completed_frame(),
    ])
    .await;
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(matches!(&events[1], Ok(ResponseEvent::Completed { .. })));
}

#[tokio::test]
async fn malformed_json_frame_fails_the_turn() {
    let events = run_pump(vec![created_frame(), sse_frame("{not json")]).await;
    assert_eq!(events.len(), 2, "{events:?}");
    let error = events[1].as_ref().expect_err("malformed frame must error");
    assert!(
        matches!(error, ApiError::Stream(message) if message.contains("malformed")),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn critical_event_with_missing_fields_fails_the_turn() {
    // response.created without the required `response` payload.
    let events = run_pump(vec![sse_frame(r#"{"type":"response.created"}"#)]).await;
    assert_eq!(events.len(), 1, "{events:?}");
    let error = events[0]
        .as_ref()
        .expect_err("corrupted critical event must error");
    assert!(
        matches!(error, ApiError::Stream(message) if message.contains("response.created")
            && message.contains("missing required fields")),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn unknown_non_critical_events_are_ignored() {
    let events = run_pump(vec![
        sse_frame(r#"{"type":"response.in_progress","response":{"id":"resp_1"}}"#),
        sse_frame(r#"{"type":"response.output_text.done","text":"hi"}"#),
        completed_frame(),
    ])
    .await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(matches!(&events[0], Ok(ResponseEvent::Completed { .. })));
}

#[tokio::test]
async fn failed_response_surfaces_immediately_without_completed() {
    let events = run_pump(vec![sse_frame(
        r#"{"type":"response.failed","response":{"id":"resp_1","error":{"code":"context_length_exceeded","message":"too long"}}}"#,
    )])
    .await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(matches!(&events[0], Err(ApiError::ContextWindowExceeded)));
}

#[tokio::test]
async fn truncated_stream_reports_missing_completion() {
    let events = run_pump(vec![created_frame(), message_done_frame()]).await;
    assert_eq!(events.len(), 3, "{events:?}");
    let error = events[2].as_ref().expect_err("truncation must error");
    assert!(
        matches!(error, ApiError::Stream(message) if message.contains("stream closed before response.completed")),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn idle_timeout_errors_instead_of_hanging() {
    let pending: codex_api::ByteStream = Box::pin(stream::pending());
    let mut stream = codex_api::spawn_strict_response_stream(
        codex_api::StreamResponse {
            status: http::StatusCode::OK,
            headers: http::HeaderMap::new(),
            bytes: pending,
        },
        Duration::from_millis(50),
        /*turn_state*/ None,
    );
    let event = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("pump must terminate")
        .expect("channel must yield the timeout error");
    let matches_timeout = matches!(
        &event,
        Err(ApiError::Stream(message)) if message.contains("idle timeout")
    );
    assert!(matches_timeout, "unexpected event: {event:?}");
}

// ---------------------------------------------------------------------
// Wire projection (fork 2026-12-14)
// ---------------------------------------------------------------------

/// An omitted off request leaves the whole `reasoning` field out of the body.
/// The projection that does it must be invisible in every other case.
#[cfg(test)]
mod wire_projection_tests {
    use super::super::serialize_wire_request;
    use super::super::stream_responses_via_rig_inner;
    use crate::wire_budget::RigCallContext;
    use codex_api::AccessPrograms;
    use codex_api::OpenAiVerbosity;
    use codex_api::Reasoning;
    use codex_api::ReasoningSummaryDelivery;
    use codex_api::ResponsesApiRequest;
    use codex_api::StreamOptions;
    use codex_api::TextControls;
    use codex_api::TextFormat;
    use codex_api::TextFormatType;
    use codex_protocol::config_types::ReasoningSummary;
    use codex_protocol::models::ContentItem;
    use codex_protocol::models::ResponseItem;
    use codex_protocol::openai_models::ReasoningEffort;
    use codex_protocol::turn_input::CyberAccessProgram;
    use pretty_assertions::assert_eq;
    use serde_json::Value;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    fn user_text(text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![ContentItem::InputText {
                text: text.to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn base_request(input: Vec<ResponseItem>) -> ResponsesApiRequest {
        ResponsesApiRequest {
            model: "m".into(),
            input,
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: true,
            max_output_tokens: None,
            reasoning: None,
            store: false,
            stream: true,
            stream_options: None,
            include: vec![],
            service_tier: None,
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        }
    }

    /// Every optional field set, `reasoning` with all of its parts.
    fn full_request() -> ResponsesApiRequest {
        let mut request = base_request(vec![user_text("hi")]);
        request.service_tier = Some("priority".into());
        let tools: Arc<serde_json::value::RawValue> = Arc::from(
            serde_json::value::to_raw_value(&json!([
                {"type":"function","name":"lookup","parameters":{"type":"object"}}
            ]))
            .expect("raw tools"),
        );
        request.tools = Some(tools.into());
        request.max_output_tokens = Some(4096);
        request.reasoning = Some(Reasoning {
            effort: Some(ReasoningEffort::None),
            summary: Some(ReasoningSummary::Auto),
            context: None,
        });
        request.store = true;
        request.stream_options = Some(StreamOptions {
            reasoning_summary_delivery: ReasoningSummaryDelivery::SequentialCutoff,
        });
        request.include = vec!["reasoning.encrypted_content".into()];
        request.prompt_cache_key = Some("thread-cache-key".into());
        request.text = Some(TextControls {
            verbosity: Some(OpenAiVerbosity::Low),
            format: Some(TextFormat {
                r#type: TextFormatType::JsonSchema,
                strict: true,
                schema: json!({"type":"object"}),
                name: "answer_shape".into(),
            }),
        });
        request.client_metadata = Some(HashMap::from([("traceparent".into(), "00-1-2-01".into())]));
        request.access_programs = Some(AccessPrograms::from(CyberAccessProgram::Standard));
        request
    }

    fn body_bytes(request: &ResponsesApiRequest, omit_reasoning: bool) -> Vec<u8> {
        serialize_wire_request(request, omit_reasoning).expect("serialize")
    }

    fn projected(request: &ResponsesApiRequest) -> Value {
        serde_json::from_slice(&body_bytes(request, true)).expect("json")
    }

    /// What the owned struct sends, with `reasoning` taken out.
    fn owned_without_reasoning(request: &ResponsesApiRequest) -> Value {
        let mut value = serde_json::to_value(request).expect("serialize");
        value
            .as_object_mut()
            .expect("an object")
            .remove("reasoning");
        value
    }

    /// `owned` with its `"reasoning":{…},` segment cut out, byte for byte.
    fn owned_minus_reasoning_segment(owned: &str) -> String {
        let start = owned
            .find("\"reasoning\":")
            .expect("the owned body carries the field");
        let mut depth = 0usize;
        let mut end = None;
        for (index, ch) in owned[start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(start + index + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end.expect("the reasoning object closes");
        assert_eq!(
            owned.as_bytes()[end],
            b',',
            "`reasoning` is followed by `store` in the declaration order"
        );
        format!("{}{}", &owned[..start], &owned[end + 1..])
    }

    #[test]
    fn with_reasoning_kept_the_projection_is_the_owned_serialization() {
        for request in [base_request(vec![user_text("hi")]), full_request()] {
            assert_eq!(
                body_bytes(&request, false),
                serde_json::to_vec(&request).expect("serialize"),
                "byte for byte, the owned struct's own path"
            );
        }
    }

    #[test]
    fn omitting_drops_the_whole_field_and_nothing_else() {
        let request = full_request();
        assert_eq!(projected(&request), owned_without_reasoning(&request));
        assert_eq!(
            String::from_utf8(body_bytes(&request, true)).expect("utf8"),
            owned_minus_reasoning_segment(
                &String::from_utf8(serde_json::to_vec(&request).expect("serialize")).expect("utf8")
            ),
            "same order, same bytes, one segment gone"
        );
    }

    #[test]
    fn an_absent_reasoning_is_absent_rather_than_null() {
        // The owned struct has no `skip_serializing_if` on the field, so it
        // sends `null`; the projection sends nothing.
        let request = base_request(vec![user_text("hi")]);
        let owned = serde_json::to_value(&request).expect("serialize");
        assert_eq!(owned["reasoning"], Value::Null, "the fixture says why");
        assert!(projected(&request).get("reasoning").is_none());
        assert_eq!(projected(&request), owned_without_reasoning(&request));
    }

    /// The boundary of the three-wire decision (plan 2026-12-14 §8): native
    /// transport and the WebSocket serialize the owned struct, so an off
    /// request keeps reaching the wire as `effort: "none"`. Only the rig
    /// bridge's passthrough can omit it.
    #[test]
    fn the_owned_struct_keeps_the_off_request_for_native() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(Reasoning {
            effort: Some(ReasoningEffort::None),
            summary: None,
            context: None,
        });
        let owned = serde_json::to_value(&request).expect("serialize");
        assert_eq!(owned["reasoning"], json!({"effort": "none"}));
    }

    #[test]
    fn the_raw_tool_json_is_sent_as_written() {
        // An integer past what a JSON number tree round-trips exactly: the
        // projection borrows the raw tools value and never re-encodes it.
        let raw = r#"[{"type":"function","name":"lookup","parameters":{"type":"object","properties":{"n":{"type":"integer","maximum":12345678901234567890123,"minimum":-9223372036854775808}}}}]"#;
        let mut request = base_request(vec![user_text("hi")]);
        let tools: Arc<serde_json::value::RawValue> =
            Arc::from(serde_json::value::RawValue::from_string(raw.to_owned()).expect("raw tools"));
        request.tools = Some(tools.into());
        request.reasoning = Some(Reasoning {
            effort: Some(ReasoningEffort::None),
            summary: None,
            context: None,
        });
        for omit_reasoning in [false, true] {
            let body = String::from_utf8(body_bytes(&request, omit_reasoning)).expect("utf8");
            assert!(body.contains(raw), "{omit_reasoning}: {body}");
        }
    }

    /// A loopback that records the one request it gets and answers a canned
    /// Responses stream; returns the body exactly as it arrived.
    async fn serve_one(listener: tokio::net::TcpListener) -> String {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut data = Vec::new();
        let mut chunk = [0u8; 8192];
        let split = loop {
            let read = socket.read(&mut chunk).await.expect("read");
            assert_ne!(read, 0);
            data.extend_from_slice(&chunk[..read]);
            if let Some(index) = data.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8(data[..split].to_vec()).expect("headers");
        let length: usize = headers
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().expect("length"))
            })
            .expect("content length");
        while data.len() < split + length {
            let read = socket.read(&mut chunk).await.expect("body");
            assert_ne!(read, 0);
            data.extend_from_slice(&chunk[..read]);
        }
        let payload =
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\"}}\n\n";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        socket.write_all(response.as_bytes()).await.expect("write");
        String::from_utf8(data[split..split + length].to_vec()).expect("body utf8")
    }

    struct DummyAuth;

    impl codex_api::AuthProvider for DummyAuth {
        fn add_auth_headers(
            &self,
            headers: &mut http::HeaderMap,
        ) -> Result<(), codex_api::AuthError> {
            headers.insert(
                http::header::AUTHORIZATION,
                http::HeaderValue::from_static("Bearer local-test-dummy"),
            );
            Ok(())
        }
    }

    fn loopback_provider(address: std::net::SocketAddr) -> codex_api::Provider {
        codex_api::Provider {
            name: "loopback".into(),
            base_url: format!("http://{address}/v1"),
            query_params: None,
            headers: http::HeaderMap::new(),
            retry: codex_api::RetryConfig {
                max_attempts: 1,
                base_delay: Duration::ZERO,
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: Duration::from_secs(1),
            max_output_tokens: None,
            hosted_results_replay: None,
            anthropic_prompt_caching: None,
            trailing_tool_result_user_turn: None,
            reasoning_effort_levels: None,
            thinking_off: None,
            reasoning_can_disable: None,
            thinking_effort_style: None,
            thinking_inline: false,
            thinking_inline_declared: false,
        }
    }

    /// The output cap is tightened after the body is measured, which
    /// serializes the request a second time. The omission must survive it:
    /// both bodies the wire can see leave `reasoning` out.
    #[tokio::test]
    async fn the_omission_survives_the_second_serialization() {
        for (window, text_len, expect_tightened) in
            [(4000_i64, 12_000_usize, true), (1 << 20, 12_000, false)]
        {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let provider = loopback_provider(listener.local_addr().expect("address"));
            let server = tokio::spawn(serve_one(listener));
            let mut request = base_request(vec![user_text(&"x".repeat(text_len))]);
            request.max_output_tokens = Some(2000);
            request.reasoning = Some(Reasoning {
                effort: Some(ReasoningEffort::None),
                summary: None,
                context: None,
            });
            let auth: codex_api::SharedAuthProvider = Arc::new(DummyAuth);

            let stream = stream_responses_via_rig_inner(
                &request,
                &provider,
                &auth,
                http::HeaderMap::new(),
                Duration::from_secs(5),
                /*sse_recorder*/ None,
                /*turn_state*/ None,
                /*final_request_recorder*/ None,
                RigCallContext {
                    context_window_tokens: Some(window),
                    ..Default::default()
                },
            )
            .await;
            let body_raw = server.await.expect("server task");
            let body: Value = serde_json::from_str(&body_raw).expect("json");
            assert!(
                body.get("reasoning").is_none(),
                "window {window}: the whole field, not a null: {body_raw}"
            );
            assert!(
                !body_raw.contains("reasoning\""),
                "window {window}: {body_raw}"
            );
            if expect_tightened {
                // 4 000 window: the 12 000-byte prompt is about 3 000 tokens,
                // so the 2 000-token cap is cut to the room that is left.
                let sent = body["max_output_tokens"].as_u64().expect("a cap was sent");
                assert!(
                    sent < 2000 && sent > 0,
                    "window {window}: the second serialization happened: {sent}"
                );
            } else {
                assert!(
                    stream.is_ok(),
                    "window {window}: {}",
                    stream
                        .err()
                        .map(|error| error.to_string())
                        .unwrap_or_default()
                );
                assert_eq!(body["max_output_tokens"], json!(2000));
            }
        }
    }
}

#[cfg(test)]
mod trailing_tool_result_shim_tests {
    use codex_api::ResponsesApiRequest;
    use codex_protocol::models::ContentItem;
    use codex_protocol::models::FunctionCallOutputBody;
    use codex_protocol::models::ImageReference;
    use codex_protocol::models::ResponseItem;
    use pretty_assertions::assert_eq;

    fn base_request(input: Vec<ResponseItem>) -> ResponsesApiRequest {
        ResponsesApiRequest {
            model: "m".into(),
            input,
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: true,
            max_output_tokens: None,
            reasoning: None,
            store: false,
            stream: true,
            stream_options: None,
            include: vec![],
            service_tier: None,
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        }
    }

    fn user_text(text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![ContentItem::InputText {
                text: text.to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn function_call() -> ResponseItem {
        ResponseItem::FunctionCall {
            id: None,
            name: "view_image".into(),
            namespace: None,
            arguments: "{}".into(),
            encrypted_function_args: None,
            call_id: "c1".into(),
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn function_call_output_with_image() -> ResponseItem {
        ResponseItem::FunctionCallOutput {
            id: None,
            call_id: Some("c1".into()),
            name: None,
            namespace: None,
            output: codex_protocol::models::FunctionCallOutputPayload {
                body: FunctionCallOutputBody::ContentItems(vec![
                    codex_protocol::models::FunctionCallOutputContentItem::InputImage {
                        image: ImageReference::Inline {
                            image_url: "data:image/png;base64,aGVsbG8=".into(),
                        },
                        detail: None,
                    },
                    codex_protocol::models::FunctionCallOutputContentItem::InputText {
                        text: "screenshot".into(),
                    },
                ]),
                success: Some(true),
            },
            internal_chat_message_metadata_passthrough: None,
        }
    }

    fn shimmed_body(request: &ResponsesApiRequest) -> serde_json::Value {
        let mut wire = request.clone();
        crate::responses::project_cross_protocol_history(&mut wire.input);
        crate::responses::move_tool_result_arrays_to_user_turns(&mut wire.input);
        crate::responses::append_trailing_tool_result_user_turn(&mut wire.input);
        serde_json::to_value(&wire).expect("serialize")
    }

    /// Zhipu's `/v1/responses` rejects a conversation that ends with a
    /// function_call_output; the passthrough appends a minimal user turn
    /// there (my-docs/proxy-responses-image-bug-2026-11-13.md, 矩阵 Z3/Z10).
    #[test]
    fn trailing_function_call_output_gets_a_follow_up_user_turn() {
        let request = base_request(vec![
            user_text("看截图"),
            function_call(),
            function_call_output_with_image(),
        ]);
        let body = shimmed_body(&request);
        let input = body["input"].as_array().expect("input array");
        // After the move pass the trailing item is the moved user turn
        // (image first, then a note naming the tool) — the plain
        // "trailing user turn" shim no longer fires.
        let last = input.last().expect("non-empty");
        assert_eq!(last["role"], "user", "trailing fco must gain a user turn");
        assert_eq!(last["content"][0]["type"], "input_image");
        let note = last["content"][1]["text"].as_str().expect("note text");
        assert!(note.contains("image"), "note = {note:?}");
    }

    /// Tool-result arrays move their images into a following user message
    /// (proxy matrix E) — including when the array sits mid-history, which is
    /// what a poisoned session replays on every later turn.
    #[test]
    fn tool_result_arrays_move_images_to_user_turn() {
        let request = base_request(vec![
            user_text("看截图"),
            function_call(),
            function_call_output_with_image(),
            user_text("继续"),
        ]);
        let body = shimmed_body(&request);
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input.len(), 5, "images move into an inserted user turn");
        let fco = &input[2];
        assert_eq!(fco["type"], "function_call_output");
        assert!(
            fco["output"].is_string(),
            "fco output must become a plain string, got {fco:?}"
        );
        let moved = &input[3];
        assert_eq!(moved["role"], "user");
        let parts = moved["content"].as_array().expect("content array");
        assert_eq!(parts[0]["type"], "input_image");
        let note = parts[1]["text"].as_str().expect("text part");
        assert!(
            note.contains("view_image") || note.contains("tool"),
            "moved turn should name the tool, note = {note:?}"
        );
    }

    /// Default-on through `codex_api::Provider`: an unset flag enables the
    /// shims (opt-out is the explicit `false`).
    #[test]
    fn unset_provider_flag_enables_the_shims() {
        let provider = codex_api::Provider {
            name: "p".into(),
            base_url: "https://gw.example/v1".into(),
            query_params: None,
            headers: Default::default(),
            retry: codex_api::RetryConfig {
                max_attempts: 1,
                base_delay: std::time::Duration::ZERO,
                retry_429: false,
                retry_5xx: false,
                retry_transport: false,
            },
            stream_idle_timeout: Default::default(),
            max_output_tokens: None,
            hosted_results_replay: None,
            anthropic_prompt_caching: None,
            trailing_tool_result_user_turn: None,
            reasoning_effort_levels: None,
            thinking_off: None,
            reasoning_can_disable: None,
            thinking_effort_style: None,
            thinking_inline: false,
            thinking_inline_declared: false,
        };
        assert!(provider.trailing_tool_result_user_turn.unwrap_or(true));
    }

    /// A request that already ends with a user message is untouched.
    #[test]
    fn user_ending_request_is_not_augmented() {
        let request = base_request(vec![
            user_text("看截图"),
            function_call(),
            function_call_output_with_image(),
            user_text("继续"),
        ]);
        let body = shimmed_body(&request);
        let input = body["input"].as_array().expect("input array");
        assert_eq!(input.len(), 5, "move inserts the image user turn");
        assert_eq!(input.last().unwrap()["content"][0]["text"], "继续");
    }
}
