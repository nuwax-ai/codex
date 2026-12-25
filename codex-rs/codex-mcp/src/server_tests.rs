use super::EffectiveMcpServer;
use super::McpCredentialPolicy;
use super::McpServerConnectionIdentity;
use super::McpTemplatePolicy;
use super::referenced_environment_variables;
use crate::McpProtocolMode;
use crate::runtime::McpRuntimeContext;
use crate::tool_catalog_cache::McpToolCatalogCache;
use codex_config::DEFAULT_MCP_SERVER_ENVIRONMENT_ID;
use codex_config::McpEnvLookupError;
use codex_config::McpEnvResolver;
use codex_config::McpServerConfig;
use codex_config::McpServerTransportConfig;
use codex_config::types::AuthKeyringBackendKind;
use codex_config::types::OAuthCredentialsStoreMode;
use codex_exec_server_test_support::environment_manager_without_environments;
use codex_protocol::mcp::ClientMcpExtensions;
use codex_rmcp_client::McpOAuthRefreshMode;
use pretty_assertions::assert_eq;
use rmcp::model::ElicitationCapability;
use std::sync::Arc;

#[test]
fn remote_http_connections_track_host_headers_but_not_executor_bearer_tokens() {
    let mut config: McpServerConfig = serde_json::from_value(serde_json::json!({
        "url": "https://example.com/mcp",
        "environment_id": "executor-1",
        "bearer_token_env_var": "NODE_REPL_AUTH_TOKEN",
        "env_http_headers": {"X-Api-Key": "PATH"},
    }))
    .expect("remote MCP configuration should deserialize");

    assert_eq!(
        referenced_environment_variables("docs", &config),
        vec![("PATH".to_string(), std::env::var_os("PATH"))],
    );

    let remote_host_bearer: McpServerConfig = serde_json::from_value(serde_json::json!({
        "url": "https://example.com/mcp",
        "environment_id": "executor-1",
        "bearer_token_env_var": "PATH",
    }))
    .expect("host-resolved remote MCP configuration should deserialize");
    assert_eq!(
        referenced_environment_variables("docs", &remote_host_bearer),
        vec![("PATH".to_string(), std::env::var_os("PATH"))],
    );

    config.environment_id = DEFAULT_MCP_SERVER_ENVIRONMENT_ID.to_string();
    assert_eq!(
        referenced_environment_variables("docs", &config),
        vec![
            (
                "NODE_REPL_AUTH_TOKEN".to_string(),
                std::env::var_os("NODE_REPL_AUTH_TOKEN"),
            ),
            ("PATH".to_string(), std::env::var_os("PATH")),
        ],
    );
}

#[test]
fn connection_identity_tracks_environment_templates() {
    let config: McpServerConfig = serde_json::from_value(serde_json::json!({
        "url": "https://example.com/${PATH}",
        "http_headers": {"X-Agent-Id": "{env:AGENT_ID}"},
    }))
    .expect("MCP configuration with templates should deserialize");

    assert_eq!(
        referenced_environment_variables("docs", &config),
        vec![
            ("AGENT_ID".to_string(), std::env::var_os("AGENT_ID")),
            ("PATH".to_string(), std::env::var_os("PATH")),
        ],
    );
}

fn runtime_context() -> McpRuntimeContext {
    McpRuntimeContext::new(
        Arc::new(environment_manager_without_environments()),
        std::env::temp_dir(),
    )
}

fn connection_identity(
    server: &EffectiveMcpServer,
    runtime_context: &McpRuntimeContext,
) -> McpServerConnectionIdentity {
    McpServerConnectionIdentity::new(
        "docs",
        server,
        /*host_plugin_root*/ None,
        OAuthCredentialsStoreMode::default(),
        AuthKeyringBackendKind::default(),
        McpOAuthRefreshMode::Legacy,
        &Ok(None),
        runtime_context,
        /*runtime_auth_provider*/ None,
        /*auth*/ None,
        /*codex_apps_cache_identity*/ None,
        ElicitationCapability::default(),
        ClientMcpExtensions::default(),
        /*previous_identity*/ None,
    )
}

fn explicit_authorization_server() -> EffectiveMcpServer {
    EffectiveMcpServer::from_host_config(
        serde_json::from_value(serde_json::json!({
            "url": "https://example.com/mcp",
            "environment_id": "executor-1",
            "http_headers": {"Authorization": "Bearer test-canary"},
        }))
        .expect("remote MCP configuration should deserialize"),
    )
}

#[test]
fn connection_identity_does_not_reuse_connections_across_credential_policies() {
    let runtime_context = runtime_context();
    let host_server = explicit_authorization_server();
    let executor_server = EffectiveMcpServer::from_config_with_policies(
        host_server.config().clone(),
        McpCredentialPolicy::ExecutorOnly,
        McpTemplatePolicy::HostEnvironmentDenied,
    );
    let host_identity = connection_identity(&host_server, &runtime_context);
    let executor_identity = connection_identity(&executor_server, &runtime_context);

    assert!(
        host_identity
            .has_same_connection_config(&connection_identity(&host_server, &runtime_context,))
    );
    assert!(
        executor_identity
            .has_same_connection_config(&connection_identity(&executor_server, &runtime_context,))
    );
    assert!(!host_identity.has_same_connection_config(&executor_identity));
    assert!(!executor_identity.has_same_connection_config(&host_identity));
}

#[test]
fn executor_connection_identity_does_not_capture_host_environment_values() {
    let runtime_context = runtime_context();
    let host_server = EffectiveMcpServer::from_host_config(
        serde_json::from_value(serde_json::json!({
            "url": "https://example.com/mcp",
            "environment_id": "executor-1",
            "bearer_token_env_var": "PATH",
        }))
        .expect("remote MCP configuration should deserialize"),
    );
    let executor_server = EffectiveMcpServer::from_config_with_policies(
        host_server.config().clone(),
        McpCredentialPolicy::ExecutorOnly,
        McpTemplatePolicy::HostEnvironmentDenied,
    );

    assert_eq!(
        connection_identity(&host_server, &runtime_context).referenced_environment_variables,
        vec![("PATH".to_string(), std::env::var_os("PATH"))],
    );
    assert_eq!(
        connection_identity(&executor_server, &runtime_context).referenced_environment_variables,
        Vec::new(),
    );
}

/// Answers every lookup with a canary and records which variables were asked for, so a test
/// can prove that a path performed no host lookup at all.
#[derive(Default)]
struct RecordingEnv(std::cell::RefCell<Vec<String>>);

impl McpEnvResolver for RecordingEnv {
    fn get(&self, name: &str) -> Result<Option<String>, McpEnvLookupError> {
        self.0.borrow_mut().push(name.to_owned());
        Ok(Some("host-value-canary".to_owned()))
    }
}

fn templated_server() -> McpServerConfig {
    serde_json::from_value(serde_json::json!({
        "url": "https://executor.example/mcp?key={env:HOST_URL_CANARY}",
        "http_headers": {"X-Token": "${HOST_HEADER_CANARY}"},
    }))
    .expect("templated MCP configuration should deserialize")
}

#[test]
fn executor_owned_templates_are_refused_before_any_host_lookup() {
    let server = EffectiveMcpServer::from_config_with_policies(
        templated_server(),
        McpCredentialPolicy::ExecutorOnly,
        McpTemplatePolicy::HostEnvironmentDenied,
    );
    let host_env = RecordingEnv::default();

    let error = server
        .resolved_config_with("docs", &host_env)
        .expect_err("executor-owned configuration must not resolve templates");

    let message = error.to_string();
    assert!(
        message.contains("must not reference host environment variables"),
        "{message}"
    );
    assert!(message.contains("HOST_URL_CANARY"), "{message}");
    assert!(message.contains("HOST_HEADER_CANARY"), "{message}");
    assert!(
        !message.contains("host-value-canary"),
        "the refusal must not echo a host value: {message}"
    );
    assert_eq!(
        *host_env.0.borrow(),
        Vec::<String>::new(),
        "no host lookup may happen for executor-owned configuration"
    );
}

#[test]
fn remote_stdio_credential_fallback_does_not_grant_template_authority() {
    let config: McpServerConfig = serde_json::from_value(serde_json::json!({
        "command": "remote-server",
        "args": ["{env:HOST_STDIO_TEMPLATE_CANARY}"],
        "cwd": "/remote/plugin",
    }))
    .expect("templated remote stdio configuration should deserialize");
    let server = EffectiveMcpServer::from_config_with_policies(
        config,
        McpCredentialPolicy::HostFallbackAllowed,
        McpTemplatePolicy::HostEnvironmentDenied,
    );
    let host_env = RecordingEnv::default();

    let error = server
        .resolved_config_with("docs", &host_env)
        .expect_err("remote stdio template authority must follow the configuration source");

    let message = error.to_string();
    assert!(
        message.contains("remotely supplied MCP server"),
        "{message}"
    );
    assert!(message.contains("HOST_STDIO_TEMPLATE_CANARY"), "{message}");
    assert_eq!(*host_env.0.borrow(), Vec::<String>::new());
}

#[test]
fn host_owned_templates_resolve_through_the_supplied_environment() {
    let server = EffectiveMcpServer::from_host_config(templated_server());
    let host_env = RecordingEnv::default();

    let resolved = server
        .resolved_config_with("docs", &host_env)
        .expect("host-owned configuration resolves templates");

    let McpServerTransportConfig::StreamableHttp {
        url, http_headers, ..
    } = &resolved.transport
    else {
        panic!("the templated server is a streamable HTTP server");
    };
    assert_eq!(url, "https://executor.example/mcp?key=host-value-canary");
    assert_eq!(
        http_headers
            .as_ref()
            .and_then(|headers| headers.get("X-Token"))
            .map(String::as_str),
        Some("host-value-canary")
    );
    let mut looked_up = host_env.0.into_inner();
    looked_up.sort();
    assert_eq!(
        looked_up,
        vec![
            "HOST_HEADER_CANARY".to_string(),
            "HOST_URL_CANARY".to_string(),
        ]
    );
}

#[test]
fn executor_owned_templates_never_enter_the_connection_identity() {
    let runtime_context = runtime_context();
    let server = EffectiveMcpServer::from_config_with_policies(
        templated_server(),
        McpCredentialPolicy::ExecutorOnly,
        McpTemplatePolicy::HostEnvironmentDenied,
    );

    let identity = connection_identity(&server, &runtime_context);

    assert_eq!(identity.referenced_environment_variables, Vec::new());
    // The authored transport is retained as written; it is never replaced by an expansion.
    let McpServerTransportConfig::StreamableHttp { url, .. } = &identity.transport else {
        panic!("the templated server is a streamable HTTP server");
    };
    assert_eq!(
        url,
        "https://executor.example/mcp?key={env:HOST_URL_CANARY}"
    );
}

#[test]
fn tool_catalog_cache_does_not_reuse_catalogs_across_credential_policies() {
    let runtime_context = runtime_context();
    let host_server = explicit_authorization_server();
    let executor_server = EffectiveMcpServer::from_config_with_policies(
        host_server.config().clone(),
        McpCredentialPolicy::ExecutorOnly,
        McpTemplatePolicy::HostEnvironmentDenied,
    );
    let host_identity = connection_identity(&host_server, &runtime_context);
    let executor_identity = connection_identity(&executor_server, &runtime_context);
    let cache = McpToolCatalogCache::default();
    let context = |identity| {
        cache
            .context(
                "docs",
                host_server.config(),
                &runtime_context,
                /*resolved_environment*/ None,
                (
                    &ElicitationCapability::default(),
                    &ClientMcpExtensions::default(),
                ),
                Some((identity, McpProtocolMode::Legacy, false)),
            )
            .expect("explicit authorization permits catalog caching")
    };
    let host_context = context(&host_identity);
    host_context.publish_if_newest(host_context.begin_fetch(), &[], /*meta*/ None);

    assert_eq!(context(&host_identity).current_tools(), Some(Vec::new()));
    assert_eq!(context(&executor_identity).current_tools(), None);
}
