//! Retry only the HTTP handshake; a successful SSE response leaves this loop.

use bytes::Bytes;
use codex_api::RetryConfig;
use codex_api::TransportError;
use codex_http_client::RetryAfter;
use rig_core::http_client::Error;
use rig_core::http_client::HttpClientExt;
use rig_core::http_client::Request;
use rig_core::http_client::StreamingResponse;

pub(crate) async fn send_streaming(
    client: &reqwest_rig::Client,
    request: Request<Bytes>,
    retry: Option<&RetryConfig>,
    recorder: &crate::FinalRequestRecorder,
    // Wire name for the debug capture's file names; `None` disables capture.
    capture_protocol: Option<&'static str>,
    network_permit: Option<codex_http_client::NetworkPermit>,
) -> Result<StreamingResponse, Error> {
    // rig's HttpClientExt lives on rig-reqwest's client wrapper; the
    // decorator's pooled reqwest client is wrapped per attempt (cheap clone).
    let client = rig_reqwest::ReqwestClient::from(client.clone());
    let policy = retry.map(RetryConfig::to_policy);
    let max_retries = policy
        .as_ref()
        .map_or(/*default*/ 0, |policy| policy.max_attempts);
    let (parts, body) = request.into_parts();
    for attempt in 0..=max_retries {
        let mut request = Request::new(body.clone());
        *request.method_mut() = parts.method.clone();
        *request.uri_mut() = parts.uri.clone();
        *request.version_mut() = parts.version;
        *request.headers_mut() = parts.headers.clone();
        *request.extensions_mut() = parts.extensions.clone();
        crate::request_capture::record(recorder, &request)?;
        // One capture slot per attempt: a 429 that a later attempt recovers from is
        // exactly the evidence rate-limit debugging needs, and the success-only slot
        // the transport used to take threw it away.
        let wire_slot = capture_protocol
            .and_then(|protocol| crate::wire_capture::begin_for(&request, protocol));
        let request_permit = network_permit.clone();
        let sent = match network_permit.as_ref() {
            Some(permit) => permit
                .run(client.send_streaming(request))
                .await
                .map_err(Error::permanent)?,
            None => client.send_streaming(request).await,
        };
        match sent {
            Ok(response) => {
                let response =
                    response.map(|body| crate::transport::guard_stream_body(body, request_permit));
                return Ok(match wire_slot {
                    Some(slot) => response.map(|body| slot.tee_stream(body)),
                    None => response,
                });
            }
            Err(error) => {
                if let Some(slot) = &wire_slot {
                    slot.record_error(&error.to_string());
                }
                let Some(policy) = &policy else {
                    return Err(error);
                };
                let Some(classification) = classify(&error) else {
                    return Err(error);
                };
                if !policy
                    .retry_on
                    .should_retry(&classification, attempt, max_retries)
                {
                    return Err(error);
                }
                let advice = error
                    .non_success_headers()
                    .and_then(RetryAfter::from_headers);
                let delay = advice
                    .map(RetryAfter::remaining_delay)
                    .unwrap_or_else(|| codex_client::backoff(policy.base_delay, attempt + 1));
                codex_client::record_retry!(
                    attempt + 1,
                    delay,
                    codex_client::RetryOperation::HttpRequest
                );
                if let Some(advice) = advice {
                    tokio::time::sleep_until(advice.deadline()).await;
                } else {
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }
    // All non-retryable/final errors return from the loop, including zero retries.
    Err(Error::transient(TransportError::RetryLimit))
}

pub(crate) fn is_redirect_error(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if let Some(error) = error.downcast_ref::<reqwest_rig::Error>() {
            return error.is_redirect();
        }
        if let Some(Error::Transient(inner) | Error::Permanent(inner)) =
            error.downcast_ref::<Error>()
        {
            error = inner.as_ref();
            continue;
        }
        if let Some(rig_core::error::ProviderError::Http(inner)) =
            error.downcast_ref::<rig_core::error::ProviderError>()
        {
            error = &**inner;
            continue;
        }
        let Some(source) = error.source() else {
            return false;
        };
        error = source;
    }
}

fn classify(error: &Error) -> Option<TransportError> {
    match error {
        Error::InvalidStatusCodeWithDetails { status, .. } => Some(TransportError::Http {
            status: *status,
            url: None,
            headers: None,
            body: None,
            retry_after: None,
        }),
        // Only a failure the transport itself called transient is worth
        // another attempt. rig 0.47 splits that verdict into `Transient` and
        // `Permanent`: a `Permanent` one — a request that cannot be sent as
        // it is, a builder or redirect error — fails at once, whatever it
        // wraps, instead of being re-judged from the reqwest error inside.
        Error::Transient(source) => {
            let error = source.downcast_ref::<reqwest_rig::Error>()?;
            if error.is_redirect() {
                None
            } else if error.is_timeout() {
                Some(TransportError::Timeout)
            } else if error.is_connect() || error.is_request() || error.is_body() {
                Some(TransportError::Network("Rig HTTP request failed".into()))
            } else {
                None
            }
        }
        Error::Permanent(_)
        | Error::Protocol(_)
        | Error::StreamEnded
        | Error::InvalidContentType(_) => None,
        // `http_client::Error` is `#[non_exhaustive]` since rig 0.45. Unknown
        // variants stay non-retryable: retrying an unclassified failure would
        // hide it behind the retry budget instead of failing fast.
        _ => None,
    }
}

#[cfg(test)]
#[path = "request_retry_tests.rs"]
mod tests;
