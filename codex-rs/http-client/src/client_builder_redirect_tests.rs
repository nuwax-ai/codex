use std::io::Read;
use std::io::Write;
use std::net::TcpListener;
use std::time::Duration;
use std::time::Instant;

use crate::ClientRouteClass;
use crate::HttpClientBuilder;
use crate::HttpClientFactory;
use crate::OutboundProxyPolicy;

fn managed_model_client_factory() -> HttpClientFactory {
    let controller = crate::NetworkPolicyController::default();
    let policy = controller.policy();
    assert!(controller.publish(policy.revision(), crate::DestinationPolicy::Unrestricted));
    HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault).with_network_policy(policy)
}

async fn assert_model_builder_cross_origin_redirect_refused(
    status: &'static str,
    http_client_factory: HttpClientFactory,
) {
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    second.set_nonblocking(true).unwrap();
    let second_address = second.local_addr().unwrap();
    let observer = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_millis(500);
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
    let first_address = first.local_addr().unwrap();
    let redirector = std::thread::spawn(move || {
        let (mut stream, _) = first.accept().unwrap();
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
        stream
            .write_all(
                format!(
                    "HTTP/1.1 {status}\r\nLocation: http://{second_address}/stolen\r\nContent-Length: 0\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
    });
    let url = format!("http://{first_address}/v1/responses");
    let client = HttpClientBuilder::new()
        .with_same_origin_redirects()
        .build_respecting_outbound_proxy_policy(&http_client_factory, &url, ClientRouteClass::Api)
        .unwrap();

    let error = client
        .post(&url)
        .body("synthetic model request")
        .send()
        .await
        .expect_err("cross-origin redirect must fail");
    assert!(error.is_redirect(), "redirect refusal must be terminal");
    redirector.join().unwrap();
    assert_eq!(observer.join().unwrap(), 0);
}

#[tokio::test]
async fn model_client_builder_refuses_cross_origin_307() {
    assert_model_builder_cross_origin_redirect_refused(
        "307 Temporary Redirect",
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    )
    .await;
}

#[tokio::test]
async fn model_client_builder_refuses_cross_origin_308() {
    assert_model_builder_cross_origin_redirect_refused(
        "308 Permanent Redirect",
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    )
    .await;
}

#[tokio::test]
async fn route_aware_model_client_refuses_cross_origin_307_before_connecting() {
    assert_model_builder_cross_origin_redirect_refused(
        "307 Temporary Redirect",
        managed_model_client_factory(),
    )
    .await;
}

#[tokio::test]
async fn route_aware_model_client_refuses_cross_origin_308_before_connecting() {
    assert_model_builder_cross_origin_redirect_refused(
        "308 Permanent Redirect",
        managed_model_client_factory(),
    )
    .await;
}
