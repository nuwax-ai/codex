use crate::TransportError;
use crate::error::ApiError;
use crate::error::parse_terminal_provider_error;
use crate::rate_limits::parse_promo_message;
use crate::rate_limits::parse_rate_limit_for_limit;
use crate::rate_limits::parse_rate_limit_reached_type;
use base64::Engine;
use chrono::DateTime;
use chrono::Utc;
use codex_protocol::auth::PlanType;
use codex_protocol::error::CodexErr;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::error::ConnectionFailedError;
use codex_protocol::error::RetryLimitReachedError;
use codex_protocol::error::UnexpectedResponseError;
use codex_protocol::error::UsageLimitReachedError;
use codex_protocol::protocol::MisalignmentErrorDetails;
use http::HeaderMap;
use serde::Deserialize;
use serde_json::Value;

pub fn map_api_error(err: ApiError) -> CodexErr {
    let retry_after = match &err {
        ApiError::Retryable { retry_after, .. }
        | ApiError::RateLimitExceeded { retry_after, .. }
        | ApiError::ServerOverloaded { retry_after }
        | ApiError::PolicyCapacityUnavailable { retry_after }
        | ApiError::Transport(TransportError::Http { retry_after, .. }) => *retry_after,
        ApiError::Transport(_)
        | ApiError::Api { .. }
        | ApiError::Stream(_)
        | ApiError::ContentFilter
        | ApiError::ResponseIncomplete(_)
        | ApiError::ContextWindowExceeded
        | ApiError::QuotaExceeded
        | ApiError::UsageNotIncluded
        | ApiError::FlexUnavailable
        | ApiError::RateLimit(_)
        | ApiError::InvalidRequest { .. }
        | ApiError::CapExhausted { .. }
        | ApiError::InvalidAudioInput { .. }
        | ApiError::ModelNotFound { .. }
        | ApiError::InvalidPrompt { .. }
        | ApiError::CyberPolicy { .. }
        | ApiError::BioPolicy { .. }
        | ApiError::MisalignmentPolicyViolation { .. } => None,
    };
    let error = map_api_error_details(err);
    match retry_after {
        Some(retry_after) => error.with_retry_after(retry_after),
        None => error,
    }
}

/// Fork (nuwax-codex): recognizes vendor context-window rejections on HTTP
/// bodies. The structured check covers the OpenAI-family error code that most
/// OpenAI-compatible gateways use (DeepSeek, GLM, ...); the marker list covers
/// Anthropic's Messages wording and the common free-text spellings. Markers
/// stay specific — a generic 400 must keep classifying as an invalid request,
/// not silently shed history.
fn body_indicates_context_window_exceeded(body_text: &str) -> bool {
    if let Ok(parsed) = serde_json::from_str::<Value>(body_text)
        && let Some(code) = parsed
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
        && code == "context_length_exceeded"
    {
        return true;
    }
    const MARKERS: [&str; 6] = [
        "context_length_exceeded",
        "context length exceeded",
        "exceeds the context window",
        "exceed the context window",
        "maximum context length",
        "prompt is too long",
    ];
    let lowered = body_text.to_ascii_lowercase();
    MARKERS.iter().any(|marker| lowered.contains(marker))
}

/// Fork (nuwax-codex, 2026-11-27): the longest provider explanation kept for
/// display. Long enough for a full quota/vendor sentence, short enough that a
/// gateway HTML page cannot flood the error line or the rollout.
const PROVIDER_ERROR_MESSAGE_MAX_CHARS: usize = 300;

/// Fork (nuwax-codex, 2026-11-27): returns the provider's own explanation for a
/// rejected request, clipped for display.
///
/// Vendor gateways reject with bodies upstream does not model — Zhipu answers a
/// 429 with `{"error":{"code":"1316","message":"已达到 5 小时使用上限…"}}`, which
/// matches no OpenAI error `type`. Upstream then kept only the HTTP status, so
/// the user could not tell a provider quota rejection from a harness bug.
///
/// A structured body is read field by field and **never** echoed as a whole: a
/// gateway can park the request it received in an unrelated key, and that text
/// used to reach the user's error line and the rollout. Only a body that is not
/// JSON at all falls back to the clipped raw text, because that is where the
/// human sentence lives (`quota exceeded: window resets at 18:00`).
/// rig appends this marker when it caps an error body at 64 KiB.
const TRUNCATION_MARKER: &str = "[Response body truncated after 64 KiB]";

fn provider_error_message(body_text: &str, headers: Option<&HeaderMap>) -> Option<String> {
    let truncated = body_text.contains(TRUNCATION_MARKER);
    let body = body_text.replace(TRUNCATION_MARKER, "");
    // Some gateways prefix the JSON body with a UTF-8 BOM. `serde_json` rejects
    // it, so without stripping the BOM the body would fail the structured
    // branch and the whole raw body — including any echoed request — could fall
    // through to the user (review 2026-12-01).
    let trimmed = body.trim().trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
        let error = parsed.get("error");
        let text_fields = [
            error.and_then(|error| error.get("message")),
            error.and_then(|error| error.get("detail")),
            parsed.get("detail"),
            parsed.get("message"),
        ];
        if let Some(message) = text_fields
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|message| !message.trim().is_empty())
        {
            return clip_provider_message(message);
        }
        if let Some(code) = error.and_then(|error| error.get("code")).and_then(|code| {
            code.as_str()
                .map(str::to_string)
                .or_else(|| code.as_i64().map(|code| code.to_string()))
        }) {
            return clip_provider_message(&format!("code: {code}"));
        }
        if let Some(kind) = error
            .and_then(|error| error.get("type"))
            .and_then(Value::as_str)
            .filter(|kind| !kind.trim().is_empty())
        {
            return clip_provider_message(&format!("type: {kind}"));
        }
        // Nothing recognizable: the status line alone is better than a blob of
        // JSON that may contain the request we just sent.
        return None;
    }
    // A structured response can arrive cut in half (rig caps error bodies) and fail
    // to parse above. It is not prose: falling through to the clipped raw text would
    // echo whatever the gateway put in it. Judge by the declared media type, the
    // truncation marker, and the opening character — a JSON string body starts with
    // `"`, which a brace check alone misses.
    let declared_json = headers
        .and_then(|headers| headers.get(http::header::CONTENT_TYPE))
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            let media_type = value
                .split_once(';')
                .map_or(value, |(media_type, _)| media_type)
                .trim();
            media_type.eq_ignore_ascii_case("application/json")
                || media_type.split_once('/').is_some_and(|(_, subtype)| {
                    subtype.rsplit_once('+').is_some_and(|(prefix, suffix)| {
                        !prefix.is_empty() && suffix.eq_ignore_ascii_case("json")
                    })
                })
        });
    // `trimmed` already had a BOM stripped above; a body that still starts with
    // one of these is JSON that failed to parse (e.g. cut in half by rig).
    let json_shaped = matches!(
        trimmed.as_bytes().first(),
        Some(b'{') | Some(b'[') | Some(b'"')
    );
    if declared_json || truncated || json_shaped {
        return None;
    }
    clip_provider_message(trimmed)
}

/// Collapses control characters and whitespace runs into single spaces, then
/// truncates. `None` when nothing readable remains.
fn clip_provider_message(text: &str) -> Option<String> {
    let flattened: String = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let collapsed = flattened.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut clipped: String = collapsed
        .chars()
        .take(PROVIDER_ERROR_MESSAGE_MAX_CHARS)
        .collect();
    if collapsed.chars().count() > PROVIDER_ERROR_MESSAGE_MAX_CHARS {
        clipped.push('…');
    }
    Some(clipped)
}

fn map_api_error_details(err: ApiError) -> CodexErr {
    match err {
        ApiError::ContextWindowExceeded => CodexErr::ContextWindowExceeded,
        ApiError::QuotaExceeded => CodexErr::QuotaExceeded,
        ApiError::UsageNotIncluded => CodexErr::UsageNotIncluded,
        ApiError::Retryable { message, .. } => CodexErr::Stream(message),
        ApiError::RateLimitExceeded { message, .. } => {
            CodexErr::new(CodexErrorDetails::RateLimitExceeded(message))
        }
        ApiError::Stream(msg) => CodexErr::Stream(msg),
        ApiError::ContentFilter => CodexErr::new(CodexErrorDetails::ContentFilter),
        ApiError::ResponseIncomplete(incomplete) => {
            CodexErr::new(CodexErrorDetails::ResponseIncomplete(incomplete))
        }
        ApiError::ServerOverloaded { .. } => CodexErr::ServerOverloaded,
        ApiError::PolicyCapacityUnavailable { .. } => {
            CodexErr::new(CodexErrorDetails::PolicyCapacityUnavailable)
        }
        ApiError::FlexUnavailable => CodexErr::new(CodexErrorDetails::FlexUnavailable),
        ApiError::Api { status, message } => {
            let user_message = api_error_user_message(status, &message);
            CodexErr::UnexpectedStatus(UnexpectedResponseError {
                status,
                body: message,
                user_message,
                url: None,
                cf_ray: None,
                request_id: None,
                identity_authorization_error: None,
                identity_error_code: None,
            })
        }
        ApiError::InvalidRequest { message } => CodexErr::InvalidRequest(message),
        // Same non-retryable terminal-budget semantics and message text the
        // InvalidRequest mapping carried; the structured payload survives so
        // core can account the failed sampling's reported usage.
        ApiError::CapExhausted {
            message,
            response_id,
            reported_usage,
        } => CodexErr::new(CodexErrorDetails::CapExhausted {
            message,
            response_id,
            reported_usage,
        }),
        ApiError::InvalidAudioInput { message } => {
            CodexErr::new(CodexErrorDetails::InvalidAudioInput { message })
        }
        ApiError::ModelNotFound { message, status } => {
            CodexErr::new(CodexErrorDetails::ModelNotFound { message, status })
        }
        ApiError::InvalidPrompt { message } => {
            CodexErr::new(CodexErrorDetails::InvalidPrompt { message })
        }
        ApiError::CyberPolicy { message } => {
            CodexErr::new(CodexErrorDetails::CyberPolicy { message })
        }
        ApiError::BioPolicy { message } => CodexErr::new(CodexErrorDetails::BioPolicy { message }),
        ApiError::MisalignmentPolicyViolation {
            message,
            misalignment,
        } => CodexErr::new(CodexErrorDetails::MisalignmentPolicyViolation {
            message,
            misalignment,
        }),
        ApiError::Transport(transport) => match transport {
            TransportError::Http {
                status,
                url,
                headers,
                body,
                ..
            } => {
                let body_text = body.unwrap_or_default();
                let parsed_body = serde_json::from_str::<Value>(&body_text).ok();
                let provider_error = parsed_body.as_ref().and_then(|body| body.get("error"));
                if let Some(error) = parse_terminal_provider_error(provider_error, Some(status)) {
                    return map_api_error_details(error);
                }

                // Fork (nuwax-codex): vendor context-window rejections arrive
                // as plain HTTP 400/413 bodies; classify them so the compaction
                // trim-retry loop and the turn overflow handling engage.
                // (Restored 2026-11-10: lost in the 529-commit merge rewiring,
                // caught by the pre-existing red test below.)
                if matches!(
                    status,
                    http::StatusCode::BAD_REQUEST | http::StatusCode::PAYLOAD_TOO_LARGE
                ) && body_indicates_context_window_exceeded(&body_text)
                {
                    return CodexErr::ContextWindowExceeded;
                }

                // Fork (nuwax-codex, 2026-11-10): a gateway 413 that is NOT a
                // context-window rejection is a request-body size limit. It is
                // recoverable — the payload shrinks (stale images pruned, tool
                // output trimmed) and the step retries — so classify it as its
                // own kind instead of an opaque UnexpectedStatus, and log the
                // payload size that tripped it: gateway limits are invisible
                // from here and this line is the only evidence.
                if status == http::StatusCode::PAYLOAD_TOO_LARGE {
                    // The response body of a 413 is usually empty — it says
                    // nothing about how large OUR request was. Reporting it as
                    // the payload size read "too large (0 bytes)" to users
                    // (2026-11-11), so the message no longer quotes a number and
                    // the log names the field for what it is.
                    tracing::warn!(
                        status = status.as_u16(),
                        response_body_bytes = body_text.len(),
                        "gateway rejected the request body size (413); shrinking the payload and retrying"
                    );
                    return CodexErr::new(CodexErrorDetails::RequestTooLarge {
                        message: "The gateway rejected this request because its body exceeded its size limit. The request will be shrunk and retried."
                            .to_string(),
                    });
                }

                if status == http::StatusCode::SERVICE_UNAVAILABLE
                    && let Some(error) = provider_error
                {
                    match error.get("code").and_then(Value::as_str) {
                        Some("policy_capacity_unavailable") => {
                            return CodexErr::new(CodexErrorDetails::PolicyCapacityUnavailable);
                        }
                        Some("server_is_overloaded") => return CodexErr::ServerOverloaded,
                        Some("slow_down") => {
                            return CodexErr::new(CodexErrorDetails::RateLimitExceeded(
                                error
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                            ));
                        }
                        _ => {}
                    }
                }

                if (status == http::StatusCode::BAD_REQUEST
                    || status == http::StatusCode::FORBIDDEN)
                    && let Some(error) = provider_error
                    && error.get("code").and_then(Value::as_str)
                        == Some(MISALIGNMENT_POLICY_VIOLATION_ERROR_CODE)
                {
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .filter(|message| !message.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            MISALIGNMENT_POLICY_VIOLATION_FALLBACK_MESSAGE.to_string()
                        });
                    return CodexErr::new(CodexErrorDetails::MisalignmentPolicyViolation {
                        message,
                        misalignment: error.get("misalignment").cloned().and_then(|details| {
                            serde_json::from_value::<MisalignmentErrorDetails>(details).ok()
                        }),
                    });
                }

                if status == http::StatusCode::BAD_REQUEST {
                    if let Some(error) = provider_error
                        && let Some(
                            code @ (CYBER_POLICY_ERROR_CODE
                            | BIO_POLICY_ERROR_CODE
                            | INVALID_PROMPT_ERROR_CODE),
                        ) = error.get("code").and_then(Value::as_str)
                    {
                        let fallback_message = if code == BIO_POLICY_ERROR_CODE {
                            BIO_POLICY_FALLBACK_MESSAGE
                        } else if code == INVALID_PROMPT_ERROR_CODE {
                            INVALID_PROMPT_FALLBACK_MESSAGE
                        } else {
                            CYBER_POLICY_FALLBACK_MESSAGE
                        };
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .filter(|message| !message.trim().is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| fallback_message.to_string());
                        if code == BIO_POLICY_ERROR_CODE {
                            CodexErr::new(CodexErrorDetails::BioPolicy { message })
                        } else if code == INVALID_PROMPT_ERROR_CODE {
                            CodexErr::new(CodexErrorDetails::InvalidPrompt { message })
                        } else {
                            CodexErr::new(CodexErrorDetails::CyberPolicy { message })
                        }
                    } else if body_text
                        .contains("The image data you provided does not represent a valid image")
                    {
                        CodexErr::InvalidImageRequest()
                    } else {
                        CodexErr::InvalidRequest(body_text)
                    }
                } else if status == http::StatusCode::INTERNAL_SERVER_ERROR {
                    CodexErr::InternalServerError
                } else if status == http::StatusCode::TOO_MANY_REQUESTS {
                    if let Ok(err) = serde_json::from_str::<UsageErrorResponse>(&body_text) {
                        if err.error.error_type.as_deref() == Some("usage_limit_reached") {
                            let limit_id = extract_header(headers.as_ref(), ACTIVE_LIMIT_HEADER);
                            let promo_message = headers.as_ref().and_then(parse_promo_message);
                            let rate_limit_reached_type =
                                headers.as_ref().and_then(parse_rate_limit_reached_type);
                            let rate_limits = headers
                                .as_ref()
                                .and_then(|map| {
                                    parse_rate_limit_for_limit(map, limit_id.as_deref())
                                })
                                .map(|mut snapshot| {
                                    snapshot.rate_limit_reached_type = rate_limit_reached_type;
                                    snapshot
                                });
                            let resets_at = err
                                .error
                                .resets_at
                                .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0));
                            return CodexErr::UsageLimitReached(UsageLimitReachedError {
                                plan_type: err.error.plan_type,
                                resets_at,
                                limit_window_minutes: err
                                    .error
                                    .limit_window_minutes
                                    .as_ref()
                                    .and_then(Value::as_u64)
                                    .and_then(|minutes| u16::try_from(minutes).ok()),
                                rate_limits: rate_limits.map(Box::new),
                                promo_message,
                                rate_limit_reached_type,
                            });
                        } else if err.error.error_type.as_deref() == Some("usage_not_included") {
                            return CodexErr::UsageNotIncluded;
                        } else if err.error.error_type.as_deref() == Some("insufficient_quota")
                            || matches!(
                                err.error.code.as_deref(),
                                Some(
                                    "insufficient_quota"
                                        | "credit_balance_exhausted"
                                        | "organization_spend_limit_exceeded"
                                        | "project_spend_limit_exceeded"
                                        | "organization_usage_limit_exceeded"
                                )
                            )
                        {
                            return CodexErr::QuotaExceeded;
                        }
                    }

                    CodexErr::RetryLimit(RetryLimitReachedError {
                        status,
                        request_id: extract_request_tracking_id(headers.as_ref()),
                        message: provider_error_message(&body_text, headers.as_ref()),
                    })
                } else {
                    CodexErr::UnexpectedStatus(UnexpectedResponseError {
                        status,
                        user_message: api_error_user_message(status, &body_text),
                        body: body_text,
                        url,
                        cf_ray: extract_header(headers.as_ref(), CF_RAY_HEADER),
                        request_id: extract_request_id(headers.as_ref()),
                        identity_authorization_error: extract_header(
                            headers.as_ref(),
                            X_OPENAI_AUTHORIZATION_ERROR_HEADER,
                        ),
                        identity_error_code: extract_x_error_json_code(headers.as_ref()),
                    })
                }
            }
            TransportError::RetryLimit => CodexErr::RetryLimit(RetryLimitReachedError {
                status: http::StatusCode::INTERNAL_SERVER_ERROR,
                request_id: None,
                message: None,
            }),
            TransportError::Timeout => CodexErr::RequestTimeout,
            TransportError::Policy(denied) => CodexErr::Fatal(denied.to_string()),
            TransportError::Connection(source) => {
                CodexErr::ConnectionFailed(ConnectionFailedError { source })
            }
            TransportError::Redirect => {
                CodexErr::InvalidRequest("cross-origin redirect refused".to_string())
            }
            TransportError::Network(msg) | TransportError::Build(msg) => CodexErr::Stream(msg),
            error @ TransportError::ResponseTooLarge { .. } => {
                CodexErr::InvalidRequest(error.to_string())
            }
        },
        ApiError::RateLimit(msg) => CodexErr::Stream(msg),
    }
}

const ACTIVE_LIMIT_HEADER: &str = "x-codex-active-limit";
const REQUEST_ID_HEADER: &str = "x-request-id";
const OAI_REQUEST_ID_HEADER: &str = "x-oai-request-id";
const CF_RAY_HEADER: &str = "cf-ray";
const X_OPENAI_AUTHORIZATION_ERROR_HEADER: &str = "x-openai-authorization-error";
const X_ERROR_JSON_HEADER: &str = "x-error-json";
const INVALID_PROMPT_ERROR_CODE: &str = "invalid_prompt";
const INVALID_PROMPT_FALLBACK_MESSAGE: &str = "Invalid request.";
const CYBER_POLICY_ERROR_CODE: &str = "cyber_policy";
const CYBER_POLICY_FALLBACK_MESSAGE: &str =
    "This request has been flagged for possible cybersecurity risk.";
const BIO_POLICY_ERROR_CODE: &str = "bio_policy";
const BIO_POLICY_FALLBACK_MESSAGE: &str = "This content was flagged for possible biological risk.";
const MISALIGNMENT_POLICY_VIOLATION_ERROR_CODE: &str = "misalignment_policy_violation";
const MISALIGNMENT_POLICY_VIOLATION_FALLBACK_MESSAGE: &str =
    "This request was blocked due to a misalignment policy violation.";
const CLOUDFLARE_BLOCKED_MESSAGE: &str =
    "Access blocked by Cloudflare. This usually happens when connecting from a restricted region";

#[cfg(test)]
#[path = "api_bridge_tests.rs"]
mod tests;

fn extract_request_tracking_id(headers: Option<&HeaderMap>) -> Option<String> {
    extract_request_id(headers).or_else(|| extract_header(headers, CF_RAY_HEADER))
}

fn api_error_user_message(status: http::StatusCode, body: &str) -> Option<String> {
    if status == http::StatusCode::FORBIDDEN
        && body.contains("Cloudflare")
        && body.contains("blocked")
    {
        Some(format!("{CLOUDFLARE_BLOCKED_MESSAGE} (status {status})"))
    } else {
        None
    }
}

fn extract_request_id(headers: Option<&HeaderMap>) -> Option<String> {
    extract_header(headers, REQUEST_ID_HEADER)
        .or_else(|| extract_header(headers, OAI_REQUEST_ID_HEADER))
}

fn extract_header(headers: Option<&HeaderMap>, name: &str) -> Option<String> {
    headers.and_then(|map| {
        map.get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    })
}

fn extract_x_error_json_code(headers: Option<&HeaderMap>) -> Option<String> {
    let encoded = extract_header(headers, X_ERROR_JSON_HEADER)?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let parsed = serde_json::from_slice::<Value>(&decoded).ok()?;
    parsed
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[derive(Debug, Deserialize)]
struct UsageErrorResponse {
    error: UsageErrorBody,
}

#[derive(Debug, Deserialize)]
struct UsageErrorBody {
    code: Option<String>,
    #[serde(rename = "type")]
    error_type: Option<String>,
    plan_type: Option<PlanType>,
    resets_at: Option<i64>,
    limit_window_minutes: Option<Value>,
}
