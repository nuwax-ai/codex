use super::*;
use pretty_assertions::assert_eq;
use std::time::Duration;

fn provider(base_url: &str) -> Provider {
    Provider {
        name: "test".into(),
        base_url: base_url.into(),
        query_params: None,
        headers: HeaderMap::new(),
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

#[test]
fn endpoint_translates_websocket_schemes_to_http() {
    let provider = provider("http://unused.example");
    let (ws, _) = crate::client::endpoint("ws://127.0.0.1:9000/v1", &provider)
        .expect("ws base URL should translate");
    assert_eq!(ws, "http://127.0.0.1:9000/v1");
    let (wss, _) = crate::client::endpoint("wss://proxy.example/v1", &provider)
        .expect("wss base URL should translate");
    assert_eq!(wss, "https://proxy.example/v1");
    let (http, _) = crate::client::endpoint("http://127.0.0.1:9000/v1", &provider)
        .expect("http base URL stays untouched");
    assert_eq!(http, "http://127.0.0.1:9000/v1");
}

#[test]
fn legacy_protocol_detection_uses_only_the_url_path() {
    for (url, expected) in [
        ("https://api.example/anthropic/v1", RigProtocol::Anthropic),
        (
            "https://api.example/v1?next=/anthropic/v1",
            RigProtocol::Chat,
        ),
        ("https://api.example/v1#docs/anthropic", RigProtocol::Chat),
        ("https://anthropic:token@api.example/v1", RigProtocol::Chat),
    ] {
        assert_eq!(RigProtocol::from_base_url(url), expected, "{url}");
        assert_eq!(protocol_for_base_url(url), expected, "{url}");
    }
}

#[test]
fn reasoning_source_partitions_by_query_shape_never_by_values() {
    // endpoint-v2: the persisted source identity carries the origin/path and
    // the sorted query NAMES. Value differences — routing or credential,
    // recognized or not — never enter the digest; their isolation lives in
    // the private credential-instance scope.
    let a = provider("https://host.test/v1?tenant=A&tenant=B");
    let b = provider("https://host.test/v1?tenant=B&tenant=A");
    let a_key =
        reasoning_source_with_auth_domain(&a, RigProtocol::Anthropic, "model", Some("env:KEY_A"))
            .unwrap();
    assert_eq!(
        a_key,
        reasoning_source_with_auth_domain(&b, RigProtocol::Anthropic, "model", Some("env:KEY_A"))
            .unwrap()
    );
    let mut keyed = a;
    keyed.query_params = Some(
        [("token".into(), "secret-should-not-persist".into())]
            .into_iter()
            .collect(),
    );
    let key = reasoning_source_with_auth_domain(
        &keyed,
        RigProtocol::Anthropic,
        "model",
        Some("env:KEY_A"),
    )
    .unwrap();
    assert_ne!(key, a_key, "a new query NAME still partitions the source");
    keyed
        .query_params
        .as_mut()
        .unwrap()
        .insert("token".into(), "rotated-secret".into());
    assert_eq!(
        key,
        reasoning_source_with_auth_domain(
            &keyed,
            RigProtocol::Anthropic,
            "model",
            Some("env:KEY_A")
        )
        .unwrap(),
        "credential value rotation leaves the persisted source unchanged"
    );
    assert!(!key.contains("secret-should-not-persist"));
}

/// N4: the provenance identity participates in replay decisions per
/// dimension — an envelope captured under one identity never replays onto a
/// request with another, whatever the crossing axis. Same endpoint + model
/// + protocol stays replayable.
#[test]
fn provenance_identity_partitions_replay_by_endpoint_model_and_protocol() {
    use crate::hosted_replay::envelope;
    use crate::hosted_replay::parse_envelope;
    use crate::hosted_replay::replayable;

    let capture = provider("https://capture.test/v1");
    let captured_source = reasoning_source_with_auth_domain(
        &capture,
        RigProtocol::Anthropic,
        "model-a",
        Some("legacy-unscoped"),
    )
    .unwrap();
    let payload = envelope(
        &captured_source,
        vec![serde_json::json!({
            "type": "server_tool_use", "id": "s1",
            "name": "web_search", "input": {"query": "q"},
        })],
        vec![0],
        "response",
        None,
    );
    let parsed = parse_envelope(&payload).unwrap();

    // The identical identity replays.
    let same = reasoning_source_with_auth_domain(
        &provider("https://capture.test/v1"),
        RigProtocol::Anthropic,
        "model-a",
        Some("legacy-unscoped"),
    )
    .unwrap();
    assert!(replayable(&parsed, &same));

    // Model switch on the same gateway: not replayable.
    let other_model = reasoning_source_with_auth_domain(
        &capture,
        RigProtocol::Anthropic,
        "model-b",
        Some("legacy-unscoped"),
    )
    .unwrap();
    assert_ne!(same, other_model);
    assert!(!replayable(&parsed, &other_model));

    // Endpoint switch with the same model: not replayable.
    let other_endpoint = reasoning_source_with_auth_domain(
        &provider("https://other.test/v1"),
        RigProtocol::Anthropic,
        "model-a",
        Some("legacy-unscoped"),
    )
    .unwrap();
    assert_ne!(same, other_endpoint);
    assert!(!replayable(&parsed, &other_endpoint));

    // Protocol switch over the same endpoint+model: not replayable.
    let other_protocol = reasoning_source_with_auth_domain(
        &capture,
        RigProtocol::Chat,
        "model-a",
        Some("legacy-unscoped"),
    )
    .unwrap();
    assert_ne!(same, other_protocol);
    assert!(!replayable(&parsed, &other_protocol));
}

#[tokio::test]
async fn query_credentials_are_redacted_from_transport_errors() {
    use rig_core::http_client::HttpClientExt;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let client = crate::transport::RigHttpClient {
        inner: reqwest_rig::Client::builder().no_proxy().build().unwrap(),
        network_permit: None,
        query: vec![("api-key".into(), "dummy-query-secret".into())],
        ..Default::default()
    };
    let request = http::Request::post(format!("http://{address}/v1/chat/completions"))
        .body(bytes::Bytes::new())
        .unwrap();
    let error = match client.send_streaming(request).await {
        Ok(_) => panic!("expected refused connection"),
        Err(error) => error,
    };
    assert!(!format!("{error:?} {error}").contains("dummy-query-secret"));
}

// The production pool stores no per-turn headers or credentials.
#[test]
fn shared_http_client_pool_reuses_production_clients() {
    for protocol in [
        RigProtocol::Chat,
        RigProtocol::Anthropic,
        RigProtocol::Responses,
    ] {
        let first = pooled_http_client(protocol).unwrap();
        let second = pooled_http_client(protocol).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &second));
    }
}

#[test]
fn provenance_auth_domains_partition_replay_without_hashing_keys() {
    let provider = provider("https://capture.test/v1");
    let original = reasoning_source_with_auth_domain(
        &provider,
        RigProtocol::Anthropic,
        "model",
        Some("env:KEY_A"),
    )
    .unwrap();
    let other = reasoning_source_with_auth_domain(
        &provider,
        RigProtocol::Anthropic,
        "model",
        Some("env:KEY_B"),
    )
    .unwrap();
    let unknown = reasoning_source_with_auth_domain(
        &provider,
        RigProtocol::Anthropic,
        "model",
        Some("legacy-unscoped"),
    )
    .unwrap();
    assert_ne!(original, other);
    assert_ne!(original, unknown);
    assert_eq!(
        original,
        reasoning_source_with_auth_domain(
            &provider,
            RigProtocol::Anthropic,
            "model",
            Some("env:KEY_A")
        )
        .unwrap()
    );
}

#[test]
fn missing_actual_auth_domain_cannot_authorize_another_request_replay() {
    let provider = provider("https://capture.test/v1");
    let a = reasoning_source_with_auth_domain(&provider, RigProtocol::Anthropic, "model", None)
        .unwrap();
    let b = reasoning_source_with_auth_domain(&provider, RigProtocol::Anthropic, "model", None)
        .unwrap();
    assert_ne!(a, b);
    assert_eq!(
        reasoning_source_with_auth_domain(
            &provider,
            RigProtocol::Anthropic,
            "model",
            Some("legacy-unscoped")
        )
        .unwrap(),
        reasoning_source_with_auth_domain(
            &provider,
            RigProtocol::Anthropic,
            "model",
            Some("legacy-unscoped")
        )
        .unwrap()
    );
}

#[test]
fn resolved_sdk_auth_validates_selected_keys_and_preserves_explicit_empty_priority() {
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_static("Bearer real-bearer"),
    );
    headers.insert("api-key", http::HeaderValue::from_static("alternate-key"));
    headers.insert("x-api-key", http::HeaderValue::from_static(""));
    let (key, auth) = crate::wire_auth::resolved_sdk_auth(&headers, RigProtocol::Anthropic)
        .expect("explicit empty key");
    assert_eq!(key, "");
    assert_eq!(
        auth.headers,
        [
            (
                http::header::AUTHORIZATION,
                http::HeaderValue::from_static("Bearer real-bearer")
            ),
            (
                http::HeaderName::from_static("x-api-key"),
                http::HeaderValue::from_static("")
            )
        ]
        .into_iter()
        .collect::<HeaderMap>()
    );
    headers.insert(
        "x-api-key",
        http::HeaderValue::from_bytes(b"\xffprivate-secret").expect("opaque key"),
    );
    let error = match crate::wire_auth::resolved_sdk_auth(&headers, RigProtocol::Anthropic) {
        Ok(_) => panic!("an invalid explicit key cannot select the bearer fallback"),
        Err(error) => error,
    };
    assert!(
        matches!(error, codex_api::ApiError::InvalidRequest { message }
        if message == "Invalid x-api-key header: the Rig SDK requires an ASCII credential value" && !message.contains("private-secret"))
    );
}

#[test]
fn anonymous_wire_auth_is_empty_and_bearer_translation_remains_protocol_specific() {
    for protocol in [
        RigProtocol::Chat,
        RigProtocol::Anthropic,
        RigProtocol::Responses,
    ] {
        let (key, auth) = crate::wire_auth::resolved_sdk_auth(&HeaderMap::new(), protocol)
            .expect("anonymous credentials");
        assert_eq!((key, auth.headers), (String::new(), HeaderMap::new()));
    }
    let headers = [(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_static("bearer model-key"),
    )]
    .into_iter()
    .collect();
    for (protocol, name, value) in [
        (RigProtocol::Chat, "authorization", "Bearer model-key"),
        (RigProtocol::Anthropic, "x-api-key", "model-key"),
        (RigProtocol::Responses, "authorization", "bearer model-key"),
    ] {
        let (key, auth) =
            crate::wire_auth::resolved_sdk_auth(&headers, protocol).expect("bearer credentials");
        assert_eq!(
            (key, auth.headers),
            (
                "model-key".to_string(),
                [(
                    http::HeaderName::from_static(name),
                    http::HeaderValue::from_static(value)
                )]
                .into_iter()
                .collect::<HeaderMap>()
            )
        );
    }
}

#[test]
fn opaque_authorization_remains_passthrough_without_an_invented_model_key() {
    let opaque = http::HeaderValue::from_bytes(b"Legacy \x80private-credential")
        .expect("obs-text authorization");
    let headers = [(http::header::AUTHORIZATION, opaque.clone())]
        .into_iter()
        .collect();
    for protocol in [
        RigProtocol::Chat,
        RigProtocol::Anthropic,
        RigProtocol::Responses,
    ] {
        let (key, auth) = crate::wire_auth::resolved_sdk_auth(&headers, protocol)
            .expect("opaque authorization passthrough");
        assert_eq!(
            (key, auth.headers),
            (
                String::new(),
                [(http::header::AUTHORIZATION, opaque.clone())]
                    .into_iter()
                    .collect::<HeaderMap>()
            )
        );
    }
}

async fn assert_cross_origin_redirect_refused(status: &'static str) {
    use std::io::Read;
    use std::io::Write;
    use std::net::TcpListener;
    use std::time::Instant;

    let inner = super::http_client_builder().no_proxy().build().unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    second.set_nonblocking(true).unwrap();
    let second_address = second.local_addr().unwrap();
    let observer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut connections = 0;
        while Instant::now() < deadline {
            match second.accept() {
                Ok((mut stream, _)) => {
                    connections += 1;
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("second target accept failed: {error}"),
            }
        }
        connections
    });
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    first.set_nonblocking(true).unwrap();
    let first_address = first.local_addr().unwrap();
    let redirector = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut requests = 0;
        while Instant::now() < deadline {
            let (mut stream, _) = match first.accept() {
                Ok(accepted) => accepted,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("redirector accept failed: {error}"),
            };
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            loop {
                let read = stream.read(&mut chunk).unwrap();
                assert_ne!(read, 0);
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|part| part == b"\r\n\r\n") {
                    break;
                }
            }
            requests += 1;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 {status}\r\nLocation: http://{second_address}/stolen\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .unwrap();
        }
        requests
    });
    let client = crate::transport::RigHttpClient {
        inner,
        network_permit: None,
        retry: Some(codex_api::RetryConfig {
            max_attempts: 2,
            base_delay: Duration::ZERO,
            retry_429: false,
            retry_5xx: false,
            retry_transport: true,
        }),
        ..Default::default()
    };
    let request = http::Request::post(format!("http://{first_address}/v1/chat/completions"))
        .body(bytes::Bytes::new())
        .unwrap();

    let error = match crate::request_retry::send_streaming(
        &client.inner,
        request,
        client.retry.as_ref(),
        &client.final_request_recorder,
        None,
        None,
    )
    .await
    {
        Ok(_) => panic!("redirect must fail"),
        Err(error) => error,
    };
    assert!(crate::request_retry::is_redirect_error(&error));
    assert!(matches!(
        crate::stream::map_provider_error(rig_core::error::ProviderError::Http(std::sync::Arc::new(
            error
        ))),
        codex_api::ApiError::InvalidRequest { message } if message == "rig redirect refused"
    ));
    assert_eq!(redirector.join().unwrap(), 1, "redirect must fail once");
    assert_eq!(observer.join().unwrap(), 0);
}

#[tokio::test]
async fn revoking_policy_ends_a_guarded_sse_body() {
    use futures::StreamExt;

    let controller = codex_http_client::NetworkPolicyController::default();
    let policy = controller.policy();
    controller.publish(
        policy.revision(),
        codex_http_client::DestinationPolicy::Unrestricted,
    );
    let url = reqwest_rig::Url::parse("https://gateway.example/v1").unwrap();
    let permit = policy.acquire(&url).unwrap();
    let body =
        crate::transport::guard_stream_body(Box::pin(futures::stream::pending()), Some(permit));
    let task = tokio::spawn(async move {
        let mut body = body;
        body.next().await
    });
    policy.invalidate();

    let result = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        result,
        Some(Err(rig_core::http_client::Error::Permanent(_)))
    ));
}

#[tokio::test]
async fn same_origin_redirect_loop_stops_at_ten_hops() {
    use std::io::Read;
    use std::io::Write;
    use std::net::TcpListener;
    use std::time::Instant;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut requests = 0;
        while requests < 12 && Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                }
                Err(error) => panic!("redirect loop accept failed: {error}"),
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            loop {
                let read = stream.read(&mut chunk).unwrap();
                assert_ne!(read, 0);
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|part| part == b"\r\n\r\n") {
                    break;
                }
            }
            requests += 1;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{address}/next\r\nContent-Length: 0\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .unwrap();
        }
        requests
    });
    let client = crate::client::http_client(crate::RigProtocol::Chat).unwrap();

    assert!(
        client
            .get(format!("http://{address}/start"))
            .send()
            .await
            .is_err()
    );
    let requests = server.join().unwrap();
    assert!(requests <= 11, "unexpected redirect attempts: {requests}");
}

#[tokio::test]
async fn cross_origin_307_never_connects_to_second_target() {
    assert_cross_origin_redirect_refused("307 Temporary Redirect").await;
}

#[tokio::test]
async fn cross_origin_308_never_connects_to_second_target() {
    assert_cross_origin_redirect_refused("308 Permanent Redirect").await;
}
