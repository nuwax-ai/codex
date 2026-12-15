use super::*;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_absolute_path::AbsolutePathBufGuard;
use pretty_assertions::assert_eq;
use std::num::NonZeroU64;
use tempfile::tempdir;

#[test]
fn runtime_internal_metadata_opt_in_is_not_serialized_or_configurable() {
    let trusted = ModelProviderInfo {
        experimental_bridge: None,
        max_output_tokens: None,
        hosted_results_replay: None,
        anthropic_prompt_caching: None,
        responses_trailing_tool_result_user_turn: None,
        reasoning_effort_levels: None,
        thinking_off: None,
        reasoning_can_disable: None,
        thinking_effort_style: None,
        thinking_inline: None,
        provider_id: None,
        include_internal_metadata: true,
        ..Default::default()
    };
    assert_eq!(
        toml::to_string(&trusted).unwrap(),
        toml::to_string(&ModelProviderInfo::default()).unwrap(),
    );
    assert_eq!(
        toml::from_str::<ModelProviderInfo>("include_internal_metadata = true").unwrap(),
        ModelProviderInfo::default(),
    );
}

#[test]
fn test_api_provider_applies_current_managed_residency() {
    // A credential, so the provider is configured: this test is about header
    // merging, and the no-credential fail-fast is covered separately.
    let info = ModelProviderInfo {
        http_headers: Some(maplit::hashmap! {
            "Authorization".to_string() => "Bearer sk-test".into(),
            "X-OpenAI-Internal-Codex-Residency".to_string() => "eu".into(),
            "x-provider-header".to_string() => "preserved".into(),
        }),
        ..ModelProviderInfo::create_openai_provider(/*base_url*/ None)
    };
    let original_info = info.clone();
    let previous_requirement = read_managed_residency_requirement();
    set_managed_residency_requirement(Some(ResidencyRequirement::Us));
    let managed = info.to_api_provider(/*auth_mode*/ None);
    set_managed_residency_requirement(/*enforce_residency*/ None);
    let unmanaged = info.to_api_provider(/*auth_mode*/ None);
    set_managed_residency_requirement(previous_requirement);

    assert_eq!(
        managed.expect("managed provider should resolve").headers,
        HeaderMap::from_iter([
            (
                HeaderName::from_static(RESIDENCY_HEADER_NAME),
                HeaderValue::from_static("us")
            ),
            (
                HeaderName::from_static("x-provider-header"),
                HeaderValue::from_static("preserved")
            ),
            (
                HeaderName::from_static("authorization"),
                HeaderValue::from_static("Bearer sk-test")
            ),
        ])
    );
    assert_eq!(
        unmanaged
            .expect("unmanaged provider should resolve")
            .headers,
        HeaderMap::from_iter([
            (
                HeaderName::from_static(RESIDENCY_HEADER_NAME),
                HeaderValue::from_static("eu")
            ),
            (
                HeaderName::from_static("x-provider-header"),
                HeaderValue::from_static("preserved")
            ),
            (
                HeaderName::from_static("authorization"),
                HeaderValue::from_static("Bearer sk-test")
            ),
        ])
    );
    assert_eq!(info, original_info);
}

#[test]
fn test_deserialize_ollama_model_provider_toml() {
    let azure_provider_toml = r#"
name = "Ollama"
base_url = "http://localhost:11434/v1"
        "#;
    let expected_provider = ModelProviderInfo {
        name: "Ollama".into(),
        base_url: Some("http://localhost:11434/v1".into()),
        model_catalog_url: None,
        env_key: None,
        env_key_instructions: None,
        experimental_bearer_token: None,
        auth: None,
        gateway_oauth: None,
        aws: None,
        wire_api: WireApi::Responses,
        models: None,
        api_key: None,
        query_params: None,
        http_headers: None,
        env_http_headers: None,
        request_max_retries: None,
        stream_max_retries: None,
        stream_idle_timeout_ms: None,
        websocket_connect_timeout_ms: None,
        requires_openai_auth: false,
        supports_websockets: false,
        supports_standalone_web_search: false,
        capabilities: None,
        project_id: None,
        location: None,
        credential_file: None,
        experimental_bridge: None,
        max_output_tokens: None,
        hosted_results_replay: None,
        anthropic_prompt_caching: None,
        responses_trailing_tool_result_user_turn: None,
        reasoning_effort_levels: None,
        thinking_off: None,
        reasoning_can_disable: None,
        thinking_effort_style: None,
        thinking_inline: None,
        provider_id: None,
        include_internal_metadata: false,
    };

    let provider: ModelProviderInfo = toml::from_str(azure_provider_toml).unwrap();
    assert_eq!(expected_provider, provider);
}

#[test]
fn test_deserialize_azure_model_provider_toml() {
    let azure_provider_toml = r#"
name = "Azure"
base_url = "https://xxxxx.openai.azure.com/openai"
env_key = "AZURE_OPENAI_API_KEY"
query_params = { api-version = "2025-04-01-preview" }
        "#;
    let expected_provider = ModelProviderInfo {
        name: "Azure".into(),
        base_url: Some("https://xxxxx.openai.azure.com/openai".into()),
        model_catalog_url: None,
        env_key: Some("AZURE_OPENAI_API_KEY".into()),
        env_key_instructions: None,
        experimental_bearer_token: None,
        auth: None,
        gateway_oauth: None,
        aws: None,
        wire_api: WireApi::Responses,
        models: None,
        api_key: None,
        query_params: Some(maplit::hashmap! {
            "api-version".to_string() => "2025-04-01-preview".into(),
        }),
        http_headers: None,
        env_http_headers: None,
        request_max_retries: None,
        stream_max_retries: None,
        stream_idle_timeout_ms: None,
        websocket_connect_timeout_ms: None,
        requires_openai_auth: false,
        supports_websockets: false,
        supports_standalone_web_search: false,
        capabilities: None,
        project_id: None,
        location: None,
        credential_file: None,
        experimental_bridge: None,
        max_output_tokens: None,
        hosted_results_replay: None,
        anthropic_prompt_caching: None,
        responses_trailing_tool_result_user_turn: None,
        reasoning_effort_levels: None,
        thinking_off: None,
        reasoning_can_disable: None,
        thinking_effort_style: None,
        thinking_inline: None,
        provider_id: None,
        include_internal_metadata: false,
    };

    let provider: ModelProviderInfo = toml::from_str(azure_provider_toml).unwrap();
    assert_eq!(expected_provider, provider);
}

#[test]
fn test_deserialize_example_model_provider_toml() {
    let azure_provider_toml = r#"
name = "Example"
base_url = "https://example.com"
env_key = "API_KEY"
http_headers = { "X-Example-Header" = "example-value" }
env_http_headers = { "X-Example-Env-Header" = "EXAMPLE_ENV_VAR" }
supports_standalone_web_search = true
        "#;
    let expected_provider = ModelProviderInfo {
        name: "Example".into(),
        base_url: Some("https://example.com".into()),
        model_catalog_url: None,
        env_key: Some("API_KEY".into()),
        env_key_instructions: None,
        experimental_bearer_token: None,
        auth: None,
        gateway_oauth: None,
        aws: None,
        wire_api: WireApi::Responses,
        models: None,
        api_key: None,
        query_params: None,
        http_headers: Some(maplit::hashmap! {
            "X-Example-Header".to_string() => "example-value".into(),
        }),
        env_http_headers: Some(maplit::hashmap! {
            "X-Example-Env-Header".to_string() => "EXAMPLE_ENV_VAR".to_string(),
        }),
        request_max_retries: None,
        stream_max_retries: None,
        stream_idle_timeout_ms: None,
        websocket_connect_timeout_ms: None,
        requires_openai_auth: false,
        supports_websockets: false,
        supports_standalone_web_search: true,
        capabilities: None,
        project_id: None,
        location: None,
        credential_file: None,
        experimental_bridge: None,
        max_output_tokens: None,
        hosted_results_replay: None,
        anthropic_prompt_caching: None,
        responses_trailing_tool_result_user_turn: None,
        reasoning_effort_levels: None,
        thinking_off: None,
        reasoning_can_disable: None,
        thinking_effort_style: None,
        thinking_inline: None,
        provider_id: None,
        include_internal_metadata: false,
    };

    let provider: ModelProviderInfo = toml::from_str(azure_provider_toml).unwrap();
    assert_eq!(expected_provider, provider);
}

#[test]
fn test_deserialize_chat_wire_api_is_accepted_under_the_fork() {
    // Fork (nuwax-codex): upstream removed `wire_api = "chat"` (discussion
    // #7782), but the fork's model bridges serve Chat Completions and
    // Anthropic for third-party vendors, so all three wires stay valid.
    let provider_toml = r#"
name = "OpenAI using Chat Completions"
base_url = "https://api.openai.com/v1"
env_key = "OPENAI_API_KEY"
wire_api = "chat"
        "#;

    let provider: ModelProviderInfo = toml::from_str(provider_toml).unwrap();
    assert_eq!(provider.wire_api, WireApi::Chat);
}

#[test]
fn test_deserialize_websocket_connect_timeout() {
    let provider_toml = r#"
name = "OpenAI"
base_url = "https://api.openai.com/v1"
websocket_connect_timeout_ms = 15000
supports_websockets = true
        "#;

    let provider: ModelProviderInfo = toml::from_str(provider_toml).unwrap();
    assert_eq!(provider.websocket_connect_timeout_ms, Some(15_000));
}

#[test]
fn test_personal_access_token_uses_chatgpt_codex_base_url() {
    let api_provider = ModelProviderInfo::create_openai_provider(/*base_url*/ None)
        .to_api_provider(Some(AuthMode::PersonalAccessToken))
        .expect("OpenAI provider should build API provider");

    assert_eq!(api_provider.base_url, CHATGPT_CODEX_BASE_URL);
}

#[test]
fn test_header_auth_uses_chatgpt_codex_base_url() {
    let api_provider = ModelProviderInfo::create_openai_provider(/*base_url*/ None)
        .to_api_provider(Some(AuthMode::Headers))
        .expect("OpenAI provider should build API provider");

    assert_eq!(api_provider.base_url, CHATGPT_CODEX_BASE_URL);
}

#[test]
fn codex_backend_routes_require_codex_base_url() {
    for (base_url, expected) in [
        (None, true),
        (Some(CHATGPT_CODEX_BASE_URL), true),
        (Some("https://chatgpt-staging.com/backend-api/codex/"), true),
        (Some("https://backend.example.com/api/codex"), false),
        (Some("https://backend.example.com/api/codex/"), false),
        (Some("https://proxy.example.com/v1"), false),
    ] {
        let provider = ModelProviderInfo::create_openai_provider(base_url.map(str::to_owned));
        assert_eq!(provider.supports_codex_backend_routes(), expected);
    }
}

#[test]
fn first_party_auth_path_requires_an_openai_operated_origin() {
    // Fork (2026-12-04): `openai_base_url` pointing at a self-hosted gateway keeps
    // `requires_openai_auth`, so the origin must decide whether saved ChatGPT
    // credentials and ChatGPT-managed configuration may be activated.
    for (base_url, expected) in [
        (None, true),
        (Some("https://api.openai.com/v1"), true),
        (Some("https://chatgpt.com/backend-api/codex"), true),
        (Some("https://chat.openai.com/backend-api"), true),
        (Some("https://chatgpt-staging.com/backend-api"), true),
        (Some("https://gateway.internal.example/v1"), false),
        (Some("http://127.0.0.1:18080/v1"), false),
        (Some("http://api.openai.com/v1"), false),
        (Some("https://evilchatgpt.com/backend-api"), false),
        (Some("https://api.openai.com.example.test/v1"), false),
        (Some("https://api.openai.com:8443/v1"), false),
    ] {
        let provider = ModelProviderInfo::create_openai_provider(base_url.map(str::to_owned));
        assert_eq!(
            provider.uses_first_party_auth_path(),
            expected,
            "{base_url:?}"
        );
    }
}

#[test]
fn first_party_auth_path_still_rejects_credential_overrides() {
    let mut provider = ModelProviderInfo::create_openai_provider(None);
    assert!(provider.uses_first_party_auth_path());

    provider.api_key = Some("synthetic".into());
    assert!(!provider.uses_first_party_auth_path());

    let mut provider = ModelProviderInfo::create_openai_provider(None);
    provider.env_key = Some("GATEWAY_KEY".to_string());
    assert!(!provider.uses_first_party_auth_path());

    let mut provider = ModelProviderInfo::create_openai_provider(None);
    provider.requires_openai_auth = false;
    assert!(!provider.uses_first_party_auth_path());
}

#[test]
fn test_uses_openai_actor_authorization() {
    let mut provider = ModelProviderInfo {
        http_headers: Some(maplit::hashmap! {
            "X-OpenAI-Actor-Authorization".to_string() => "actor-token".into(),
        }),
        ..ModelProviderInfo::default()
    };
    assert!(provider.uses_openai_actor_authorization());

    provider.http_headers = None;
    assert!(!provider.uses_openai_actor_authorization());

    provider.http_headers = Some(maplit::hashmap! {
        OPENAI_ACTOR_AUTHORIZATION_HEADER.to_string() => "  ".into(),
    });
    assert!(!provider.uses_openai_actor_authorization());

    provider.http_headers = Some(maplit::hashmap! {
        OPENAI_ACTOR_AUTHORIZATION_HEADER.to_string() => "actor-token".into(),
    });
    provider.requires_openai_auth = true;
    assert!(!provider.uses_openai_actor_authorization());
}

#[test]
fn test_deserialize_provider_auth_config_defaults() {
    let base_dir = tempdir().unwrap();
    let provider_toml = r#"
name = "Corp"

[auth]
command = "./scripts/print-token"
args = ["--format=text"]
        "#;

    let provider: ModelProviderInfo = {
        let _guard = AbsolutePathBufGuard::new(base_dir.path());
        toml::from_str(provider_toml).unwrap()
    };

    assert_eq!(
        provider.auth,
        Some(ModelProviderAuthInfo {
            command: "./scripts/print-token".to_string(),
            args: vec!["--format=text".into()],
            timeout_ms: NonZeroU64::new(5_000).unwrap(),
            refresh_interval_ms: 300_000,
            cwd: AbsolutePathBuf::resolve_path_against_base(".", base_dir.path()),
        })
    );
}

#[test]
fn test_deserialize_provider_aws_config() {
    let provider_toml = r#"
name = "Amazon Bedrock"
base_url = "https://bedrock.example.com/v1"

[aws]
region = "us-west-2"

[aws.credential_export]
command = "aws-vault"
args = ["--profile", "codex-bedrock"]

[aws.auth_refresh]
command = "aws"
args = ["login", "--profile", "codex-bedrock"]
        "#;

    let provider: ModelProviderInfo = toml::from_str(provider_toml).unwrap();

    assert_eq!(
        provider.aws,
        Some(ModelProviderAwsAuthInfo {
            profile: None,
            region: Some("us-west-2".to_string()),
            credential_export: Some(AwsCredentialExportConfig {
                command: "aws-vault".to_string(),
                args: vec!["--profile".into(), "codex-bedrock".into()],
                timeout_ms: NonZeroU64::new(30_000).expect("timeout should be non-zero"),
            }),
            auth_refresh: Some(AwsAuthRefreshConfig {
                command: "aws".to_string(),
                args: vec!["login".into(), "--profile".into(), "codex-bedrock".into()],
                timeout_ms: NonZeroU64::new(300_000).expect("timeout should be non-zero"),
            }),
        })
    );
}

#[test]
fn test_create_amazon_bedrock_provider() {
    assert_eq!(
        ModelProviderInfo::create_amazon_bedrock_provider(/*aws*/ None),
        ModelProviderInfo {
            name: "Amazon Bedrock".to_string(),
            base_url: None,
            model_catalog_url: None,
            env_key: None,
            env_key_instructions: None,
            experimental_bearer_token: None,
            auth: None,
            gateway_oauth: None,
            aws: Some(ModelProviderAwsAuthInfo {
                profile: None,
                region: None,
                credential_export: None,
                auth_refresh: None,
            }),
            wire_api: WireApi::Responses,
            models: None,
            api_key: None,
            query_params: None,
            http_headers: Some(maplit::hashmap! {
                AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_HEADER.to_string() =>
                    AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_VALUE.into(),
            }),
            env_http_headers: None,
            request_max_retries: None,
            stream_max_retries: None,
            stream_idle_timeout_ms: None,
            websocket_connect_timeout_ms: None,
            requires_openai_auth: false,
            supports_websockets: false,
            supports_standalone_web_search: false,
            capabilities: None,
            project_id: None,
            location: None,
            credential_file: None,
            experimental_bridge: None,
            max_output_tokens: None,
            hosted_results_replay: None,
            anthropic_prompt_caching: None,
            responses_trailing_tool_result_user_turn: None,
            reasoning_effort_levels: None,
            thinking_off: None,
            reasoning_can_disable: None,
            thinking_effort_style: None,
            thinking_inline: None,
            provider_id: None,
            include_internal_metadata: false,
        }
    );
}

#[test]
fn test_create_amazon_bedrock_runtime_provider() {
    let mut expected = ModelProviderInfo::create_amazon_bedrock_provider(/*aws*/ None);
    expected.name = "Amazon Bedrock Runtime".to_string();
    // Fork pins the runtime provider id; the mantle header stays set
    // (upstream behavior).
    expected.provider_id = Some(AMAZON_BEDROCK_RUNTIME_PROVIDER_ID.to_string());

    assert_eq!(
        ModelProviderInfo::create_amazon_bedrock_runtime_provider(/*aws*/ None),
        expected
    );
}

#[test]
fn test_create_amazon_bedrock_runtime_provider_with_aws_configuration() {
    let provider =
        ModelProviderInfo::create_amazon_bedrock_runtime_provider(Some(ModelProviderAwsAuthInfo {
            profile: Some("runtime-profile".to_string()),
            region: Some("us-west-2".to_string()),
            credential_export: None,
            auth_refresh: None,
        }));

    assert_eq!(
        (
            provider.name.as_str(),
            provider.aws,
            provider.http_headers,
            provider.supports_standalone_web_search,
        ),
        (
            "Amazon Bedrock Runtime",
            Some(ModelProviderAwsAuthInfo {
                profile: Some("runtime-profile".to_string()),
                region: Some("us-west-2".to_string()),
                credential_export: None,
                auth_refresh: None,
            }),
            Some(maplit::hashmap! {
                AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_HEADER.to_string() =>
                    AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_VALUE.into(),
            }),
            false,
        )
    );
}

fn provider_auth_for_test() -> ModelProviderAuthInfo {
    ModelProviderAuthInfo {
        command: "token-fetcher".to_string(),
        args: vec!["fetch".into()],
        timeout_ms: NonZeroU64::new(5_000).expect("timeout should be non-zero"),
        refresh_interval_ms: 300_000,
        cwd: std::env::current_dir()
            .expect("current directory should be available")
            .try_into()
            .expect("current directory should be absolute"),
    }
}

#[test]
fn test_amazon_bedrock_providers_add_mantle_client_agent_header() {
    for provider in [
        ModelProviderInfo::create_amazon_bedrock_provider(/*aws*/ None),
        ModelProviderInfo::create_amazon_bedrock_runtime_provider(/*aws*/ None),
    ] {
        let api_provider = provider
            .to_api_provider(/*auth_mode*/ None)
            .expect("Amazon Bedrock provider should build API provider");

        assert_eq!(
            api_provider
                .headers
                .get(AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some(AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_VALUE),
            "provider: {}",
            provider.name
        );
    }
}

#[test]
fn test_built_in_model_providers_include_amazon_bedrock_endpoints() {
    let providers = built_in_model_providers(/*openai_base_url*/ None);

    assert_eq!(
        [
            AMAZON_BEDROCK_PROVIDER_ID,
            AMAZON_BEDROCK_RUNTIME_PROVIDER_ID
        ]
        .into_iter()
        .map(|provider_id| {
            providers
                .get(provider_id)
                .map(ModelProviderInfo::is_amazon_bedrock)
        })
        .collect::<Vec<_>>(),
        vec![Some(true), Some(true)]
    );
}

#[test]
fn test_built_in_model_providers_include_amazon_bedrock_runtime() {
    let providers = built_in_model_providers(/*openai_base_url*/ None);
    let runtime = providers
        .get(AMAZON_BEDROCK_RUNTIME_PROVIDER_ID)
        .expect("Amazon Bedrock Runtime provider should be built in");

    assert!(runtime.is_amazon_bedrock());
    assert!(runtime.is_amazon_bedrock_runtime());
    assert!(
        !providers
            .get(AMAZON_BEDROCK_PROVIDER_ID)
            .expect("Amazon Bedrock provider should be built in")
            .is_amazon_bedrock_runtime()
    );
}

#[test]
fn test_merge_configured_model_providers_adds_custom_provider() {
    let custom_provider = ModelProviderInfo {
        name: "Custom".to_string(),
        base_url: Some("https://example.com/v1".to_string()),
        ..ModelProviderInfo::default()
    };
    let configured_model_providers =
        std::collections::HashMap::from([("custom".to_string(), custom_provider.clone())]);

    let mut expected = built_in_model_providers(/*openai_base_url*/ None);
    // The merge stamps every entry with its config key.
    let mut stamped = custom_provider;
    stamped.provider_id = Some("custom".to_string());
    expected.insert("custom".to_string(), stamped);

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Ok(expected)
    );
}

#[test]
fn test_merge_configured_model_providers_applies_amazon_bedrock_aws_override() {
    let credential_export = AwsCredentialExportConfig {
        command: "aws-vault".to_string(),
        args: vec!["export".into(), "codex-bedrock".into()],
        timeout_ms: NonZeroU64::new(30_000).expect("timeout should be non-zero"),
    };
    let auth_refresh = AwsAuthRefreshConfig {
        command: "aws".to_string(),
        args: vec!["login".into(), "--profile".into(), "codex-bedrock".into()],
        timeout_ms: NonZeroU64::new(10_000).expect("timeout should be non-zero"),
    };
    let configured_model_providers = std::collections::HashMap::from([(
        AMAZON_BEDROCK_PROVIDER_ID.to_string(),
        ModelProviderInfo {
            aws: Some(ModelProviderAwsAuthInfo {
                profile: None,
                region: Some("us-west-2".to_string()),
                credential_export: Some(credential_export.clone()),
                auth_refresh: Some(auth_refresh.clone()),
            }),
            ..ModelProviderInfo::default()
        },
    )]);

    let mut expected = built_in_model_providers(/*openai_base_url*/ None);
    expected
        .get_mut(AMAZON_BEDROCK_PROVIDER_ID)
        .expect("Amazon Bedrock provider should be built in")
        .aws = Some(ModelProviderAwsAuthInfo {
        profile: None,
        region: Some("us-west-2".to_string()),
        credential_export: Some(credential_export),
        auth_refresh: Some(auth_refresh),
    });

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Ok(expected)
    );
}

#[test]
fn test_merge_configured_model_providers_applies_runtime_overrides_independently() {
    let runtime_aws = ModelProviderAwsAuthInfo {
        profile: Some("runtime-profile".to_string()),
        region: Some("eu-west-1".to_string()),
        credential_export: None,
        auth_refresh: None,
    };
    let configured_model_providers = std::collections::HashMap::from([(
        AMAZON_BEDROCK_RUNTIME_PROVIDER_ID.to_string(),
        ModelProviderInfo {
            base_url: Some("https://runtime.example.com/openai/v1".to_string()),
            aws: Some(runtime_aws.clone()),
            ..ModelProviderInfo::default()
        },
    )]);
    let mut expected = built_in_model_providers(/*openai_base_url*/ None);
    let expected_runtime = expected
        .get_mut(AMAZON_BEDROCK_RUNTIME_PROVIDER_ID)
        .expect("Amazon Bedrock Runtime provider should be built in");
    expected_runtime.base_url = Some("https://runtime.example.com/openai/v1".to_string());
    expected_runtime.aws = Some(runtime_aws);

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Ok(expected)
    );
}

#[test]
fn test_merge_configured_model_providers_applies_amazon_bedrock_transport_overrides() {
    let auth = provider_auth_for_test();
    let configured_model_providers = std::collections::HashMap::from([(
        AMAZON_BEDROCK_PROVIDER_ID.to_string(),
        ModelProviderInfo {
            base_url: Some("https://proxy.example.com/v1".to_string()),
            auth: Some(auth.clone()),
            aws: Some(ModelProviderAwsAuthInfo {
                profile: Some("codex-bedrock".to_string()),
                region: Some("us-west-2".to_string()),
                credential_export: None,
                auth_refresh: None,
            }),
            http_headers: Some(maplit::hashmap! {
                "x-example-header".to_string() => "value".into(),
            }),
            ..ModelProviderInfo::default()
        },
    )]);

    let mut expected = built_in_model_providers(/*openai_base_url*/ None);
    let expected_provider = expected
        .get_mut(AMAZON_BEDROCK_PROVIDER_ID)
        .expect("Amazon Bedrock provider should be built in");
    expected_provider.base_url = Some("https://proxy.example.com/v1".to_string());
    expected_provider.auth = Some(auth);
    expected_provider.aws = Some(ModelProviderAwsAuthInfo {
        profile: Some("codex-bedrock".to_string()),
        region: Some("us-west-2".to_string()),
        credential_export: None,
        auth_refresh: None,
    });
    expected_provider
        .http_headers
        .get_or_insert_default()
        .insert("x-example-header".to_string(), "value".into());

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Ok(expected)
    );
}

#[test]
fn test_merge_configured_model_providers_applies_gcp_transport_overrides() {
    let auth = provider_auth_for_test();
    let credential_file = std::env::current_dir().unwrap().join("adc.json");
    let configured_model_providers = std::collections::HashMap::from([(
        GCP_PROVIDER_ID.to_string(),
        ModelProviderInfo {
            base_url: Some("https://vertex.example.com/v1".to_string()),
            project_id: Some("configured-project".to_string()),
            location: Some("us-east4".to_string()),
            auth: Some(auth.clone()),
            credential_file: Some(credential_file.clone()),
            http_headers: Some(maplit::hashmap! {
                "x-example-header".to_string() => "value".into(),
            }),
            ..ModelProviderInfo::default()
        },
    )]);

    let mut expected = built_in_model_providers(/*openai_base_url*/ None);
    let provider = expected
        .get_mut(GCP_PROVIDER_ID)
        .expect("GCP provider should be built in");
    provider.base_url = Some("https://vertex.example.com/v1".to_string());
    provider.project_id = Some("configured-project".to_string());
    provider.location = Some("us-east4".to_string());
    provider.auth = Some(auth);
    provider.credential_file = Some(credential_file);
    provider.http_headers = Some(maplit::hashmap! {
        "x-example-header".to_string() => "value".into(),
    });

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Ok(expected)
    );
}

#[test]
fn test_merge_configured_model_providers_applies_gcp_endpoint_override() {
    let configured_model_providers = std::collections::HashMap::from([(
        GCP_PROVIDER_ID.to_string(),
        ModelProviderInfo {
            base_url: Some("https://vertex.example.com/v1".to_string()),
            ..ModelProviderInfo::default()
        },
    )]);
    let mut expected = built_in_model_providers(/*openai_base_url*/ None);
    expected
        .get_mut(GCP_PROVIDER_ID)
        .expect("GCP provider should be built in")
        .base_url = Some("https://vertex.example.com/v1".to_string());

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Ok(expected)
    );
}

#[test]
fn test_merge_configured_gcp_rejects_relative_credential_file() {
    for credential_file in ["", "adc.json", "../adc.json"] {
        let provider = ModelProviderInfo {
            credential_file: Some(credential_file.into()),
            ..ModelProviderInfo::create_gcp_provider()
        };
        assert_eq!(
            provider.validate(),
            Err("provider credential_file must be an absolute path".to_string()),
        );

        let overrides = HashMap::from([(
            GCP_PROVIDER_ID.to_string(),
            ModelProviderInfo {
                credential_file: Some(credential_file.into()),
                ..Default::default()
            },
        )]);

        assert_eq!(
            merge_configured_model_providers(
                built_in_model_providers(/*openai_base_url*/ None),
                overrides,
            ),
            Err(
                "model_providers.gcp provider credential_file must be an absolute path".to_string()
            ),
        );
    }
}

#[test]
fn test_merge_configured_model_providers_rejects_amazon_bedrock_non_default_fields() {
    let configured_model_providers = std::collections::HashMap::from([(
        AMAZON_BEDROCK_PROVIDER_ID.to_string(),
        ModelProviderInfo {
            name: "Custom Bedrock".to_string(),
            aws: Some(ModelProviderAwsAuthInfo {
                profile: Some("codex-bedrock".to_string()),
                region: None,
                credential_export: None,
                auth_refresh: None,
            }),
            ..ModelProviderInfo::default()
        },
    )]);

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Err(
            "model_providers.amazon-bedrock only supports changing `base_url`, `auth`, `http_headers`, `aws.profile`, `aws.region`, `aws.credential_export`, and `aws.auth_refresh`; other non-default provider fields are not supported"
                .to_string()
        )
    );
}

#[test]
fn test_merge_configured_model_providers_allows_amazon_bedrock_default_fields() {
    let configured_model_providers = std::collections::HashMap::from([(
        AMAZON_BEDROCK_PROVIDER_ID.to_string(),
        ModelProviderInfo {
            aws: Some(ModelProviderAwsAuthInfo {
                profile: None,
                region: None,
                credential_export: None,
                auth_refresh: None,
            }),
            wire_api: WireApi::Responses,
            models: None,
            api_key: None,
            ..ModelProviderInfo::default()
        },
    )]);

    assert_eq!(
        merge_configured_model_providers(
            built_in_model_providers(/*openai_base_url*/ None),
            configured_model_providers,
        ),
        Ok(built_in_model_providers(/*openai_base_url*/ None))
    );
}

#[test]
fn test_validate_provider_aws_rejects_conflicting_auth() {
    let provider = ModelProviderInfo {
        aws: Some(ModelProviderAwsAuthInfo {
            profile: None,
            region: None,
            credential_export: None,
            auth_refresh: None,
        }),
        env_key: Some("AWS_BEARER_TOKEN_BEDROCK".to_string()),
        supports_websockets: false,
        ..ModelProviderInfo::create_openai_provider(/*base_url*/ None)
    };

    assert_eq!(
        provider.validate(),
        Err("provider aws cannot be combined with env_key, requires_openai_auth".to_string())
    );
}

#[test]
fn test_validate_provider_aws_rejects_websockets() {
    let provider = ModelProviderInfo {
        aws: Some(ModelProviderAwsAuthInfo {
            profile: None,
            region: None,
            credential_export: None,
            auth_refresh: None,
        }),
        requires_openai_auth: false,
        supports_websockets: true,
        ..ModelProviderInfo::create_openai_provider(/*base_url*/ None)
    };

    assert_eq!(
        provider.validate(),
        Err("provider aws cannot be combined with supports_websockets".to_string())
    );
}

#[test]
fn test_validate_provider_aws_auth_refresh_command() {
    for (command, expected) in [
        (
            "  ",
            Err("provider aws.auth_refresh.command must not be empty".to_string()),
        ),
        (
            "other-command",
            Err("provider aws.auth_refresh.command must be `aws`".to_string()),
        ),
        ("aws", Ok(())),
    ] {
        let provider =
            ModelProviderInfo::create_amazon_bedrock_provider(Some(ModelProviderAwsAuthInfo {
                profile: None,
                region: None,
                credential_export: None,
                auth_refresh: Some(AwsAuthRefreshConfig {
                    command: command.to_string(),
                    args: Vec::new(),
                    timeout_ms: NonZeroU64::new(300_000).expect("timeout should be non-zero"),
                }),
            }));

        assert_eq!(provider.validate(), expected);
    }
}

#[test]
fn test_validate_provider_aws_credential_export_command() {
    let absolute_command = std::env::current_exe()
        .expect("current executable should have a path")
        .to_string_lossy()
        .into_owned();
    for (command, expected) in [
        (
            String::new(),
            Err("provider aws.credential_export.command must not be empty".to_string()),
        ),
        (
            "  ".to_string(),
            Err("provider aws.credential_export.command must not be empty".to_string()),
        ),
        ("aws-vault".to_string(), Ok(())),
        (absolute_command, Ok(())),
        (
            "./scripts/export-credentials".to_string(),
            Err(
                "provider aws.credential_export.command must be an absolute path or a bare executable name"
                    .to_string(),
            ),
        ),
        (
            "scripts/export-credentials".to_string(),
            Err(
                "provider aws.credential_export.command must be an absolute path or a bare executable name"
                    .to_string(),
            ),
        ),
        (
            "scripts/.".to_string(),
            Err(
                "provider aws.credential_export.command must be an absolute path or a bare executable name"
                    .to_string(),
            ),
        ),
    ] {
        let mut provider =
            ModelProviderInfo::create_amazon_bedrock_provider(Some(ModelProviderAwsAuthInfo {
                profile: None,
                region: Some("us-west-2".to_string()),
                credential_export: Some(AwsCredentialExportConfig {
                    command,
                    args: vec!["--secret-argument".into()],
                    timeout_ms: NonZeroU64::new(30_000).expect("timeout should be non-zero"),
                }),
                auth_refresh: Some(AwsAuthRefreshConfig {
                    command: "aws".to_string(),
                    args: Vec::new(),
                    timeout_ms: NonZeroU64::new(300_000).expect("timeout should be non-zero"),
                }),
            }));

        assert_eq!(provider.validate(), expected);
        if expected.is_ok() {
            provider.aws.as_mut().expect("AWS config").profile = Some("codex-bedrock".to_string());
            assert_eq!(
                provider.validate(),
                Err("provider aws.credential_export cannot be combined with aws.profile".to_string()),
            );
        }
        let export = provider
            .aws
            .as_ref()
            .and_then(|aws| aws.credential_export.as_ref())
            .expect("credential export should be configured");
        assert!(!format!("{export:?}").contains("--secret-argument"));
    }
}

#[test]
fn test_deserialize_provider_auth_config_allows_zero_refresh_interval() {
    let base_dir = tempdir().unwrap();
    let provider_toml = r#"
name = "Corp"

[auth]
command = "./scripts/print-token"
refresh_interval_ms = 0
        "#;

    let provider: ModelProviderInfo = {
        let _guard = AbsolutePathBufGuard::new(base_dir.path());
        toml::from_str(provider_toml).unwrap()
    };

    let auth = provider.auth.expect("auth config should deserialize");
    assert_eq!(auth.refresh_interval_ms, 0);
    assert_eq!(auth.refresh_interval(), None);
}

#[test]
fn model_catalog_url_deserializes_without_changing_inference_routing() {
    let provider: ModelProviderInfo = toml::from_str(
        r#"
name = "Gateway"
base_url = "https://gateway.example/v1"
model_catalog_url = "https://gateway.example/codex/catalog?token=catalog-secret"
"#,
    )
    .unwrap();
    assert!(!format!("{provider:?}").contains("catalog-secret"));
    assert_eq!(
        provider,
        ModelProviderInfo {
            name: "Gateway".to_string(),
            base_url: Some("https://gateway.example/v1".to_string()),
            model_catalog_url: Some(
                "https://gateway.example/codex/catalog?token=catalog-secret".into()
            ),
            ..ModelProviderInfo::default()
        }
    );
    assert_eq!(
        provider
            .to_api_provider(Some(AuthMode::ApiKey))
            .unwrap()
            .base_url,
        "https://gateway.example/v1"
    );
}

#[test]
fn builtin_openai_catalog_override_preserves_inference_and_identity() {
    for inference_url in [None, Some("https://us.api.openai.com/v1")] {
        for catalog_url in [None, Some("https://chatgpt.com/backend-api/codex/models")] {
            let configured: ModelProviderInfo = toml::from_str(&format!(
                "name = \"Ignored name\"\nbase_url = \"https://ignored.example/v1\"\nrequires_openai_auth = false\n{}",
                catalog_url.map(|url| format!("model_catalog_url = {url:?}")).unwrap_or_default()
            )).unwrap();
            let builtins = built_in_model_providers(inference_url.map(str::to_owned));
            let mut expected = builtins.clone();
            expected.get_mut("openai").unwrap().model_catalog_url = catalog_url.map(Into::into);
            assert_eq!(
                merge_configured_model_providers(
                    builtins,
                    HashMap::from([("openai".to_string(), configured)]),
                )
                .unwrap(),
                expected,
            );
        }
    }
}

#[test]
fn builtin_openai_catalog_rejects_untrusted_destinations() {
    for url in [
        "http://chatgpt.com/backend-api/codex/models",
        "https://chatgpt.com.evil.example/models",
        "https://evilchatgpt.com/models",
        "https://api.openai.com/v1/models",
        "https://example.com/models?secret=do-not-log",
        "https://user:secret@chatgpt.com/models",
        "/models",
        "not a URL",
    ] {
        let provider = ModelProviderInfo {
            model_catalog_url: Some(url.into()),
            ..Default::default()
        };
        assert_eq!(
            merge_configured_model_providers(
                built_in_model_providers(/*openai_base_url*/ None),
                HashMap::from([("openai".to_string(), provider.clone())]),
            )
            .unwrap_err(),
            "model_providers.openai.model_catalog_url must use an allowed ChatGPT host. If you need to use a 3rd party host, configure a custom model_provider",
        );
        let mut expected = built_in_model_providers(/*openai_base_url*/ None);
        // The merge stamps every entry with its config key.
        let mut stamped = provider.clone();
        stamped.provider_id = Some("custom".to_string());
        expected.insert("custom".into(), stamped);
        assert_eq!(
            merge_configured_model_providers(
                built_in_model_providers(/*openai_base_url*/ None),
                HashMap::from([("custom".into(), provider)]),
            )
            .unwrap(),
            expected,
        );
    }
}

#[test]
fn builtin_openai_catalog_accepts_existing_chatgpt_hosts() {
    for host in [
        "chatgpt.com",
        "gov.chatgpt.com",
        "chat.openai.com",
        "chatgpt-staging.com",
        "api.chatgpt-staging.com",
        "CHATGPT.COM",
    ] {
        let url = format!("https://{host}/backend-api/codex/models");
        let provider = ModelProviderInfo {
            model_catalog_url: Some(url.clone().into()),
            ..Default::default()
        };
        let mut expected = built_in_model_providers(/*openai_base_url*/ None);
        expected.get_mut("openai").unwrap().model_catalog_url = Some(url.into());
        assert_eq!(
            merge_configured_model_providers(
                built_in_model_providers(/*openai_base_url*/ None),
                HashMap::from([("openai".into(), provider)]),
            )
            .unwrap(),
            expected
        );
    }
}

#[test]
fn cyber_access_program_capability_uses_provider_identity_and_explicit_overrides() {
    for provider_id in [
        OPENAI_PROVIDER_ID,
        "proxy",
        AMAZON_BEDROCK_PROVIDER_ID,
        GCP_PROVIDER_ID,
    ] {
        for configured in [None, Some(false), Some(true)] {
            // A custom provider cannot gain the default by copying OpenAI's display name.
            let config = match configured {
                Some(enabled) => format!(
                    "name = \"OpenAI\"\n[capabilities]\ncyber_access_programs = {enabled}\n"
                ),
                None => "name = \"OpenAI\"\n".to_owned(),
            };
            let provider: ModelProviderInfo = toml::from_str(&config).unwrap();
            assert_eq!(
                provider.supports_cyber_access_programs(provider_id),
                configured.unwrap_or(provider_id == OPENAI_PROVIDER_ID),
            );
            let round_trip: ModelProviderInfo =
                toml::from_str(&toml::to_string(&provider).unwrap()).unwrap();
            assert_eq!(round_trip, provider);
        }
    }
}

#[test]
fn models_declaration_parses_and_round_trips() {
    let provider: ModelProviderInfo =
        toml::from_str("name = \"Xiaomi MiMo\"\nmodels = [\"mimo-v2.6-flash\", \"mimo-v2.5\"]\n")
            .unwrap();
    assert_eq!(
        provider.models,
        Some(vec!["mimo-v2.6-flash".to_string(), "mimo-v2.5".to_string()])
    );
    // Absence keeps the None default (existing behavior untouched).
    let bare: ModelProviderInfo = toml::from_str("name = \"Bare\"\n").unwrap();
    assert_eq!(bare.models, None);
    // Round trip preserves the declaration.
    let round_trip: ModelProviderInfo =
        toml::from_str(&toml::to_string(&provider).unwrap()).unwrap();
    assert_eq!(round_trip, provider);
}

#[test]
fn models_declaration_rejects_empty_list_blank_and_duplicate_slugs() {
    let mut provider = ModelProviderInfo::default();
    provider.name = "Test".into();

    provider.models = Some(Vec::new());
    let err = provider.validate().unwrap_err();
    assert!(err.contains("at least one model slug"), "{err}");

    provider.models = Some(vec!["glm-5.3-flash".into(), " ".into()]);
    let err = provider.validate().unwrap_err();
    assert!(err.contains("empty slugs"), "{err}");

    // Slug comparison is case-insensitive: same model under display casing is
    // still a duplicate.
    provider.models = Some(vec!["glm-5.3-flash".into(), "GLM-5.3-Flash".into()]);
    let err = provider.validate().unwrap_err();
    assert!(err.contains("more than once"), "{err}");

    provider.models = Some(vec!["glm-5.3-flash".into(), "mimo-v2.6-flash".into()]);
    provider
        .validate()
        .expect("distinct non-empty slugs validate");
}

#[test]
fn merge_carries_declared_models_onto_built_in_keys() {
    let built_ins = built_in_model_providers(/*openai_base_url*/ None);
    let mut configured = HashMap::new();
    let mut ollama_override = ModelProviderInfo::default();
    ollama_override.name = "gpt-oss".into();
    ollama_override.models = Some(vec!["llama-x".to_string()]);
    configured.insert("ollama".to_string(), ollama_override);

    let merged = merge_configured_model_providers(built_ins, configured).expect("merge succeeds");

    assert_eq!(
        merged.get("ollama").and_then(|p| p.models.clone()),
        Some(vec!["llama-x".to_string()])
    );
    // Built-ins without a declaration stay undeclared.
    assert_eq!(merged.get("openai").and_then(|p| p.models.clone()), None);
}

#[test]
fn direct_api_key_parses_and_conflicts_fail_fast() {
    let provider: ModelProviderInfo = toml::from_str(
        "name = \"Direct\"\napi_key = \"sk-direct-test\"\nbase_url = \"https://gw.example.test/v1\"\n",
    )
    .unwrap();
    assert!(provider.api_key.is_some());
    // Resolution prefers the explicit key and never touches the environment.
    assert_eq!(
        provider.api_key().expect("resolves").as_deref(),
        Some("sk-direct-test")
    );
    assert!(provider.has_static_api_key_source());

    // Blank key fails at load naming the field.
    let err = toml::from_str::<ModelProviderInfo>(
        "name = \"Blank\"\napi_key = \"   \"\nbase_url = \"https://gw.example.test/v1\"\n",
    )
    .unwrap()
    .validate()
    .unwrap_err();
    assert!(err.contains("api_key must not be blank"), "{err}");

    // Conflicts name the fields, never the values.
    let mut conflict = provider.clone();
    conflict.env_key = Some("SOME_VAR".into());
    let err = conflict.validate().unwrap_err();
    assert!(
        err.contains("api_key cannot be combined with env_key"),
        "{err}"
    );
    assert!(
        !err.contains("sk-direct-test"),
        "errors must not echo values"
    );

    let mut conflict = provider;
    conflict.experimental_bearer_token = Some("legacy-token".into());
    let err = conflict.validate().unwrap_err();
    assert!(
        err.contains("api_key cannot be combined with experimental_bearer_token"),
        "{err}"
    );
}

#[test]
fn direct_api_key_is_never_serialized_into_public_projections() {
    let provider: ModelProviderInfo = toml::from_str(
        "name = \"Direct\"\napi_key = \"sk-never-serialize-me\"\nbase_url = \"https://gw.example.test/v1\"\n",
    )
    .unwrap();
    let serialized = toml::to_string(&provider).unwrap();
    assert!(
        !serialized.contains("sk-never-serialize-me"),
        "generic serialization must skip api_key: {serialized}"
    );
    assert!(!serialized.contains("api_key"));
    let toml_text = toml::to_string(&provider).unwrap();
    assert!(
        !toml_text.contains("sk-never-serialize-me"),
        "generic TOML serialization must also skip the key"
    );
    // Documented consequence of skip_serializing: a serialize→deserialize
    // round-trip DROPS the credential by design (public projections never
    // carry it). Persistence paths must write through explicit TOML edits,
    // never through this type's Serialize.
    let round_tripped: ModelProviderInfo = toml::from_str(&toml_text).unwrap();
    assert!(
        round_tripped.api_key.is_none(),
        "round-trip drops the key by design; persistence must use explicit edits"
    );
    // Direct disk load keeps the field.
    let reloaded: ModelProviderInfo = toml::from_str(
        "name = \"Direct\"\napi_key = \"sk-kept\"\nbase_url = \"https://gw.example.test/v1\"\n",
    )
    .unwrap();
    assert_eq!(
        reloaded.api_key().expect("resolves").as_deref(),
        Some("sk-kept")
    );
}

// ---- Fork (2026-11-10): the no-credential fail-fast ----

/// A provider with nothing configured: no base_url, no key, no auth.
fn bare_provider() -> ModelProviderInfo {
    ModelProviderInfo {
        name: "openai".to_owned(),
        ..Default::default()
    }
}

#[test]
fn a_bare_provider_with_no_credential_fails_before_sending() {
    // The point of the check: a keyless request to the built-in default can
    // only 401, and it surfaces a foreign domain with no hint what to fix.
    // The message names the knobs and deliberately never names the URL.
    let error = bare_provider()
        .to_api_provider(None)
        .expect_err("nothing is configured");
    let message = error.to_string();
    assert!(
        message.contains("no model provider is configured"),
        "{message}"
    );
    assert!(message.contains("model_provider"), "{message}");
    assert!(message.contains("env_key"), "{message}");
    assert!(
        !message.contains("openai.com"),
        "the URL must stay out of it: {message}"
    );
}

#[test]
fn a_configured_base_url_keeps_working_without_a_key() {
    // A domestic gateway that needs no key (or resolves it elsewhere) is a
    // valid configuration; the fail-fast must not fire for it.
    let provider = ModelProviderInfo {
        name: "glm".to_owned(),
        base_url: Some("https://open.bigmodel.cn/api/v1".to_owned()),
        ..Default::default()
    };
    assert!(provider.to_api_provider(None).is_ok());
}

#[test]
fn a_static_key_source_keeps_working_without_a_base_url() {
    // Explicit OpenAI setups are unaffected: env_key, api_key, or a bearer
    // token each count as a credential.
    for provider in [
        ModelProviderInfo {
            name: "openai".to_owned(),
            env_key: Some("SOME_KEY".to_owned()),
            ..Default::default()
        },
        ModelProviderInfo {
            name: "openai".to_owned(),
            api_key: Some("sk-test".to_owned().into()),
            ..Default::default()
        },
        ModelProviderInfo {
            name: "openai".to_owned(),
            experimental_bearer_token: Some("sk-test".to_owned().into()),
            ..Default::default()
        },
    ] {
        assert!(provider.to_api_provider(None).is_ok());
    }
}

#[test]
fn an_authorization_header_counts_as_a_credential() {
    let mut http_headers = std::collections::HashMap::new();
    http_headers.insert(
        "Authorization".to_owned(),
        "Bearer sk-test".to_owned().into(),
    );
    let provider = ModelProviderInfo {
        name: "openai".to_owned(),
        http_headers: Some(http_headers),
        ..Default::default()
    };
    assert!(provider.to_api_provider(None).is_ok());
}

#[test]
fn sign_in_auth_keeps_working_without_a_base_url() {
    // ChatGPT sign-in resolves its own credentials at request time.
    let provider = bare_provider();
    assert!(provider.to_api_provider(Some(AuthMode::Chatgpt)).is_ok());
    assert!(provider.to_api_provider(Some(AuthMode::ApiKey)).is_ok());
}

#[test]
fn thinking_off_mechanisms_are_parsed_by_model_and_unknown_ones_are_refused() {
    // Fork (2026-12-04): the Chat wire's per-model off mechanism. The map is
    // parsed when the provider is built, so an unknown value fails before any
    // request and names the field instead of being silently dropped.
    let mut info = ModelProviderInfo::create_openai_provider(/*base_url*/ Some(
        "https://example.test/v1".to_string(),
    ));
    info.api_key = Some("sk-test".to_owned().into());
    info.thinking_off = Some(maplit::hashmap! {
        "qwen4-35b-a3b".to_string() => "chat_template_kwargs".to_string(),
    });
    let provider = info
        .clone()
        .to_api_provider(/*auth_mode*/ None)
        .expect("a known mechanism resolves");
    assert_eq!(
        provider.thinking_off,
        Some(maplit::hashmap! {
            "qwen4-35b-a3b".to_string() => codex_client::ThinkingOff::ChatTemplateKwargs,
        })
    );

    // `none` (2026-12-05): the operator's statement that this deployment takes
    // the OpenAI spelling. Parsed like any mechanism, never inferred.
    info.thinking_off = Some(maplit::hashmap! {
        "qwen3.8-27b".to_string() => "none".to_string(),
    });
    let provider = info
        .clone()
        .to_api_provider(/*auth_mode*/ None)
        .expect("`none` resolves");
    assert_eq!(
        provider.thinking_off,
        Some(maplit::hashmap! {
            "qwen3.8-27b".to_string() => codex_client::ThinkingOff::EffortNone,
        })
    );

    info.thinking_off = Some(maplit::hashmap! {
        "qwen4-35b-a3b".to_string() => "enable_thinking".to_string(),
    });
    let error = info
        .to_api_provider(/*auth_mode*/ None)
        .expect_err("an unknown mechanism must not pass");
    let message = error.to_string();
    assert!(
        message.contains("thinking_off") && message.contains("enable_thinking"),
        "the refusal must name the field and the value: {message}"
    );
}

#[test]
fn thinking_effort_style_is_parsed_and_gated_to_the_anthropic_rig_wire() {
    // Fork (2026-12-06): the Messages wire's effort spelling is a closed
    // vocabulary, declared per deployment and read by one path only.
    let mut info = ModelProviderInfo {
        wire_api: WireApi::Anthropic,
        thinking_effort_style: Some("adaptive".to_owned()),
        ..ModelProviderInfo::create_openai_provider(Some("https://example.test".to_owned()))
    };
    let provider = info
        .clone()
        .to_api_provider(/*auth_mode*/ None)
        .expect("adaptive on the anthropic wire resolves");
    assert_eq!(
        provider.thinking_effort_style,
        Some(codex_client::ThinkingEffortStyle::Adaptive)
    );

    info.thinking_effort_style = Some("output_config".to_owned());
    assert_eq!(
        info.to_api_provider(None)
            .expect("output_config resolves")
            .thinking_effort_style,
        Some(codex_client::ThinkingEffortStyle::OutputConfig)
    );

    // Unknown value: refused at load, naming the field.
    info.thinking_effort_style = Some("budget".to_owned());
    let error = info.validate().expect_err("an unknown style must not pass");
    assert!(
        error.contains("thinking_effort_style") && error.contains("`adaptive` or `output_config`"),
        "{error}"
    );

    // The Chat wire never reads it: refused rather than accepted uselessly.
    info.thinking_effort_style = Some("adaptive".to_owned());
    info.wire_api = WireApi::Chat;
    let error = info
        .validate()
        .expect_err("the chat wire does not read the style");
    assert!(error.contains("anthropic wire only"), "{error}");

    // So is a non-rig bridge on the anthropic wire.
    info.wire_api = WireApi::Anthropic;
    info.experimental_bridge = Some(ChatBridge::Native);
    let error = info
        .validate()
        .expect_err("the native transport does not implement the style");
    assert!(error.contains("rig bridge only"), "{error}");
}

#[test]
fn validate_refuses_an_unknown_thinking_off_mechanism_at_load() {
    // Fork (2026-12-04): config load validates the closed vocabulary, so a
    // typo names the model and the field before any request is built.
    let mut info = ModelProviderInfo::create_openai_provider(/*base_url*/ None);
    info.wire_api = WireApi::Chat;
    info.thinking_off = Some(maplit::hashmap! {
        "qwen4-35b-a3b".to_string() => "chat_template_kwargs".to_string(),
    });
    info.validate().expect("a known mechanism passes");

    info.thinking_off = Some(maplit::hashmap! {
        "qwen4-35b-a3b".to_string() => "enable_thinking".to_string(),
    });
    let error = info
        .validate()
        .expect_err("an unknown mechanism must not pass");
    assert!(
        error.contains("qwen4-35b-a3b") && error.contains("thinking_off"),
        "the refusal must name the model and the field: {error}"
    );
}

#[test]
fn thinking_off_requires_the_chat_wire_and_the_rig_bridge() {
    // Fork (2026-12-04): only the chat wire through the rig bridge reads the
    // map. Everywhere else the config would look applied while the wire kept
    // its old behavior, so load refuses it.
    let mut info = ModelProviderInfo::create_openai_provider(/*base_url*/ None);
    info.thinking_off = Some(maplit::hashmap! {
        "qwen4-35b-a3b".to_string() => "chat_template_kwargs".to_string(),
    });
    // The OpenAI seed provider defaults to the Responses wire.
    let error = info
        .validate()
        .expect_err("the Responses wire does not read thinking_off");
    assert!(
        error.contains("chat wire"),
        "the refusal must name the wire requirement: {error}"
    );

    info.wire_api = WireApi::Chat;
    info.validate()
        .expect("chat with the default (rig) bridge applies the map");

    info.experimental_bridge = Some(ChatBridge::Native);
    let error = info
        .validate()
        .expect_err("the native transport does not read thinking_off");
    assert!(
        error.contains("rig"),
        "the refusal must name the bridge requirement: {error}"
    );

    info.experimental_bridge = Some(ChatBridge::Rig);
    info.validate().expect("the rig bridge applies the map");

    info.wire_api = WireApi::Anthropic;
    info.experimental_bridge = None;
    let error = info
        .validate()
        .expect_err("the Anthropic wire does not read thinking_off");
    assert!(error.contains("chat wire"), "{error}");

    // An empty map is not a declaration.
    info.thinking_off = Some(Default::default());
    info.validate()
        .expect("an empty map keeps every wire permissive");
}

#[test]
fn reasoning_can_disable_and_thinking_off_must_agree() {
    // Fork (2026-12-04): the two axes are independent, but a mechanism for
    // turning reasoning off on a provider that says it cannot be done is a
    // configuration error, refused at load.
    let mut info = ModelProviderInfo::create_openai_provider(/*base_url*/ Some(
        "https://example.test/v1".to_string(),
    ));
    info.wire_api = WireApi::Chat;
    info.api_key = Some("sk-test".to_owned().into());
    info.reasoning_effort_levels = Some(vec!["low".to_owned(), "high".to_owned()]);
    info.reasoning_can_disable = Some(false);
    info.validate()
        .expect("false beside tiers is a valid declaration");
    info.reasoning_can_disable = Some(true);
    info.validate()
        .expect("true beside tiers is a valid declaration");

    info.thinking_off = Some(maplit::hashmap! {
        "qwen4-35b-a3b".to_string() => "chat_template_kwargs".to_string(),
    });
    info.validate()
        .expect("a mechanism beside true is consistent");
    info.reasoning_can_disable = Some(false);
    let error = info
        .validate()
        .expect_err("a mechanism beside false is a typo");
    assert!(
        error.contains("reasoning_can_disable") && error.contains("thinking_off"),
        "the refusal must name both fields: {error}"
    );

    let provider = ModelProviderInfo {
        reasoning_can_disable: Some(true),
        thinking_effort_style: None,
        thinking_inline: None,
        ..info.clone()
    }
    .to_api_provider(/*auth_mode*/ None)
    .expect("a consistent provider resolves");
    assert_eq!(provider.reasoning_can_disable, Some(true));
}

#[test]
fn reasoning_can_disable_false_stands_alone() {
    // Fork (2026-12-14): `false` used to need a tier list beside it, because
    // the off gate only ran where tiers were declared and a bare `false`
    // would never be consulted. The off decision now reads `false` first on
    // every rig wire, tiers or not, so the pairing would only make the
    // operator declare tiers they may not know — a wrong list then refuses
    // real efforts.
    let mut info = ModelProviderInfo::create_openai_provider(/*base_url*/ Some(
        "https://example.test/v1".to_string(),
    ));
    info.api_key = Some("sk-test".to_owned().into());
    info.reasoning_can_disable = Some(false);
    for wire in [WireApi::Chat, WireApi::Anthropic, WireApi::Responses] {
        info.wire_api = wire;
        info.validate()
            .expect("false alone is a complete declaration on every wire");
    }
    // `true` alone is fine too: it only ever widens what is sent.
    info.reasoning_can_disable = Some(true);
    info.validate().expect("true alone is harmless");
    // And `false` beside tiers stays the declaration it always was.
    info.reasoning_can_disable = Some(false);
    info.reasoning_effort_levels = Some(vec!["low".to_owned(), "high".to_owned()]);
    info.validate().expect("false beside tiers is consistent");
}

#[test]
fn thinking_inline_is_gated_to_the_rig_chat_wire() {
    let mut info = ModelProviderInfo {
        wire_api: WireApi::Chat,
        thinking_inline: Some(true),
        ..ModelProviderInfo::create_openai_provider(Some("https://example.test".to_owned()))
    };
    info.validate().expect("chat + rig: accepted");
    assert!(
        info.to_api_provider(None)
            .expect("resolves")
            .thinking_inline
    );

    info.wire_api = WireApi::Anthropic;
    let error = info.validate().expect_err("anthropic wire");
    assert!(
        error.contains("thinking_inline applies to the chat wire only"),
        "{error}"
    );

    info.wire_api = WireApi::Chat;
    info.experimental_bridge = Some(ChatBridge::Native);
    let error = info.validate().expect_err("native transport");
    assert!(
        error.contains("thinking_inline is implemented by the rig bridge only"),
        "{error}"
    );

    // Unset/false: no split (the default).
    info.experimental_bridge = None;
    info.thinking_inline = Some(false);
    assert!(
        !info
            .to_api_provider(None)
            .expect("resolves")
            .thinking_inline
    );
}
