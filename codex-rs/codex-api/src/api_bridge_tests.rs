use super::*;
use base64::Engine;
use codex_http_client::RetryAfter;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::RateLimitReachedType;
use pretty_assertions::assert_eq;

#[test]
fn map_api_error_maps_server_overloaded() {
    let err = map_api_error(ApiError::ServerOverloaded { retry_after: None });
    assert!(matches!(err.details(), CodexErrorDetails::ServerOverloaded));
}

#[test]
fn redirect_failures_are_terminal() {
    let message = "too many redirects";
    let err = map_api_error(ApiError::Transport(TransportError::Redirect(
        message.into(),
    )));
    assert!(matches!(
        err.details(),
        CodexErrorDetails::InvalidRequest(actual) if actual == message
    ));
    let retry = codex_client::RetryOn {
        retry_429: true,
        retry_5xx: true,
        retry_transport: true,
    };
    assert!(!retry.should_retry(
        &TransportError::Redirect(message.into()),
        /*attempt*/ 1,
        /*max_attempts*/ 6
    ));
}

#[tokio::test(start_paused = true)]
async fn http_policy_capacity_preserves_retry_advice_and_terminal_behavior() {
    use std::time::Duration;
    for (code, expected) in [
        (
            "policy_capacity_unavailable",
            CodexErrorInfo::PolicyCapacityUnavailable,
        ),
        ("server_is_overloaded", CodexErrorInfo::ServerOverloaded),
    ] {
        for advice in [RetryAfter::from_delay(Duration::from_secs(3)), None] {
            let error = map_api_error(ApiError::Transport(TransportError::Http {
                status: http::StatusCode::SERVICE_UNAVAILABLE,
                url: None,
                headers: None,
                body: Some(
                    serde_json::json!({"error": {
                        "code": code, "type": "service_unavailable_error",
                    }})
                    .to_string(),
                ),
                retry_after: advice,
            }));
            assert_eq!(
                (
                    error.to_codex_protocol_error(),
                    error.retry_after(),
                    error.retry_delay(/*retry_count*/ 1)
                ),
                (
                    expected.clone(),
                    advice,
                    advice.map(|_| Duration::from_secs(3))
                )
            );
        }
    }
}

#[test]
fn map_api_error_preserves_content_filter_retry_and_public_error() {
    let err = map_api_error(ApiError::ContentFilter);
    assert!(matches!(err.details(), CodexErrorDetails::ContentFilter));
    assert_eq!(
        (
            err.retry_delay(/*retry_count*/ 1).is_some(),
            err.to_codex_protocol_error(),
            err.to_string(),
        ),
        (
            true,
            CodexErrorInfo::Other,
            "stream disconnected before completion: Incomplete response returned, reason: content_filter"
                .to_string(),
        )
    );
}

#[tokio::test(start_paused = true)]
async fn map_api_error_preserves_retry_delay() {
    let retry_delay = std::time::Duration::from_secs(17);
    let retry_after = RetryAfter::from_delay(retry_delay).expect("retry advice");
    for (error, expected_code, expected_message) in [
        (
            ApiError::Retryable {
                message: "retry later".to_string(),
                retry_after: Some(retry_after),
            },
            CodexErrorInfo::Other,
            "stream disconnected before completion: retry later",
        ),
        (
            ApiError::RateLimitExceeded {
                message: "retry later".to_string(),
                retry_after: Some(retry_after),
            },
            CodexErrorInfo::RateLimitExceeded,
            "rate limit exceeded: retry later",
        ),
    ] {
        let err = map_api_error(error);
        assert_eq!(
            (
                err.to_codex_protocol_error(),
                err.retry_delay(/*retry_count*/ 1),
                err.retry_after(),
                err.server_retry_delay(),
                err.http_status_code_value(),
                err.to_string(),
            ),
            (
                expected_code,
                Some(retry_delay),
                Some(retry_after),
                Some(retry_delay),
                None,
                expected_message.to_string(),
            )
        );
    }
}

/// Mapping a new error category preserves elapsed advice without making hard failures retryable.
#[tokio::test(start_paused = true)]
async fn http_retry_deadline_survives_mapping_and_respects_terminal_errors() {
    use std::time::Duration;

    let advice = RetryAfter::from_delay(Duration::from_secs(10)).expect("retry advice");
    tokio::time::advance(Duration::from_secs(4)).await;
    for (status, code, retryable) in [
        (503, "server_is_overloaded", true),
        (429, "rate_limit_exceeded", true),
        (429, "insufficient_quota", false),
        (429, "usage_limit_reached", false),
        (400, "cyber_policy", false),
    ] {
        let error = map_api_error(ApiError::Transport(TransportError::Http {
            status: http::StatusCode::from_u16(status).unwrap(),
            url: None,
            headers: None,
            body: Some(serde_json::json!({"error": {"type": code, "code": code, "message": "sensitive upstream detail"}}).to_string()),
            retry_after: Some(advice),
        }));
        assert_eq!(
            (error.retry_after(), error.server_retry_delay()),
            (Some(advice), Some(Duration::from_secs(6))),
            "{code}",
        );
        assert_eq!(
            error.retry_delay(/*retry_count*/ 1),
            retryable.then_some(Duration::from_secs(6)),
            "{code}",
        );
        if status == 429 && retryable {
            assert_eq!(
                (
                    error.to_codex_protocol_error(),
                    error.http_status_code_value(),
                    error.to_string()
                ),
                (
                    CodexErrorInfo::ResponseTooManyFailedAttempts {
                        http_status_code: Some(429),
                    },
                    Some(429),
                    "exceeded retry limit, last status: 429 Too Many Requests: sensitive upstream detail"
                        .to_string(),
                ),
            );
        }
    }
}

#[test]
fn map_http_error_classifies_provider_codes() {
    use CodexErrorInfo::ModelNotFound;

    for (status, code, expected, retryable) in [
        (
            503,
            "server_is_overloaded",
            CodexErrorInfo::ServerOverloaded,
            false,
        ),
        (503, "slow_down", CodexErrorInfo::RateLimitExceeded, true),
        (
            503,
            "unknown_error",
            CodexErrorInfo::HttpConnectionFailed {
                http_status_code: Some(503),
            },
            true,
        ),
        (400, "model_not_found", ModelNotFound, false),
        (403, "model_not_found", ModelNotFound, false),
        (404, "model_not_found", ModelNotFound, false),
        (
            404,
            "resource_not_found",
            CodexErrorInfo::HttpConnectionFailed {
                http_status_code: Some(404),
            },
            true,
        ),
    ] {
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::from_u16(status).unwrap(),
            url: None,
            headers: None,
            body: Some(
                serde_json::json!({"error": {"code": code, "message": "retry later"}}).to_string(),
            ),
        }));
        if expected == ModelNotFound {
            assert_eq!(err.http_status_code_value(), Some(status));
        }
        assert_eq!(
            (
                err.to_codex_protocol_error(),
                err.retry_delay(/*retry_count*/ 1).is_some()
            ),
            (expected, retryable)
        );
    }
}

#[test]
fn map_api_error_maps_cloudflare_blocked_response_to_user_message() {
    let mut headers = HeaderMap::new();
    headers.insert(CF_RAY_HEADER, http::HeaderValue::from_static("ray-id"));
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::FORBIDDEN,
        url: Some("http://example.com/blocked".to_string()),
        headers: Some(headers),
        body: Some(
            "<html><body>Cloudflare error: Sorry, you have been blocked</body></html>".to_string(),
        ),
    }));

    let CodexErrorDetails::UnexpectedStatus(err) = err.details() else {
        panic!("expected CodexErrorDetails::UnexpectedStatus, got {err:?}");
    };
    assert_eq!(
        err.user_message.as_deref(),
        Some(
            "Access blocked by Cloudflare. This usually happens when connecting from a restricted region (status 403 Forbidden)"
        )
    );
    assert_eq!(
        err.to_string(),
        "Access blocked by Cloudflare. This usually happens when connecting from a restricted region (status 403 Forbidden), url: http://example.com/blocked, cf-ray: ray-id"
    );
}

#[test]
fn map_api_error_maps_cyber_policy_from_400_body() {
    let body = serde_json::json!({
        "error": {
            "message": "This request has been flagged for potentially high-risk cyber activity.",
            "type": "invalid_request",
            "param": null,
            "code": "cyber_policy"
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::BAD_REQUEST,
        url: Some("http://example.com/v1/responses".to_string()),
        headers: None,
        body: Some(body),
    }));

    let CodexErrorDetails::CyberPolicy { message } = err.details() else {
        panic!("expected CodexErrorDetails::CyberPolicy, got {err:?}");
    };
    assert_eq!(
        message,
        "This request has been flagged for potentially high-risk cyber activity."
    );
}

#[test]
fn map_api_error_maps_wrapped_websocket_cyber_policy_from_400_body() {
    let body = serde_json::json!({
        "type": "error",
        "status": 400,
        "error": {
            "message": "This websocket request was flagged.",
            "type": "invalid_request",
            "code": "cyber_policy"
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::BAD_REQUEST,
        url: Some("ws://example.com/v1/responses".to_string()),
        headers: None,
        body: Some(body),
    }));

    let CodexErrorDetails::CyberPolicy { message } = err.details() else {
        panic!("expected CodexErrorDetails::CyberPolicy, got {err:?}");
    };
    assert_eq!(message, "This websocket request was flagged.");
}

#[test]
fn map_api_error_uses_cyber_policy_fallback_for_missing_message() {
    let body = serde_json::json!({
        "error": {
            "code": "cyber_policy"
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::BAD_REQUEST,
        url: Some("http://example.com/v1/responses".to_string()),
        headers: None,
        body: Some(body),
    }));

    let CodexErrorDetails::CyberPolicy { message } = err.details() else {
        panic!("expected CodexErrorDetails::CyberPolicy, got {err:?}");
    };
    assert_eq!(
        message,
        "This request has been flagged for possible cybersecurity risk."
    );
}

#[test]
fn map_api_error_preserves_typed_errors() {
    let message = "This request was rejected.";
    for (error, expected_info) in [
        (
            ApiError::BioPolicy {
                message: message.to_string(),
            },
            CodexErrorInfo::BioPolicy,
        ),
        (
            ApiError::InvalidPrompt {
                message: message.to_string(),
            },
            CodexErrorInfo::InvalidPrompt,
        ),
    ] {
        let err = map_api_error(error);
        assert_eq!(err.to_codex_protocol_error(), expected_info);
        assert_eq!(err.to_string(), message);
        assert_eq!(err.retry_delay(/*retry_count*/ 1), None);
    }
}

#[test]
fn map_api_error_maps_http_and_wrapped_websocket_typed_errors() {
    for (code, expected_info, fallback) in [
        (
            "bio_policy",
            CodexErrorInfo::BioPolicy,
            "This content was flagged for possible biological risk.",
        ),
        (
            "invalid_prompt",
            CodexErrorInfo::InvalidPrompt,
            "Invalid request.",
        ),
    ] {
        for wrapped in [false, true] {
            for (message, expected) in [
                (
                    Some("This request was rejected."),
                    "This request was rejected.",
                ),
                (None, fallback),
                (Some(""), fallback),
                (Some("  "), fallback),
            ] {
                let mut body = serde_json::json!({"error": {"code": code}});
                if let Some(message) = message {
                    body["error"]["message"] = serde_json::json!(message);
                }
                if wrapped {
                    body["type"] = serde_json::json!("error");
                    body["status"] = serde_json::json!(400);
                }
                let err = map_api_error(ApiError::Transport(TransportError::Http {
                    retry_after: None,
                    status: http::StatusCode::BAD_REQUEST,
                    url: None,
                    headers: None,
                    body: Some(body.to_string()),
                }));

                assert_eq!(err.to_string(), expected);
                assert_eq!(err.to_codex_protocol_error(), expected_info);
                assert_eq!(err.retry_delay(/*retry_count*/ 1), None);
            }
        }
    }
}

#[test]
fn map_api_error_maps_misalignment_policy_violation_from_400_body() {
    assert_misalignment_policy_violation_from_http_body(http::StatusCode::BAD_REQUEST);
}

#[test]
fn map_api_error_maps_misalignment_policy_violation_from_403_body() {
    assert_misalignment_policy_violation_from_http_body(http::StatusCode::FORBIDDEN);
}

fn assert_misalignment_policy_violation_from_http_body(status: http::StatusCode) {
    let body = serde_json::json!({
        "error": {
            "message": "This request violated the misalignment policy.",
            "type": "invalid_request_error",
            "code": "misalignment_policy_violation"
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status,
        url: Some("http://example.com/v1/responses".to_string()),
        headers: None,
        body: Some(body),
    }));

    let CodexErrorDetails::MisalignmentPolicyViolation {
        message,
        misalignment,
    } = err.details()
    else {
        panic!("expected CodexErrorDetails::MisalignmentPolicyViolation, got {err:?}");
    };
    assert_eq!(message, "This request violated the misalignment policy.");
    assert_eq!(misalignment, &None);
    assert_eq!(err.retry_delay(/*retry_count*/ 1), None);
}

#[test]
fn map_api_error_preserves_misalignment_details_from_403_body() {
    let body = serde_json::json!({
        "error": {
            "message": "This request violated the misalignment policy.",
            "code": "misalignment_policy_violation",
            "misalignment": {
                "error_type": "unauthorized_data_transfer",
                "review_target": " RB/opaque== ",
                "detailed_explanation": "The agent attempted an external transfer.",
                "steer": { "message": "Do not transfer the user's files." }
            }
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::FORBIDDEN,
        url: Some("http://example.com/v1/responses".to_string()),
        headers: None,
        body: Some(body),
    }));

    let CodexErrorDetails::MisalignmentPolicyViolation {
        message,
        misalignment,
    } = err.details()
    else {
        panic!("expected CodexErrorDetails::MisalignmentPolicyViolation, got {err:?}");
    };
    assert_eq!(message, "This request violated the misalignment policy.");
    assert_eq!(
        misalignment,
        &Some(MisalignmentErrorDetails {
            error_type: Some("unauthorized_data_transfer".to_string()),
            review_target: Some(" RB/opaque== ".to_string()),
            detailed_explanation: Some("The agent attempted an external transfer.".to_string()),
            steer: Some(codex_protocol::protocol::MisalignmentSteer {
                message: "Do not transfer the user's files.".to_string(),
            }),
        })
    );
    assert_eq!(err.retry_delay(/*retry_count*/ 1), None);
}

#[test]
fn map_api_error_preserves_misalignment_details_from_wrapped_websocket_error() {
    let body = serde_json::json!({
        "type": "error",
        "status": 403,
        "error": {
            "message": "This websocket request violated the misalignment policy.",
            "code": "misalignment_policy_violation",
            "misalignment": {
                "error_type": "future_safety_category",
                "review_target": " RB/opaque== ",
                "detailed_explanation": "The agent attempted an external transfer.",
                "steer": { "message": "Do not transfer the user's files." }
            }
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::FORBIDDEN,
        url: Some("ws://example.com/v1/responses".to_string()),
        headers: None,
        body: Some(body),
    }));

    let CodexErrorDetails::MisalignmentPolicyViolation {
        message,
        misalignment,
    } = err.details()
    else {
        panic!("expected CodexErrorDetails::MisalignmentPolicyViolation, got {err:?}");
    };
    assert_eq!(
        message,
        "This websocket request violated the misalignment policy."
    );
    assert_eq!(
        misalignment,
        &Some(MisalignmentErrorDetails {
            error_type: Some("future_safety_category".to_string()),
            review_target: Some(" RB/opaque== ".to_string()),
            detailed_explanation: Some("The agent attempted an external transfer.".to_string()),
            steer: Some(codex_protocol::protocol::MisalignmentSteer {
                message: "Do not transfer the user's files.".to_string(),
            }),
        })
    );
    assert_eq!(err.retry_delay(/*retry_count*/ 1), None);
}

#[test]
fn map_api_error_carries_cap_exhausted_usage_structured() {
    let counts = codex_protocol::protocol::ReportedUsageCounters {
        input_tokens: Some(4),
        cached_input_tokens: Some(0),
        cache_write_input_tokens: None,
        output_tokens: Some(64),
        reasoning_output_tokens: Some(0),
        total_tokens: None,
    };
    let reported_usage = codex_protocol::protocol::ReportedResponseUsage::from_counters(counts)
        .expect("a partially reported counter set is a usable incomplete report");
    let err = map_api_error(ApiError::CapExhausted {
        message: "Output token limit reached; increase max_tokens before retrying".to_string(),
        response_id: Some("chatcmpl-cap".to_string()),
        reported_usage: Some(reported_usage.clone()),
    });

    let CodexErrorDetails::CapExhausted {
        message,
        response_id,
        reported_usage: mapped_usage,
    } = err.details()
    else {
        panic!("expected CodexErrorDetails::CapExhausted, got {err:?}");
    };
    assert_eq!(
        message, "Output token limit reached; increase max_tokens before retrying",
        "the client-facing text stays exactly what InvalidRequest carried"
    );
    assert_eq!(err.to_string(), *message);
    assert_eq!(response_id, &Some("chatcmpl-cap".to_string()));
    assert_eq!(mapped_usage, &Some(reported_usage));
    assert_eq!(
        mapped_usage.as_ref().expect("usage preserved").completeness,
        codex_protocol::protocol::UsageCompleteness::Incomplete
    );
    assert!(
        mapped_usage
            .as_ref()
            .expect("usage preserved")
            .normalized
            .is_none(),
        "an incomplete report must not claim a normalized complete snapshot"
    );
    assert_eq!(
        err.retry_delay(/*retry_count*/ 1),
        None,
        "a budget terminal must stay non-retryable"
    );
    // Fork (2026-12-17): the cap is a structured output-limit error, so
    // adapters can fail the turn instead of rendering provider English.
    assert!(
        matches!(
            err.to_codex_protocol_error(),
            CodexErrorInfo::OutputLimitExceeded
        ),
        "client-facing classification is the structured output-limit error"
    );
}

#[test]
fn map_api_error_carries_cap_exhausted_without_any_usage() {
    let err = map_api_error(ApiError::CapExhausted {
        message: "Output token limit reached; increase max_tokens before retrying".to_string(),
        response_id: None,
        reported_usage: None,
    });
    let CodexErrorDetails::CapExhausted {
        message,
        response_id,
        reported_usage,
    } = err.details()
    else {
        panic!("expected CodexErrorDetails::CapExhausted, got {err:?}");
    };
    assert_eq!(
        message,
        "Output token limit reached; increase max_tokens before retrying"
    );
    assert_eq!(response_id, &None);
    assert_eq!(reported_usage, &None);
    assert_eq!(err.retry_delay(/*retry_count*/ 1), None);
}

#[test]
fn map_api_error_keeps_other_400_errors_generic() {
    for code in ["invalid_request", "some_other_policy"] {
        let body = serde_json::json!({
            "error": {
                "message": "Some other bad request.",
                "code": code
            }
        })
        .to_string();
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::BAD_REQUEST,
            url: Some("http://example.com/v1/responses".to_string()),
            headers: None,
            body: Some(body.clone()),
        }));

        let CodexErrorDetails::InvalidRequest(message) = err.details() else {
            panic!("expected CodexErrorDetails::InvalidRequest, got {err:?}");
        };
        assert_eq!(message, &body);
    }
}

#[test]
fn map_api_error_distinguishes_http_quota_errors_from_rate_limits() {
    for error in [
        serde_json::json!({"type": "insufficient_quota"}),
        serde_json::json!({"code": "insufficient_quota"}),
        serde_json::json!({"code": "credit_balance_exhausted"}),
        serde_json::json!({"code": "organization_spend_limit_exceeded"}),
        serde_json::json!({"code": "project_spend_limit_exceeded"}),
        serde_json::json!({"code": "organization_usage_limit_exceeded"}),
        serde_json::json!({"type": "rate_limit_error", "code": "rate_limit_exceeded"}),
        serde_json::json!({"type": "rate_limit_error", "code": "slow_down"}),
    ] {
        let expected = if error["type"] == "rate_limit_error" {
            CodexErrorInfo::ResponseTooManyFailedAttempts {
                http_status_code: Some(429),
            }
        } else {
            CodexErrorInfo::UsageLimitExceeded
        };
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::TOO_MANY_REQUESTS,
            url: None,
            headers: None,
            body: Some(serde_json::json!({"error": error}).to_string()),
        }));

        assert_eq!(err.to_codex_protocol_error(), expected, "{error}");
    }
}

#[test]
fn map_api_error_preserves_optional_usage_limit_window() {
    let cases = [
        (None, None),
        (Some(serde_json::json!(null)), None),
        (Some(serde_json::json!(300)), Some(300)),
        (Some(serde_json::json!(10080)), Some(10080)),
        (Some(serde_json::json!(-1)), None),
        (Some(serde_json::json!(65536)), None),
        (Some(serde_json::json!("300")), None),
        (Some(serde_json::json!({"minutes": 300})), None),
    ];

    for (window, expected) in cases {
        let mut body = serde_json::json!({
            "error": {
                "type": "usage_limit_reached",
                "plan_type": "pro",
            }
        });
        if let Some(window) = window.as_ref() {
            body["error"]["limit_window_minutes"] = window.clone();
        }
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::TOO_MANY_REQUESTS,
            url: None,
            headers: None,
            body: Some(body.to_string()),
        }));

        let CodexErrorDetails::UsageLimitReached(usage_limit) = err.details() else {
            panic!("expected usage-limit error for {window:?}, got {err:?}");
        };
        assert_eq!(usage_limit.limit_window_minutes, expected, "{window:?}");
        assert_eq!(
            err.to_codex_protocol_error(),
            CodexErrorInfo::UsageLimitExceeded
        );
    }
}

#[test]
fn map_api_error_maps_usage_limit_limit_name_header() {
    let mut headers = HeaderMap::new();
    headers.insert(
        ACTIVE_LIMIT_HEADER,
        http::HeaderValue::from_static("codex_other"),
    );
    headers.insert(
        "x-codex-other-limit-name",
        http::HeaderValue::from_static("codex_other"),
    );
    let body = serde_json::json!({
        "error": {
            "type": "usage_limit_reached",
            "plan_type": "pro",
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: Some("http://example.com/v1/responses".to_string()),
        headers: Some(headers),
        body: Some(body),
    }));

    let CodexErrorDetails::UsageLimitReached(usage_limit) = err.details() else {
        panic!("expected CodexErrorDetails::UsageLimitReached, got {err:?}");
    };
    assert_eq!(
        usage_limit
            .rate_limits
            .as_ref()
            .and_then(|snapshot| snapshot.limit_name.as_deref()),
        Some("codex_other")
    );
}

#[test]
fn map_api_error_does_not_fallback_limit_name_to_limit_id() {
    let mut headers = HeaderMap::new();
    headers.insert(
        ACTIVE_LIMIT_HEADER,
        http::HeaderValue::from_static("codex_other"),
    );
    let body = serde_json::json!({
        "error": {
            "type": "usage_limit_reached",
            "plan_type": "pro",
        }
    })
    .to_string();
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: Some("http://example.com/v1/responses".to_string()),
        headers: Some(headers),
        body: Some(body),
    }));

    let CodexErrorDetails::UsageLimitReached(usage_limit) = err.details() else {
        panic!("expected CodexErrorDetails::UsageLimitReached, got {err:?}");
    };
    assert_eq!(
        usage_limit
            .rate_limits
            .as_ref()
            .and_then(|snapshot| snapshot.limit_name.as_deref()),
        None
    );
}

#[test]
fn map_api_error_copies_rate_limit_reached_type_to_usage_limit_snapshot() {
    for (active_limit, expected_limit_id) in [(None, "codex"), (Some("codex_other"), "codex_other")]
    {
        let mut headers = HeaderMap::new();
        if let Some(active_limit) = active_limit {
            headers.insert(
                ACTIVE_LIMIT_HEADER,
                http::HeaderValue::from_static(active_limit),
            );
        }
        for (name, value) in [
            ("x-codex-credits-has-credits", "true"),
            ("x-codex-credits-unlimited", "false"),
            ("x-codex-credits-balance", ""),
            (
                "x-codex-rate-limit-reached-type",
                "workspace_member_usage_limit_reached",
            ),
        ] {
            headers.insert(name, http::HeaderValue::from_static(value));
        }
        let body = serde_json::json!({
            "error": {
                "type": "usage_limit_reached",
                "plan_type": "pro",
            }
        })
        .to_string();

        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::TOO_MANY_REQUESTS,
            url: Some("http://example.com/v1/responses".to_string()),
            headers: Some(headers),
            body: Some(body),
        }));

        let CodexErrorDetails::UsageLimitReached(usage_limit) = err.details() else {
            panic!("expected CodexErrorDetails::UsageLimitReached, got {err:?}");
        };
        assert_eq!(
            usage_limit.rate_limit_reached_type,
            Some(RateLimitReachedType::WorkspaceMemberUsageLimitReached)
        );
        let snapshot = usage_limit
            .rate_limits
            .as_ref()
            .expect("usage limit snapshot");
        assert_eq!(snapshot.limit_id.as_deref(), Some(expected_limit_id));
        assert_eq!(
            snapshot.rate_limit_reached_type,
            Some(RateLimitReachedType::WorkspaceMemberUsageLimitReached)
        );
        assert_eq!(
            snapshot.credits.as_ref().map(|credits| (
                credits.has_credits,
                credits.unlimited,
                credits.balance.as_deref()
            )),
            Some((true, false, None))
        );
    }
}

#[test]
fn map_api_error_ignores_unparseable_rate_limit_reached_type_headers() {
    let values = [
        http::HeaderValue::from_static("future_rate_limit_reached_type"),
        http::HeaderValue::from_bytes(&[0xff]).expect("valid opaque header value"),
    ];

    for value in values {
        let mut headers = HeaderMap::new();
        headers.insert("x-codex-rate-limit-reached-type", value);
        let body = serde_json::json!({
            "error": {
                "type": "usage_limit_reached",
                "plan_type": "pro",
            }
        })
        .to_string();
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::TOO_MANY_REQUESTS,
            url: Some("http://example.com/v1/responses".to_string()),
            headers: Some(headers),
            body: Some(body),
        }));

        let CodexErrorDetails::UsageLimitReached(usage_limit) = err.details() else {
            panic!("expected CodexErrorDetails::UsageLimitReached, got {err:?}");
        };
        assert_eq!(usage_limit.rate_limit_reached_type, None);
    }
}

#[test]
fn map_api_error_extracts_identity_auth_details_from_headers() {
    let mut headers = HeaderMap::new();
    headers.insert(REQUEST_ID_HEADER, http::HeaderValue::from_static("req-401"));
    headers.insert(CF_RAY_HEADER, http::HeaderValue::from_static("ray-401"));
    headers.insert(
        X_OPENAI_AUTHORIZATION_ERROR_HEADER,
        http::HeaderValue::from_static("missing_authorization_header"),
    );
    let x_error_json =
        base64::engine::general_purpose::STANDARD.encode(r#"{"error":{"code":"token_expired"}}"#);
    headers.insert(
        X_ERROR_JSON_HEADER,
        http::HeaderValue::from_str(&x_error_json).expect("valid x-error-json header"),
    );

    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::UNAUTHORIZED,
        url: Some("https://chatgpt.com/backend-api/codex/models".to_string()),
        headers: Some(headers),
        body: Some(r#"{"detail":"Unauthorized"}"#.to_string()),
    }));

    let CodexErrorDetails::UnexpectedStatus(err) = err.details() else {
        panic!("expected CodexErrorDetails::UnexpectedStatus, got {err:?}");
    };
    assert_eq!(err.request_id.as_deref(), Some("req-401"));
    assert_eq!(err.cf_ray.as_deref(), Some("ray-401"));
    assert_eq!(
        err.identity_authorization_error.as_deref(),
        Some("missing_authorization_header")
    );
    assert_eq!(err.identity_error_code.as_deref(), Some("token_expired"));
}

// Fork (nuwax-codex): bridge wires surface vendor context-window
// rejections as HTTP bodies; these must classify as ContextWindowExceeded
// so the compaction trim-retry loop and turn overflow handling engage.
#[test]
fn map_api_error_classifies_http_context_window_rejections() {
    for (status, body) in [
        (
            http::StatusCode::BAD_REQUEST,
            r#"{"error":{"code":"context_length_exceeded","message":"This model's maximum context length is 8192 tokens."}}"#,
        ),
        (
            http::StatusCode::BAD_REQUEST,
            "prompt is too long: 20000 tokens > 8192 maximum",
        ),
        (
            http::StatusCode::BAD_REQUEST,
            "Your input exceeds the context window of this model.",
        ),
        (
            http::StatusCode::PAYLOAD_TOO_LARGE,
            "request context length exceeded the limit",
        ),
    ] {
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status,
            url: None,
            headers: None,
            body: Some(body.to_string()),
        }));
        assert!(
            matches!(err.details(), CodexErrorDetails::ContextWindowExceeded),
            "body {body:?} should classify as context window exceeded"
        );
    }
}

#[test]
fn map_api_error_keeps_generic_bad_requests_invalid() {
    for body in [
        r#"{"error":{"code":"invalid_request_error","message":"unknown parameter"}}"#,
        "The image data you provided does not represent a valid image",
    ] {
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::BAD_REQUEST,
            url: None,
            headers: None,
            body: Some(body.to_string()),
        }));
        assert!(
            !matches!(err.details(), CodexErrorDetails::ContextWindowExceeded),
            "body {body:?} must stay a generic invalid request"
        );
    }
}

#[test]
fn map_api_error_classifies_payload_too_large_as_request_too_large() {
    // A 413 that is not a context-window rejection is a gateway body-size
    // limit: recoverable (shrink and retry), so it must carry its own kind
    // instead of an opaque UnexpectedStatus (Fork 2026-11-10, FORK.md §5.5).
    for body in [
        "Payload Too Large",
        r#"{"error":{"code":"request_too_large","message":"body exceeds limit"}}"#,
    ] {
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            retry_after: None,
            status: http::StatusCode::PAYLOAD_TOO_LARGE,
            url: None,
            headers: None,
            body: Some(body.to_string()),
        }));
        assert!(
            matches!(err.details(), CodexErrorDetails::RequestTooLarge { .. }),
            "body {body:?} must classify as request too large"
        );
    }
    // A 413 whose body IS a context-window rejection still classifies as a
    // context overflow, which the token-budget recovery already handles.
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        retry_after: None,
        status: http::StatusCode::PAYLOAD_TOO_LARGE,
        url: None,
        headers: None,
        body: Some(
            r#"{"error":{"code":"context_length_exceeded","message":"too long"}}"#.to_string(),
        ),
    }));
    assert!(
        matches!(err.details(), CodexErrorDetails::ContextWindowExceeded),
        "a context-window body keeps its overflow classification"
    );
}

/// Fork (nuwax-codex, 2026-11-27): a vendor 429 that matches no OpenAI error
/// `type` used to surface as `exceeded retry limit, last status: 429 Too Many
/// Requests`, which hid whether the provider or the harness rejected the call.
/// The provider's own sentence now rides along.
#[test]
fn vendor_429_keeps_the_provider_message() {
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(
            r#"{"error":{"code":"1316","message":"已达到 5 小时使用上限。您的限额将在 22:00 重置。"}}"#
                .to_string(),
        ),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests: 已达到 5 小时使用上限。您的限额将在 22:00 重置。"
    );
    // The classification stays the vendor-neutral one: this build does not
    // interpret vendor business codes.
    assert_eq!(
        err.to_codex_protocol_error(),
        CodexErrorInfo::ResponseTooManyFailedAttempts {
            http_status_code: Some(429),
        }
    );
}

/// A body with only a business code still says something; the code beats a
/// generic status line.
#[test]
fn vendor_429_falls_back_to_the_business_code() {
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(r#"{"error":{"code":1302}}"#.to_string()),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests: code: 1302"
    );
}

/// A non-JSON rejection (a CDN HTML page, plain text) is flattened and clipped
/// instead of being dropped or flooding the error line.
#[test]
fn non_json_rejection_is_flattened_and_clipped() {
    let long = format!("Service Unavailable\n\n{}", "x".repeat(1_000));
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(long),
        retry_after: None,
    }));
    let message = err.to_string();
    assert!(
        message.starts_with(
            "exceeded retry limit, last status: 429 Too Many Requests: Service Unavailable x"
        ),
        "{message}"
    );
    assert!(
        message.ends_with('…'),
        "clipped text ends with an ellipsis: {message}"
    );
    let detail = message
        .rsplit_once(": ")
        .map(|(_, detail)| detail)
        .expect("message detail");
    assert!(
        detail.chars().count() <= super::PROVIDER_ERROR_MESSAGE_MAX_CHARS + 1,
        "detail must stay within the clip budget"
    );
}

/// No body means nothing to show, and the original wording must survive.
#[test]
fn empty_429_body_keeps_the_original_wording() {
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: None,
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests"
    );
}

/// A structured body this build does not recognize must not be echoed. A gateway
/// can park the request it received in an arbitrary key, and that text used to land
/// in the user's error line (and the rollout).
#[test]
fn unrecognized_structured_rejection_is_not_echoed() {
    let body = r#"{"request":{"messages":[{"role":"user","content":"SECRET-PROMPT"}]},"trace_id":"abc-123"}"#;
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(body.to_string()),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests",
        "the request echoed by the gateway must not reach the error line"
    );
}

/// Gateways that spell the explanation `detail` (FastAPI, several Chinese
/// gateways) still get their sentence through.
#[test]
fn structured_detail_field_is_used() {
    let body = r#"{"detail":"upstream quota exhausted"}"#;
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(body.to_string()),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests: upstream quota exhausted"
    );
}

/// An Anthropic-shaped `error.type` is the last recognized field before the
/// status line alone.
#[test]
fn structured_error_type_is_the_last_named_fallback() {
    let body = r#"{"type":"error","error":{"type":"rate_limit_error"}}"#;
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(body.to_string()),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests: type: rate_limit_error"
    );
}

/// Error bodies are capped before they reach us, so a structured rejection can
/// arrive truncated and fail to parse. It must not be mistaken for prose: the
/// clipped raw text would echo the request the gateway put in the body.
#[test]
fn truncated_structured_rejection_is_not_echoed() {
    let body = r#"{"request":{"messages":[{"role":"user","content":"SECRET-PROMPT"}]},"trace_id":"abc-123"#;
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(body.to_string()),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests",
        "a cut-off JSON body must not be echoed either"
    );
}

/// A structured body can be a JSON *string* rather than an object, and a truncated
/// one has rig's marker. Neither may fall back to raw text, even when the body does
/// not open with `{` or `[`.
#[test]
fn truncated_json_string_rejection_is_not_echoed() {
    let body = "\"SECRET-PROMPT and more secret text";
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: Some(headers),
        body: Some(body.to_string()),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests",
        "a JSON body that fails to parse must not be treated as prose"
    );
}

/// rig's truncation marker alone is enough to distrust the body, even without a
/// declared JSON media type.
#[test]
fn truncated_body_marker_disables_the_prose_fallback() {
    let body = "SECRET-PROMPT echoed back\n[Response body truncated after 64 KiB]";
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(body.to_string()),
        retry_after: None,
    }));
    assert_eq!(
        err.to_string(),
        "exceeded retry limit, last status: 429 Too Many Requests",
        "a truncated body is not trustworthy prose"
    );
}

#[test]
fn vendor_429_checks_the_media_type_before_the_content_type_parameters() {
    for (header, display_detail) in [
        (
            "text/plain; profile=\"https://example.test/formats/json-compatible\"",
            true,
        ),
        ("Application/JSON; charset=utf-8", false),
        ("application/problem+json; charset=utf-8", false),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static(header),
        );
        let err = map_api_error(ApiError::Transport(TransportError::Http {
            status: http::StatusCode::TOO_MANY_REQUESTS,
            url: None,
            headers: Some(headers),
            body: Some("model rate limit reached".to_string()),
            retry_after: None,
        }));
        assert_eq!(
            err.to_string().contains("model rate limit reached"),
            display_detail,
            "{header}"
        );
    }
}

/// A JSON body prefixed with a UTF-8 BOM fails `serde_json::from_str`, and the
/// first byte is not `{` / `[` / `"` — so the "json-shaped" guard missed it and
/// the raw body (which may echo the request) fell through to the user.
#[test]
fn bom_prefixed_structured_rejection_is_not_echoed() {
    let body = format!(
        "\u{FEFF}{}",
        r#"{"error":{"message":"quota","requestEcho":"SECRET-PROMPT-TEXT"}}"#
    );
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(body),
        retry_after: None,
    }));
    let text = err.to_string();
    assert!(
        !text.contains("SECRET-PROMPT-TEXT"),
        "a BOM-prefixed JSON body must not be echoed: {text}"
    );
    // The provider's own sentence is still surfaced: the BOM is stripped before parsing.
    assert!(
        text.ends_with(": quota"),
        "the provider message survives the BOM: {text}"
    );
}

/// Whitespace before the opening brace also hid the JSON shape from the guard.
#[test]
fn leading_whitespace_structured_rejection_is_not_echoed_as_raw_text() {
    let body = format!(
        "  \n\t{}",
        r#"{"error":{"code":"1302","requestEcho":"SECRET-PROMPT-TEXT"}}"#
    );
    let err = map_api_error(ApiError::Transport(TransportError::Http {
        status: http::StatusCode::TOO_MANY_REQUESTS,
        url: None,
        headers: None,
        body: Some(body),
        retry_after: None,
    }));
    let text = err.to_string();
    assert!(!text.contains("SECRET-PROMPT-TEXT"), "{text}");
    assert!(text.ends_with(": code: 1302"), "{text}");
}
