use std::collections::BTreeMap;
use std::collections::BTreeSet;

use codex_app_server_protocol::ModelProviderModelsListParams;
use codex_core::config::Config;
use codex_core::config::ConfigBuilder;
use codex_http_client::DestinationPolicy;
use codex_http_client::NetworkPolicyController;
use tempfile::TempDir;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::header;
use wiremock::matchers::method;
use wiremock::matchers::path;
use wiremock::matchers::query_param;

use super::ModelDiscoveryError;
use super::list_models;

async fn config() -> Config {
    let home = TempDir::new().expect("test Codex home");
    ConfigBuilder::default()
        .codex_home(home.path().to_path_buf())
        .fallback_cwd(Some(home.path().to_path_buf()))
        .build()
        .await
        .expect("test config")
}

fn params(base_url: String) -> ModelProviderModelsListParams {
    ModelProviderModelsListParams {
        base_url,
        headers: BTreeMap::new(),
    }
}

#[tokio::test]
async fn lists_models_with_headers_and_preserves_base_query() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(query_param("tenant", "synthetic"))
        .and(header("x-api-key", "synthetic-key"))
        .and(header("accept", "application/json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "GPT-5-2025-08-07"}, {"id": "step-5-preview"}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let mut request = params(format!("{}/v1?tenant=synthetic", server.uri()));
    request
        .headers
        .insert("X-Api-Key".into(), "synthetic-key".into());

    let response = list_models(&config().await, request)
        .await
        .expect("model listing should succeed");

    assert_eq!(
        response.models,
        Some(vec!["GPT-5-2025-08-07".into(), "step-5-preview".into()])
    );
    server.verify().await;
}

#[tokio::test]
async fn client_errors_mean_no_catalog_filter() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;

    let response = list_models(&config().await, params(format!("{}/v1", server.uri())))
        .await
        .expect("4xx should disable filtering");

    assert_eq!(response.models, None);
    server.verify().await;
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let first = MockServer::start().await;
    let second = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", second.uri()))
        .expect(1)
        .mount(&first)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": []})))
        .expect(0)
        .mount(&second)
        .await;

    let result = list_models(&config().await, params(format!("{}/v1", first.uri()))).await;

    assert!(matches!(result, Err(ModelDiscoveryError::Failed(_))));
    first.verify().await;
    second.verify().await;
}

#[tokio::test]
async fn managed_denial_happens_before_connecting() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let controller = NetworkPolicyController::default();
    let policy = controller.policy();
    controller.publish(
        policy.revision(),
        DestinationPolicy::Restricted {
            allowed_hosts: BTreeSet::new(),
        },
    );
    let mut config = config().await;
    config.application_network_policy = policy;

    let result = list_models(&mut config, params(format!("{}/v1", server.uri()))).await;

    assert!(matches!(result, Err(ModelDiscoveryError::Failed(_))));
    server.verify().await;
}

#[tokio::test]
async fn rejects_userinfo_before_sending() {
    let result = list_models(
        &config().await,
        params("https://user:synthetic@example.com/v1".into()),
    )
    .await;

    assert!(matches!(result, Err(ModelDiscoveryError::InvalidParams(_))));
}

#[tokio::test]
async fn server_errors_and_malformed_listings_fail_explicitly() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(503).set_body_string("unavailable"))
        .expect(1)
        .mount(&server)
        .await;
    let result = list_models(&config().await, params(format!("{}/v1", server.uri()))).await;
    assert!(matches!(result, Err(ModelDiscoveryError::Failed(_))));

    let malformed = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"models": []})))
        .expect(1)
        .mount(&malformed)
        .await;
    let result = list_models(&config().await, params(format!("{}/v1", malformed.uri()))).await;
    assert!(matches!(result, Err(ModelDiscoveryError::Failed(_))));
    server.verify().await;
    malformed.verify().await;
}
