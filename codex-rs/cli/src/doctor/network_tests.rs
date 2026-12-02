use codex_http_client::DestinationPolicy;
use codex_http_client::HttpClientFactory;
use codex_http_client::NetworkPolicyController;
use codex_http_client::OutboundProxyPolicy;
use codex_model_provider_info::WireApi;
use pretty_assertions::assert_eq;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;

use super::super::CheckStatus;
use super::super::ProviderAuthReachabilityMode;
use super::super::provider_reachability_check;
use super::super::provider_reachability_plan_from_parts;

#[tokio::test]
async fn provider_reachability_rejects_proxy_authentication_challenges() {
    let proxy = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(407))
        .mount(&proxy)
        .await;
    let plan = provider_reachability_plan_from_parts(
        ProviderAuthReachabilityMode::Chatgpt,
        "openai",
        "OpenAI",
        /*provider_base_url*/ None,
        /*provider_query_params*/ None,
        /*is_amazon_bedrock*/ false,
        &format!("{}/backend-api/", proxy.uri()),
        WireApi::Responses,
    );

    let check = provider_reachability_check(plan).await;
    assert_eq!(check.status, CheckStatus::Fail);
    assert!(
        check
            .details
            .join(" ")
            .contains("proxy authentication required (HTTP 407)")
    );
}

#[tokio::test]
async fn provider_reachability_uses_managed_policy_before_connecting() {
    let server = MockServer::start().await;
    Mock::given(method("HEAD"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let controller = NetworkPolicyController::default();
    let policy = controller.policy();
    controller.publish(
        policy.revision(),
        DestinationPolicy::Restricted {
            allowed_hosts: Default::default(),
        },
    );
    let mut plan = provider_reachability_plan_from_parts(
        ProviderAuthReachabilityMode::NotRequired,
        "custom",
        "Custom",
        Some(&format!("{}/v1", server.uri())),
        None,
        false,
        "https://chatgpt.com/backend-api/",
        WireApi::Responses,
    );
    plan.http_client_factory =
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault).with_network_policy(policy);

    let check = provider_reachability_check(plan).await;

    assert_eq!(check.status, CheckStatus::Fail);
    assert!(
        check
            .details
            .iter()
            .any(|detail| detail.contains("application network policy denied"))
    );
    server.verify().await;
}
