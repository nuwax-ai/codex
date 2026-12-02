use std::time::Duration;

use codex_app_server_protocol::ModelProviderModelsListParams;
use codex_app_server_protocol::ModelProviderModelsListResponse;
use codex_core::config::Config;
use codex_http_client::ClientRouteClass;
use codex_http_client::RouteAwareClientPool;
use codex_model_provider_info::WireApi;
use codex_model_provider_info::create_oss_provider_with_base_url;
use http::HeaderName;
use http::HeaderValue;
use http::Method;
use http::header::ACCEPT;
use serde::Deserialize;
use url::Url;

const LIST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_ERROR_BODY_CHARS: usize = 500;

#[derive(Debug)]
pub(crate) enum ModelDiscoveryError {
    InvalidParams(String),
    Failed(String),
}

pub(crate) async fn list_models(
    config: &Config,
    params: ModelProviderModelsListParams,
) -> Result<ModelProviderModelsListResponse, ModelDiscoveryError> {
    let mut url = Url::parse(&params.base_url)
        .map_err(|_| ModelDiscoveryError::InvalidParams("baseUrl must be a valid URL".into()))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(ModelDiscoveryError::InvalidParams(
            "baseUrl must be an HTTP(S) URL without userinfo or a fragment".into(),
        ));
    }
    let path = url.path().trim_end_matches('/').to_string();
    url.set_path(&format!("{path}/models"));
    url.set_fragment(None);

    let mut provider = create_oss_provider_with_base_url(&params.base_url, WireApi::Responses);
    for (name, value) in &params.headers {
        HeaderName::try_from(name).map_err(|_| {
            ModelDiscoveryError::InvalidParams(format!("invalid header name: {name}"))
        })?;
        HeaderValue::try_from(value).map_err(|_| {
            ModelDiscoveryError::InvalidParams(format!("invalid value for header: {name}"))
        })?;
    }
    provider.http_headers = Some(
        params
            .headers
            .into_iter()
            .map(|(name, value)| (name, value.into()))
            .collect(),
    );
    let mut headers = provider
        .build_header_map()
        .map_err(|error| ModelDiscoveryError::InvalidParams(error.to_string()))?;
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));

    let policy_context = config.application_network_policy.cache_fingerprint();
    let client = RouteAwareClientPool::new_without_redirects_or_request_logging(
        config.http_client_factory(),
        ClientRouteClass::Api,
    );
    let response = client
        .request(Method::GET, url.clone())
        .headers(headers)
        .timeout(LIST_TIMEOUT)
        .send()
        .await
        .map_err(|error| {
            ModelDiscoveryError::Failed(format!(
                "model listing request failed: {}",
                error.without_url()
            ))
        })?;
    let status = response.status();
    if status.is_redirection() {
        return Err(ModelDiscoveryError::Failed(format!(
            "model listing returned HTTP {status}; redirects are not followed"
        )));
    }
    if status.is_client_error() {
        return Ok(ModelProviderModelsListResponse {
            models: None,
            policy_context,
        });
    }
    let body = response.text().await.map_err(|error| {
        ModelDiscoveryError::Failed(format!(
            "model listing response failed: {}",
            error.without_url()
        ))
    })?;
    if !status.is_success() {
        let detail: String = body.chars().take(MAX_ERROR_BODY_CHARS).collect();
        return Err(ModelDiscoveryError::Failed(format!(
            "model listing returned HTTP {status}: {detail}"
        )));
    }
    let listing: GatewayModelListing = serde_json::from_str(&body)
        .map_err(|_| ModelDiscoveryError::Failed("model listing returned malformed JSON".into()))?;
    if listing.data.iter().any(|model| model.id.is_empty()) {
        return Err(ModelDiscoveryError::Failed(
            "model listing contains an empty model id".into(),
        ));
    }
    if config.application_network_policy.cache_fingerprint() != policy_context {
        return Err(ModelDiscoveryError::Failed(
            "application network policy changed during model listing; retry providers/set".into(),
        ));
    }
    Ok(ModelProviderModelsListResponse {
        models: Some(listing.data.into_iter().map(|model| model.id).collect()),
        policy_context,
    })
}

#[derive(Deserialize)]
struct GatewayModelListing {
    data: Vec<GatewayModel>,
}

#[derive(Deserialize)]
struct GatewayModel {
    id: String,
}

#[cfg(test)]
#[path = "model_discovery_tests.rs"]
mod tests;
