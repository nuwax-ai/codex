//! Regression coverage for retry advice carried by failed Responses events.

use super::process_responses_event;
use super::process_responses_event_all;
use super::spawn_response_stream;
use crate::api_bridge::map_api_error;
use crate::common::ResponseEvent;
use bytes::Bytes;
use codex_client::StreamResponse;
use codex_http_client::RetryAfter;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::CodexErrorInfo;
use futures::StreamExt;
use futures::stream;
use http::HeaderMap;
use http::StatusCode;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::time::Duration;

#[test]
fn audio_validation_codes_map_to_non_retryable_audio_input_errors_on_all_transports() {
    for code in [
        "audio_too_large",
        "audio_too_short",
        "invalid_audio",
        "invalid_audio_data",
        "invalid_audio_format",
        "missing_audio_sample_rate",
    ] {
        let detail = json!({"code": code, "message": "Invalid recording."});
        let http_error = map_api_error(crate::error::ApiError::Transport(
            crate::TransportError::Http {
                status: StatusCode::BAD_REQUEST,
                url: None,
                headers: None,
                body: Some(json!({"error": detail}).to_string()),
                retry_after: None,
            },
        ));
        let mut errors = vec![http_error];
        for failure in [
            json!({"type": "error", "error": detail}),
            json!({"type": "response.failed", "response": {"error": detail}}),
        ] {
            let event = serde_json::from_value(failure).unwrap();
            errors.push(map_api_error(
                process_responses_event(event).unwrap_err().into_api_error(),
            ));
        }
        for error in errors {
            assert_eq!(error.retry_delay(/*retry_count*/ 1), None);
            assert!(matches!(
                error.details(),
                codex_protocol::error::CodexErrorDetails::InvalidAudioInput { .. }
            ));
            assert_eq!(error.to_string(), "Invalid recording.");
        }
    }
}

/// Only the explicit policy capacity code changes overload attribution.
#[tokio::test(start_paused = true)]
async fn policy_capacity_classification_preserves_overload_retry_behavior() {
    for (code, error_type, expected) in [
        (
            "policy_capacity_unavailable",
            None,
            CodexErrorInfo::PolicyCapacityUnavailable,
        ),
        (
            "server_is_overloaded",
            Some("policy_error"),
            CodexErrorInfo::ServerOverloaded,
        ),
        (
            "server_is_overloaded",
            None,
            CodexErrorInfo::ServerOverloaded,
        ),
    ] {
        for retry_after in [Some("3"), None] {
            let event = serde_json::from_value(json!({
                "type": "response.failed",
                "response": {"error": {
                    "type": error_type,
                    "code": code,
                    "headers": {"Retry-After": retry_after},
                }},
            }))
            .unwrap();
            let error = map_api_error(process_responses_event(event).unwrap_err().into_api_error());
            assert_eq!(
                (
                    error.to_codex_protocol_error(),
                    error.retry_delay(/*retry_count*/ 1),
                    error.to_string()
                ),
                (
                    expected.clone(),
                    retry_after.map(|_| Duration::from_secs(3)),
                    if expected == CodexErrorInfo::PolicyCapacityUnavailable {
                        "Policy-restricted capacity is unavailable. Please try again later."
                    } else {
                        "Selected model is at capacity. Please try a different model."
                    }
                    .to_string()
                )
            );
        }
    }
}

/// Flex failures remain terminal even with retry headers and a later completed event.
#[tokio::test(start_paused = true)]
async fn flex_failure_with_retry_header_ends_stream_immediately() {
    let error = json!({
        "code": "flex_unavailable",
        "plan_type": 42,
        "headers": {"retry-after": "300"}
    });
    for failure in [
        json!({"type": "error", "error": error}),
        json!({"type": "response.failed", "response": {"error": error}}),
    ] {
        let completed = json!({"type": "response.completed", "response": {"id": "later"}});
        let bytes = stream::iter([Ok(Bytes::from(format!(
            "data: {failure}\n\ndata: {completed}\n\n"
        )))])
        .chain(stream::pending());
        let mut stream = spawn_response_stream(
            StreamResponse {
                status: StatusCode::OK,
                headers: HeaderMap::new(),
                bytes: Box::pin(bytes),
            },
            Duration::from_secs(60),
            /*telemetry*/ None,
            /*turn_state*/ None,
        );
        let error = loop {
            match stream.next().await {
                Some(Ok(ResponseEvent::RateLimits(_))) => {}
                Some(Err(error)) => break map_api_error(error),
                event => panic!("expected a Flex error, got {event:?}"),
            }
        };
        assert_eq!(
            (
                error.to_codex_protocol_error(),
                error.retry_delay(/*retry_count*/ 1)
            ),
            (CodexErrorInfo::FlexUnavailable, None)
        );
        assert!(stream.next().await.is_none());
    }
}

#[test]
fn statusless_model_errors_have_no_http_status() {
    let error = json!({"code": "model_not_found"});
    for event in [
        json!({"type": "error", "error": error}),
        json!({"type": "response.failed", "response": {"error": error}}),
    ] {
        let event = serde_json::from_value(event).unwrap();
        let error = map_api_error(process_responses_event(event).unwrap_err().into_api_error());
        assert_eq!(
            (
                error.to_codex_protocol_error(),
                error.http_status_code_value()
            ),
            (CodexErrorInfo::ModelNotFound, None)
        );
    }
}

/// Error headers beat rate-limit message advice; invalid ones fall back.
#[tokio::test(start_paused = true)]
async fn rate_limit_plaintext_loses_to_valid_error_header() {
    for code in ["rate_limit_exceeded", "slow_down"] {
        for (error_header, expected_seconds) in [
            (Some("2"), 2),
            (Some("0"), 0),
            (Some("Wed, 21 Oct 2015 07:28:00 GMT"), 0),
            (Some("bad"), 35),
            (None, 35),
        ] {
            let event = serde_json::from_value(json!({
                "type": "response.failed",
                "response": {
                    "error": {
                        "code": code,
                        "message": "Try again in 35 seconds.",
                        "headers": {"Retry-After": error_header}
                    }
                }
            }))
            .unwrap();
            let error = map_api_error(process_responses_event(event).unwrap_err().into_api_error());
            assert_eq!(
                error.retry_after(),
                RetryAfter::from_delay(Duration::from_secs(expected_seconds))
            );
        }
    }
}

/// Retry advice uses the same HTTP value validation as other event headers.
#[tokio::test(start_paused = true)]
async fn streamed_retry_after_uses_http_header_validation() {
    for (error_headers, expected_seconds) in [
        (json!({"retry-after": "\n5\n"}), 12),
        (json!({"retry-after": "\t5\t"}), 5),
        (json!({"Retry-After": "5", "retry-after": "30"}), 30),
    ] {
        let event = serde_json::from_value(json!({
            "type": "response.failed",
            "response": {"error": {"code": "rate_limit_exceeded", "message": "Try again in 12 seconds.", "headers": error_headers}}
        }))
        .unwrap();
        let error = map_api_error(process_responses_event(event).unwrap_err().into_api_error());
        assert_eq!(
            error.retry_after(),
            RetryAfter::from_delay(Duration::from_secs(expected_seconds))
        );
    }
}

/// Event headers retain their deadlines for overload and generic failures.
#[tokio::test(start_paused = true)]
async fn retry_header_survives_other_failed_responses() {
    for (code, expected_code) in [
        ("server_is_overloaded", CodexErrorInfo::ServerOverloaded),
        ("unknown_failure", CodexErrorInfo::Other),
    ] {
        let event = serde_json::from_value(json!({
            "type": "response.failed",
            "response": {"error": {"code": code, "headers": {"retry-after": "7"}}},
        }))
        .unwrap();
        let error = map_api_error(process_responses_event(event).unwrap_err().into_api_error());
        assert_eq!(
            (
                error.to_codex_protocol_error(),
                error.retry_after(),
                error.retry_delay(/*retry_count*/ 1),
            ),
            (
                expected_code,
                RetryAfter::from_delay(Duration::from_secs(7)),
                Some(Duration::from_secs(7)),
            )
        );
    }
}

/// An event header cannot make a quota or policy failure retryable.
#[tokio::test(start_paused = true)]
async fn retry_header_does_not_override_terminal_errors() {
    for code in ["insufficient_quota", "cyber_policy", "bio_policy"] {
        let event = serde_json::from_value(json!({
            "type": "response.failed",
            "response": {"error": {"code": code, "headers": {"retry-after": "1"}}}
        }))
        .unwrap();
        let error = map_api_error(process_responses_event(event).unwrap_err().into_api_error());
        assert_eq!(error.retry_delay(/*retry_count*/ 1), None, "{code}");
    }
}

/// Fork (2026-12-17/18): a `max_output_tokens` terminal whose last item is a
/// tool call cut mid-arguments is a typed recovery signal on the native wire
/// too, followed by a completion that asks core for another step. The cut call
/// itself is never a confirmable item.
#[test]
fn native_cut_tool_call_on_output_cap_becomes_the_recoverable_invalid_call() {
    let event: serde_json::Value = json!({
        "type": "response.incomplete",
        "response": {
            "id": "resp_cut",
            "incomplete_details": {"reason": "max_output_tokens"},
            "usage": {"input_tokens": 4, "output_tokens": 64, "total_tokens": 68},
            "output": [
                {"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
                 "content": [{"type": "output_text", "text": "Let me write it."}]},
                {"type": "function_call", "id": "fc_1", "call_id": "call_cut", "name": "write",
                 "status": "in_progress", "arguments": "{\"path\":\"a.py\",\"content\":\"def "}
            ]
        }
    });
    let event = serde_json::from_value(event).unwrap();
    let events = process_responses_event_all(event).expect("recoverable");
    assert_eq!(events.len(), 2, "{events:?}");
    let ResponseEvent::OutputCapRecovery(crate::common::OutputCapRecovery::TruncatedToolCalls {
        call_id,
        tool_names,
        error,
        response_id,
        reported_usage,
    }) = &events[0]
    else {
        panic!("a typed truncated-call recovery leads: {:?}", events[0]);
    };
    assert_eq!(call_id, "call_cut");
    assert_eq!(tool_names, &vec!["write".to_string()]);
    assert!(error.contains("truncated after 30 bytes"));
    assert!(
        error.contains("Do not resend the whole file"),
        "the recovery error must steer away from another whole-file write: {error}"
    );
    assert_eq!(response_id.as_deref(), Some("resp_cut"));
    assert!(reported_usage.is_some());
    let ResponseEvent::Completed {
        response_id,
        token_usage,
        end_turn,
        ..
    } = &events[1]
    else {
        panic!("a completion follows: {:?}", events[1]);
    };
    assert_eq!(response_id, "resp_cut");
    assert_eq!(*end_turn, Some(false));
    assert_eq!(
        token_usage.as_ref().map(|usage| usage.output_tokens),
        Some(64)
    );
}

#[test]
fn native_cut_text_on_output_cap_signals_continuation_with_the_partial_text() {
    let event: serde_json::Value = json!({
        "type": "response.incomplete",
        "response": {
            "id": "resp_text",
            "incomplete_details": {"reason": "max_output_tokens"},
            "usage": {"input_tokens": 2, "output_tokens": 32, "total_tokens": 34},
            "output": [
                {"type": "message", "id": "msg_1", "role": "assistant", "status": "incomplete",
                 "content": [{"type": "output_text", "text": "The first half,"}]}
            ]
        }
    });
    let event = serde_json::from_value(event).unwrap();
    let events = process_responses_event_all(event).expect("recoverable");
    assert_eq!(events.len(), 3, "{events:?}");
    let ResponseEvent::OutputCapRecovery(crate::common::OutputCapRecovery::TextContinuation {
        response_id,
        reported_usage,
    }) = &events[0]
    else {
        panic!("the typed text recovery leads: {:?}", events[0]);
    };
    assert_eq!(response_id.as_deref(), Some("resp_text"));
    assert!(reported_usage.is_some());
    let ResponseEvent::OutputItemDone(ResponseItem::Message {
        id, role, content, ..
    }) = &events[1]
    else {
        panic!("the text follows: {:?}", events[1]);
    };
    assert_eq!(role, "assistant");
    assert_eq!(id.as_ref().map(|id| id.as_str()), Some("msg_1"));
    assert!(
        matches!(content.first(), Some(codex_protocol::models::ContentItem::OutputText { text, .. })
        if text == "The first half,")
    );
    assert!(matches!(
        &events[2],
        ResponseEvent::Completed {
            end_turn: Some(false),
            ..
        }
    ));
}

#[test]
fn incomplete_output_item_done_is_not_a_confirmed_item() {
    let frame: super::ResponsesStreamEvent = serde_json::from_value(json!({
        "type": "response.output_item.done",
        "output_index": 0,
        "item": {
            "type": "function_call",
            "id": "fc_cut",
            "call_id": "call_cut",
            "name": "shell",
            "status": "incomplete",
            "arguments": "{\"command\":[\"ech"
        }
    }))
    .unwrap();
    let events = process_responses_event_all(frame).expect("valid item frame");
    assert_eq!(events.len(), 1);
    let ResponseEvent::OutputItemIncomplete(ResponseItem::FunctionCall {
        call_id, status, ..
    }) = &events[0]
    else {
        panic!(
            "an incomplete item must not be confirmed as Done: {:?}",
            events[0]
        );
    };
    assert_eq!(call_id, "call_cut");
    assert_eq!(status.as_deref(), Some("incomplete"));
}

#[test]
fn unfinished_tool_output_item_done_is_not_confirmed_while_missing_status_stays_compatible() {
    for (kind, fields) in [
        (
            "function_call",
            json!({"call_id": "call_cut", "name": "shell", "arguments": "{\"command\":[\"ech"}),
        ),
        (
            "custom_tool_call",
            json!({"call_id": "call_cut", "name": "apply_patch", "input": "*** Begin Patch"}),
        ),
        (
            "local_shell_call",
            json!({"call_id": "call_cut", "action": {"type": "exec", "command": ["echo"]}}),
        ),
        (
            "tool_search_call",
            json!({"call_id": "call_cut", "execution": "client", "arguments": {"query": "deferred tools"}}),
        ),
    ] {
        let mut item = json!({"type": kind, "id": "item_cut", "status": "in_progress"});
        item.as_object_mut()
            .expect("item object")
            .extend(fields.as_object().expect("fields object").clone());
        let frame: super::ResponsesStreamEvent = serde_json::from_value(json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": item,
        }))
        .unwrap();
        let events = process_responses_event_all(frame).expect("valid item frame");
        assert!(
            matches!(events.as_slice(), [ResponseEvent::OutputItemIncomplete(_)]),
            "an in_progress {kind} Done must not be confirmed: {events:?}"
        );

        // LocalShellCall's status is a required enum (no absent-status
        // compatibility case); function/custom tool calls keep the old
        // missing-status behavior.
        let statuses: &[Option<&str>] = if kind == "local_shell_call" {
            &[Some("completed")]
        } else {
            &[None, Some("completed")]
        };
        for status in statuses.iter().copied() {
            let mut item = json!({"type": kind, "id": "item_ok"});
            item.as_object_mut()
                .expect("item object")
                .extend(fields.as_object().expect("fields object").clone());
            if let Some(status) = status {
                item["status"] = json!(status);
            }
            let frame: super::ResponsesStreamEvent = serde_json::from_value(json!({
                "type": "response.output_item.done",
                "output_index": 0,
                "item": item,
            }))
            .unwrap();
            let events = process_responses_event_all(frame).expect("valid item frame");
            assert!(
                matches!(events.as_slice(), [ResponseEvent::OutputItemDone(_)]),
                "a {kind} Done with status {status:?} stays compatible: {events:?}"
            );
        }
    }
}

#[test]
fn native_output_cap_without_a_recoverable_item_stays_the_cap_error() {
    for output in [
        json!([]),
        json!([{"type": "reasoning", "id": "rs_1", "status": "incomplete", "summary": []}]),
        json!([{"type": "function_call", "id": "fc_1", "call_id": "call_done", "name": "shell",
                 "status": "completed", "arguments": "{}"}]),
        json!([{"type": "message", "id": "msg_1", "role": "assistant", "status": "incomplete",
                 "content": [{"type": "output_text", "text": ""}]}]),
    ] {
        let event: serde_json::Value = json!({
            "type": "response.incomplete",
            "response": {"id": "resp_x", "incomplete_details": {"reason": "max_output_tokens"}, "output": output}
        });
        let event = serde_json::from_value(event).unwrap();
        let error = process_responses_event_all(event)
            .err()
            .expect("no recoverable item keeps the cap error")
            .into_api_error();
        assert!(
            matches!(&error, crate::error::ApiError::CapExhausted { message, .. }
                if message.contains("Output token limit reached")),
            "{error:?}"
        );
    }
}
