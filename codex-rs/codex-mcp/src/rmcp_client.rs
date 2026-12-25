//! RMCP client lifecycle for MCP server connections.
//!
//! This module owns startup of individual RMCP clients: building the transport,
//! initializing the server, listing raw tools, applying per-server tool filters,
//! and exposing cached Codex Apps tools while a client is still connecting.
//! Initialization capabilities survive tool-discovery failures and reset on a new attempt.
//! Apps discovery stays nonblocking; invocations can join the shared startup retry.
//! Executor-discovered environment credentials remain executor-bound across those attempts.
//! Higher-level aggregation and resource/tool APIs live in
//! [`crate::connection_manager`].

#[path = "rmcp_client/managed_client.rs"]
mod managed_client;
#[path = "rmcp_client/status.rs"]
mod status;

#[cfg(test)]
#[path = "rmcp_client/provenance_tests.rs"]
mod provenance_tests;

pub(crate) use managed_client::ManagedClient;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use crate::client_tool_catalog::ClientToolCatalog;
use crate::codex_apps::normalize_codex_apps_callable_name;
use crate::codex_apps::normalize_codex_apps_callable_namespace;
use crate::codex_apps::normalize_codex_apps_tool_title;
use crate::codex_apps::prepare_openai_file_params_for_model;
use crate::connection_pool::ConnectionKey;
use crate::connection_pool::ConnectionSharing;
use crate::connection_pool::ConnectionSlot;
use crate::connection_pool::LEASE_CAPABILITY;
use crate::connection_pool::SharingNegotiation;
use crate::elicitation::ElicitationRequestManager;
use crate::executor_environment_http_client::ExecutorEnvironmentHttpClient;
use crate::mcp::NUWAX_APPS_MCP_SERVER_NAME;
use crate::mcp::ToolPluginContext;
use crate::openai_docs_source_attribution::maybe_with_openai_docs_source_attribution;
use crate::pagination::collect_paginated_with_limit;
use crate::runtime::McpRuntimeContext;
use crate::runtime::emit_duration;
use crate::server::EffectiveMcpServer;
use crate::server::McpCredentialPolicy;
use crate::server::has_explicit_http_authorization;
use crate::tool_catalog_cache::McpToolCatalogCacheContext;
use crate::tool_catalog_cache::McpToolCatalogFetchTicket;
use crate::tools::ToolInfo;
use anyhow::Result;
use anyhow::anyhow;
use anyhow::bail;
use async_channel::Sender;
use codex_api::SharedAuthProvider;
use codex_async_utils::CancelErr;
use codex_async_utils::OrCancelExt;
use codex_config::McpServerAuth;
use codex_config::McpServerConfig;
use codex_config::McpServerTransportConfig;
use codex_config::types::AuthKeyringBackendKind;
use codex_config::types::OAuthCredentialsStoreMode;
use codex_connectors::ConnectorRuntimeContext;
use codex_connectors::ConnectorRuntimeFetchSource;
use codex_exec_server::Environment;
use codex_login::AuthChangeState;
use codex_otel::auth_storage::AuthStorageOriginator;
use codex_protocol::mcp::ClientMcpExtensions;
use codex_protocol::mcp::McpServerInfo;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::McpStartupStatus;
use codex_protocol::protocol::McpStartupUpdateEvent;
use codex_rmcp_client::EmaAuthFailure;
use codex_rmcp_client::EmaTokenSourceError;
use codex_rmcp_client::ExecutorStdioServerLauncher;
use codex_rmcp_client::LocalStdioServerLauncher;
use codex_rmcp_client::McpOAuthRefreshMode;
use codex_rmcp_client::McpProtocolMode;
use codex_rmcp_client::RmcpClient;
use codex_rmcp_client::StdioServerLauncher;
use codex_rmcp_client::StreamableHttpBearerToken;
use codex_rmcp_client::StreamableHttpRedirectMode;
use codex_rmcp_client::ToolWithConnectorId;
use codex_rmcp_client::is_authentication_required_error;
use futures::future::BoxFuture;
use futures::future::FutureExt;
use futures::future::Shared;
use rmcp::model::ClientCapabilities;
use rmcp::model::ElicitationCapability;
use rmcp::model::Implementation;
use rmcp::model::InitializeRequestParams;
use rmcp::model::ProtocolVersion;
use rmcp::model::ServerPeerInfo;
use rmcp::model::Tool as RmcpTool;
use tokio::sync::watch;
use tokio::time::Instant as TokioInstant;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
use tracing::instrument;
use tracing::warn;

/// Experimental client/server capability for call-scoped network policy metadata.
pub const MCP_NETWORK_POLICY_META_CAPABILITY: &str = "codex/network-policy-meta";
/// Experimental MCP server capability for development and testing only; production servers should
/// not use it. Its `cacheable: false` property disables sharing tool definitions across connections.
const MCP_TOOL_CATALOG_CACHE_CAPABILITY: &str = "codex/tool-catalog-cache";
const MCP_TOOL_CATALOG_CACHEABLE_PROPERTY: &str = "cacheable";
// Bound only the model-visible attribution note, not plugin membership or tool availability.
const MAX_PLUGIN_PROVENANCE_BYTES: usize = 1_024;
pub(crate) const MCP_TOOLS_LIST_DURATION_METRIC: &str = "codex.mcp.tools.list.duration_ms";
pub(crate) const MCP_TOOLS_FETCH_UNCACHED_DURATION_METRIC: &str =
    "codex.mcp.tools.fetch_uncached.duration_ms";
pub(crate) const CODEX_APPS_REFRESH_DURATION_METRIC: &str = "codex.apps.refresh.duration_ms";
pub(crate) const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) const CODEX_APPS_RECONNECT_INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const CODEX_APPS_RECONNECT_MAX_BACKOFF: Duration = Duration::from_secs(30);

const UNTRUSTED_CONNECTOR_META_KEYS: &[&str] = &[
    "connector_id",
    "connector_name",
    "connector_display_name",
    "connector_description",
    "connectorDescription",
];

pub(crate) type ManagedClientFuture =
    Shared<BoxFuture<'static, Result<ManagedClient, StartupOutcomeError>>>;
type StartupShutdown = Shared<BoxFuture<'static, Result<(), String>>>;

#[derive(Default)]
struct CodexAppsStartupReconnectState {
    current_client: Option<ManagedClient>,
    last_error: Option<StartupOutcomeError>,
    reconnect_in_flight: Option<ManagedClientFuture>,
    consecutive_failures: u32,
    retry_not_before: Option<TokioInstant>,
}

#[derive(Clone)]
struct CodexAppsStartupStatusContext {
    submit_id: String,
    server_name: String,
    tx_event: Sender<Event>,
}

pub(crate) struct CodexAppsStartupReconnect {
    factory: Arc<dyn Fn() -> ManagedClientFuture + Send + Sync>,
    state: StdMutex<CodexAppsStartupReconnectState>,
    startup_status_context: Option<CodexAppsStartupStatusContext>,
}

impl CodexAppsStartupReconnect {
    pub(crate) fn new(factory: Arc<dyn Fn() -> ManagedClientFuture + Send + Sync>) -> Self {
        Self {
            factory,
            state: StdMutex::new(CodexAppsStartupReconnectState::default()),
            startup_status_context: None,
        }
    }

    fn with_startup_status_context(
        mut self,
        submit_id: String,
        server_name: String,
        tx_event: Option<Sender<Event>>,
    ) -> Self {
        self.startup_status_context = tx_event.map(|tx_event| CodexAppsStartupStatusContext {
            submit_id,
            server_name,
            tx_event,
        });
        self
    }

    fn current_client(&self) -> Option<ManagedClient> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current_client
            .clone()
    }

    pub(crate) fn reconnect_in_background(self: &Arc<Self>) -> Option<ManagedClientFuture> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(attempt) = &state.reconnect_in_flight {
            return Some(attempt.clone());
        }
        if state.current_client.is_some()
            || state
                .retry_not_before
                .is_some_and(|retry_not_before| TokioInstant::now() < retry_not_before)
        {
            return None;
        }

        let reconnect = Arc::clone(self);
        let attempt = async move {
            let result = (reconnect.factory)().await;
            let startup_status_context = reconnect.startup_status_context.clone();
            let recovered = {
                let mut state = reconnect
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.reconnect_in_flight = None;
                match &result {
                    Ok(client) => {
                        state.current_client = Some(client.clone());
                        state.last_error = None;
                        state.consecutive_failures = 0;
                        state.retry_not_before = None;
                        true
                    }
                    Err(error) => {
                        state.last_error = Some(error.clone());
                        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
                        let retry_after = codex_apps_reconnect_backoff(state.consecutive_failures);
                        state.retry_not_before = Some(TokioInstant::now() + retry_after);
                        warn!(
                            error = %error,
                            retry_after_ms = retry_after.as_millis(),
                            "Apps MCP startup reconnect failed; continuing with cached tools"
                        );
                        false
                    }
                }
            };

            if recovered && let Some(context) = startup_status_context {
                let _ = context
                    .tx_event
                    .send(Event {
                        id: context.submit_id,
                        msg: EventMsg::McpStartupUpdate(McpStartupUpdateEvent {
                            server: context.server_name,
                            status: McpStartupStatus::Ready,
                        }),
                    })
                    .await;
            }
            result
        }
        .boxed()
        .shared();
        state.reconnect_in_flight = Some(attempt.clone());
        drop(state);
        // Keep recovery running if the invocation waiting for it is cancelled.
        tokio::spawn(attempt.clone());
        Some(attempt)
    }
}

fn codex_apps_reconnect_backoff(consecutive_failures: u32) -> Duration {
    let exponent = consecutive_failures.saturating_sub(1).min(5);
    CODEX_APPS_RECONNECT_INITIAL_BACKOFF
        .saturating_mul(1 << exponent)
        .min(CODEX_APPS_RECONNECT_MAX_BACKOFF)
}

#[derive(Clone)]
struct ManagedClientStartup {
    ema_auth: Option<Result<crate::ema_auth::EmaConnectionAuth, StartupOutcomeError>>,
    originator: AuthStorageOriginator,
    server_name: String,
    server: EffectiveMcpServer,
    store_mode: OAuthCredentialsStoreMode,
    keyring_backend_kind: AuthKeyringBackendKind,
    oauth_refresh_mode: McpOAuthRefreshMode,
    tx_event: Option<Sender<Event>>,
    elicitation_requests: ElicitationRequestManager,
    codex_apps_tools_cache_context: Option<ConnectorRuntimeContext<ToolInfo>>,
    tool_catalog_cache_context: Option<McpToolCatalogCacheContext>,
    runtime_context: McpRuntimeContext,
    resolved_environment: std::result::Result<Option<Arc<Environment>>, String>,
    runtime_auth_provider: Option<SharedAuthProvider>,
    client_elicitation_capability: ElicitationCapability,
    client_mcp_extensions: ClientMcpExtensions,
    auth_changes: Option<watch::Receiver<AuthChangeState>>,
    protocol_mode: McpProtocolMode,
    catalog_item_limit: usize,
    cancel_token: CancellationToken,
    startup_complete: Arc<AtomicBool>,
    server_capabilities: Arc<StdMutex<Option<serde_json::Value>>>,
}

impl ManagedClientStartup {
    fn start(
        &self,
        sharing_declined: Option<CancellationToken>,
        publish_apps: Option<watch::Sender<Option<std::sync::Weak<RmcpClient>>>>,
    ) -> ManagedClientFuture {
        // A new attempt must not expose capabilities from an earlier connection.
        *self
            .server_capabilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        let Self {
            ema_auth,
            originator,
            server_name,
            server,
            store_mode,
            keyring_backend_kind,
            oauth_refresh_mode,
            tx_event,
            elicitation_requests,
            codex_apps_tools_cache_context,
            tool_catalog_cache_context,
            runtime_context,
            resolved_environment,
            runtime_auth_provider,
            client_elicitation_capability,
            client_mcp_extensions,
            auth_changes,
            protocol_mode,
            catalog_item_limit,
            cancel_token,
            startup_complete,
            server_capabilities,
        } = self.clone();
        let is_codex_apps_mcp_server = server_name == NUWAX_APPS_MCP_SERVER_NAME;
        let startup_timeout = server
            .config()
            .startup_timeout_sec
            .unwrap_or(DEFAULT_STARTUP_TIMEOUT);
        let cancel_token_for_fut = cancel_token;
        let startup = async move {
            let tool_catalog_fetch_ticket = tool_catalog_cache_context
                .as_ref()
                .map(McpToolCatalogCacheContext::begin_fetch);
            let refresh_start = is_codex_apps_mcp_server.then(Instant::now);
            let mut discovery_client = None;
            let outcome = match async {
                if let Err(error) = validate_mcp_server_name(&server_name) {
                    return Err(error.into());
                }

                let client = match tokio::time::timeout(
                    startup_timeout,
                    make_rmcp_client(
                        ema_auth,
                        &server_name,
                        server.clone(),
                        store_mode,
                        keyring_backend_kind,
                        oauth_refresh_mode,
                        runtime_context,
                        resolved_environment,
                        runtime_auth_provider,
                        protocol_mode,
                    ),
                )
                .await
                {
                    Ok(result) => Arc::new(
                        result?.with_read_only_tools(server.requires_read_only_mcp_tools()),
                    ),
                    Err(_) => {
                        return Err(StartupOutcomeError::from(anyhow!(
                            "MCP client startup timed out after {startup_timeout:?}"
                        )));
                    }
                };
                if client.protocol_mode() == McpProtocolMode::DiscoverLocalStdio {
                    discovery_client = Some(Arc::clone(&client));
                }
                start_server_task(
                    server_name.clone(),
                    client,
                    StartServerTaskParams {
                        sharing_declined,
                        publish_apps,
                        is_codex_apps_mcp_server,
                        startup_timeout: Some(startup_timeout),
                        tx_event,
                        elicitation_requests,
                        codex_apps_tools_cache_context,
                        tool_catalog_cache_context,
                        tool_catalog_fetch_ticket,
                        client_elicitation_capability,
                        client_mcp_extensions,
                        auth_changes,
                        catalog_item_limit,
                        server_capabilities,
                    },
                )
                .await
            }
            .or_cancel(&cancel_token_for_fut)
            .await
            {
                Ok(mut result) => {
                    if let Err(StartupOutcomeError::Failed { shutdown, .. }) = &mut result
                        && let Some(client) = discovery_client
                    {
                        // Report the startup error now. A retry waits for the helper to exit.
                        *shutdown = Some(
                            tokio::spawn(async move { client.shutdown_before_retry().await })
                                .map(|joined| match joined {
                                    Ok(result) => result.map_err(|error| error.to_string()),
                                    Err(error) => Err(error.to_string()),
                                })
                                .boxed()
                                .shared(),
                        );
                    }
                    result
                }
                Err(CancelErr::Cancelled) => {
                    // A cancelled legacy replacement may still be inside the native spawn.
                    if let Some(client) = discovery_client
                        && let Err(error) = client.shutdown_before_retry().await
                    {
                        warn!("failed to stop cancelled MCP discovery: {error}");
                    }
                    // 诊断（2026-12-03）：确认取消发生在启动完成之前。
                    tracing::warn!(
                        server_name,
                        "MCP startup cancelled before completion (cancellation token fired)"
                    );
                    Err(StartupOutcomeError::Cancelled)
                }
            };
            // Log once per startup attempt, including discovery without startup notifications.
            if let Err(StartupOutcomeError::Failed { error, .. }) = &outcome {
                warn!(server_name, %error, "MCP server startup failed");
            }
            if outcome.is_ok()
                && let Some(refresh_start) = refresh_start
            {
                emit_duration(
                    CODEX_APPS_REFRESH_DURATION_METRIC,
                    refresh_start.elapsed(),
                    &[("path", "legacy"), ("trigger", "initial")],
                );
            }

            startup_complete.store(true, Ordering::Release);
            outcome
        };
        originator
            .scope(Box::pin(startup))
            .in_current_span()
            .boxed()
            .shared()
    }
}

#[derive(Clone)]
pub(crate) struct AsyncManagedClient {
    pub(crate) ema_authority: Option<codex_rmcp_client::EmaRequestAuthority>,
    pub(crate) client: ManagedClientFuture,
    pub(crate) is_codex_apps_mcp_server: bool,
    pub(crate) cached_server_info: Option<McpServerInfo>,
    /// Retained after initialization even if subsequent tool discovery fails.
    pub(crate) server_capabilities: Arc<StdMutex<Option<serde_json::Value>>>,
    pub(crate) codex_apps_tools_cache_context: Option<ConnectorRuntimeContext<ToolInfo>>,
    pub(crate) tool_catalog_cache_context: Option<McpToolCatalogCacheContext>,
    pub(crate) startup_complete: Arc<AtomicBool>,
    pub(crate) startup_reconnect: Option<Arc<CodexAppsStartupReconnect>>,
    pub(crate) connection_slot: Option<Arc<ConnectionSlot>>,
    pub(crate) cancel_token: CancellationToken,
}

impl AsyncManagedClient {
    // Keep this constructor flat so the startup inputs remain readable at the
    // single call site instead of introducing a one-off params wrapper.
    #[instrument(level = "trace", skip_all, fields(server_name = %server_name))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        ema_auth: Option<crate::ema_auth::EmaAuthContext>,
        server_name: String,
        startup_submit_id: String,
        server: EffectiveMcpServer,
        store_mode: OAuthCredentialsStoreMode,
        keyring_backend_kind: AuthKeyringBackendKind,
        oauth_refresh_mode: McpOAuthRefreshMode,
        cancel_token: CancellationToken,
        tx_event: Option<Sender<Event>>,
        elicitation_requests: ElicitationRequestManager,
        codex_apps_tools_cache_context: Option<ConnectorRuntimeContext<ToolInfo>>,
        tool_catalog_cache_context: Option<McpToolCatalogCacheContext>,
        runtime_context: McpRuntimeContext,
        resolved_environment: std::result::Result<Option<Arc<Environment>>, String>,
        runtime_auth_provider: Option<SharedAuthProvider>,
        client_elicitation_capability: ElicitationCapability,
        client_mcp_extensions: ClientMcpExtensions,
        auth_changes: Option<watch::Receiver<AuthChangeState>>,
        protocol_mode: McpProtocolMode,
        catalog_item_limit: usize,
        connection_pool: Option<(crate::McpConnectionPool, ConnectionKey)>,
        publish_apps: Option<watch::Sender<Option<std::sync::Weak<RmcpClient>>>>,
    ) -> Self {
        let is_codex_apps_mcp_server = server_name == NUWAX_APPS_MCP_SERVER_NAME;
        let reconnect_server_name = server_name.clone();
        let reconnect_tx_event = tx_event.clone();
        let cached_server_info = if is_codex_apps_mcp_server {
            codex_apps_tools_cache_context
                .as_ref()
                .and_then(ConnectorRuntimeContext::cached_server_info)
        } else {
            None
        };
        let startup_complete = Arc::new(AtomicBool::new(false));
        let server_capabilities = Arc::new(StdMutex::new(None));
        let ema_auth = ema_auth
            .filter(|_| matches!(server.config().auth, McpServerAuth::EmaAuth))
            .map(|auth| {
                auth.map(|owner| crate::ema_auth::EmaConnectionAuth {
                    authority: owner.authority.child(),
                    owner,
                })
            });
        let ema_authority = ema_auth
            .as_ref()
            .and_then(|auth| auth.as_ref().ok())
            .map(|auth| auth.authority.clone());
        let startup = Arc::new(ManagedClientStartup {
            ema_auth,
            originator: AuthStorageOriginator::current(),
            server_name,
            server,
            store_mode,
            keyring_backend_kind,
            oauth_refresh_mode,
            tx_event,
            elicitation_requests,
            codex_apps_tools_cache_context: codex_apps_tools_cache_context.clone(),
            tool_catalog_cache_context: tool_catalog_cache_context.clone(),
            runtime_context,
            resolved_environment,
            runtime_auth_provider,
            client_elicitation_capability,
            client_mcp_extensions,
            auth_changes,
            protocol_mode,
            catalog_item_limit,
            cancel_token: cancel_token.clone(),
            startup_complete: Arc::clone(&startup_complete),
            server_capabilities: Arc::clone(&server_capabilities),
        });
        // A discovery attempt may publish a legacy catalog. It cannot read that catalog
        // before negotiation or publish a modern joiner's tool list into it.
        let tool_catalog_cache_context = tool_catalog_cache_context
            .filter(|_| protocol_mode != McpProtocolMode::DiscoverLocalStdio);
        let (client, connection_slot) = if let Some((pool, key)) = connection_pool {
            let slot = Arc::new(ConnectionSlot::default());
            let connection_slot = Arc::clone(&slot);
            let startup = Arc::clone(&startup);
            let cancel_token = cancel_token.clone();
            let startup_complete = Arc::clone(&startup_complete);
            let server_capabilities = Arc::clone(&server_capabilities);
            let tool_catalog_cache_context = tool_catalog_cache_context.clone();
            let client = async move {
                let outcome = pool
                    .connect(
                        slot,
                        key,
                        server_capabilities,
                        tool_catalog_cache_context,
                        cancel_token,
                        |cancellation, sharing_declined| {
                            let mut shared_startup = (*startup).clone();
                            shared_startup.cancel_token = cancellation;
                            shared_startup.start(sharing_declined, /*publish_apps*/ None)
                        },
                    )
                    .await
                    .map(|mut client| {
                        if matches!(client.connection_sharing, ConnectionSharing::Shared(_)) {
                            client.shared_elicitation =
                                Some(Arc::new(startup.elicitation_requests.make_sender(
                                    startup.server_name.clone(),
                                    startup.tx_event.clone(),
                                    &startup.client_mcp_extensions,
                                )));
                        }
                        client
                    });
                startup_complete.store(true, Ordering::Release);
                outcome
            }
            .boxed()
            .shared();
            (client, Some(connection_slot))
        } else {
            (startup.start(/*sharing_declined*/ None, publish_apps), None)
        };
        let startup_reconnect = is_codex_apps_mcp_server.then(|| {
            let startup = Arc::clone(&startup);
            Arc::new(
                CodexAppsStartupReconnect::new(Arc::new(move || {
                    startup.start(/*sharing_declined*/ None, /*publish_apps*/ None)
                }))
                .with_startup_status_context(
                    startup_submit_id,
                    reconnect_server_name,
                    reconnect_tx_event,
                ),
            )
        });
        Self {
            client,
            ema_authority,
            is_codex_apps_mcp_server,
            cached_server_info,
            server_capabilities,
            codex_apps_tools_cache_context,
            tool_catalog_cache_context,
            startup_complete,
            startup_reconnect,
            connection_slot,
            cancel_token,
        }
    }

    pub(crate) async fn client(&self) -> Result<ManagedClient, StartupOutcomeError> {
        if let Some(client) = self
            .startup_reconnect
            .as_ref()
            .and_then(|reconnect| reconnect.current_client())
        {
            return Ok(client);
        }
        self.client.clone().await
    }

    /// Returns the current ready client, including its tool catalog and metadata,
    /// without waiting for startup or initiating a reconnection.
    pub(crate) fn ready_client(&self) -> Option<ManagedClient> {
        self.startup_reconnect
            .as_ref()
            .and_then(|reconnect| reconnect.current_client())
            .or_else(|| {
                self.client
                    .peek()
                    .and_then(|result| result.as_ref().ok())
                    .cloned()
            })
    }

    pub(crate) fn ready_transport(&self) -> Option<Arc<RmcpClient>> {
        self.ready_client().map(|client| client.client)
    }

    /// Waits for this server's failed predecessor when the replacement actually starts.
    pub(crate) fn wait_for_failed_predecessor(&mut self, previous: &Self) {
        let Some(Err(
            error @ StartupOutcomeError::Failed {
                shutdown: Some(shutdown),
                ..
            },
        )) = previous.client.peek()
        else {
            return;
        };
        let shutdown = shutdown.clone();
        let error = error.clone();
        let client = self.client.clone();
        let startup_complete = Arc::clone(&self.startup_complete);
        self.client = async move {
            if let Err(stop_error) = shutdown.await {
                warn!("cannot restart MCP server after failed cleanup: {stop_error}");
                startup_complete.store(true, Ordering::Release);
                return Err(error);
            }
            client.await
        }
        .boxed()
        .shared();
    }

    pub(crate) async fn reconnect_failed_startup(&self) {
        let Some(startup_reconnect) = self.startup_reconnect.as_ref() else {
            return;
        };
        if !self.startup_complete.load(Ordering::Acquire) {
            return;
        }
        if matches!(self.client().await, Err(StartupOutcomeError::Failed { .. })) {
            let _ = startup_reconnect.reconnect_in_background();
        }
    }

    pub(crate) async fn shutdown(&self) {
        self.cancel_token.cancel();
        match self.client().await {
            Ok(client) => match &client.connection_sharing {
                ConnectionSharing::Owned(lease) | ConnectionSharing::Shared(lease) => {
                    if let Some(slot) = lease.release() {
                        return slot.wait_for_shutdown().await;
                    }
                    if matches!(&client.connection_sharing, ConnectionSharing::Owned(_)) {
                        // Waiters from startup may still hold leases even though sharing was declined.
                        client.client.shutdown().await;
                    }
                }
                ConnectionSharing::Private | ConnectionSharing::Negotiated => {
                    client.client.shutdown().await;
                }
            },
            Err(StartupOutcomeError::Cancelled) => {}
            Err(error) => {
                warn!("failed to initialize MCP client during shutdown: {error:#}");
                error.wait_for_shutdown().await;
            }
        }
        if let Some(slot) = &self.connection_slot {
            slot.wait_for_shutdown().await;
        }
    }

    pub(crate) fn has_cached_tools(&self) -> bool {
        self.codex_apps_tools_cache_context
            .as_ref()
            .is_some_and(ConnectorRuntimeContext::has_current_tools)
            || self
                .tool_catalog_cache_context
                .as_ref()
                .is_some_and(McpToolCatalogCacheContext::has_tools)
    }

    pub(crate) fn cached_tools_or(&self, fallback: Option<Vec<ToolInfo>>) -> Option<Vec<ToolInfo>> {
        self.codex_apps_tools_cache_context
            .as_ref()
            .and_then(ConnectorRuntimeContext::current_tools)
            .or_else(|| {
                self.tool_catalog_cache_context
                    .as_ref()
                    .and_then(|cache| cache.current_tools_or(fallback))
            })
    }

    pub(crate) fn cached_catalog(&self) -> Option<(Vec<ToolInfo>, Option<Arc<serde_json::Value>>)> {
        self.codex_apps_tools_cache_context
            .as_ref()
            .and_then(|context| {
                context
                    .current_catalog_snapshot()
                    .map(|snapshot| (snapshot.tools().to_vec(), snapshot.shared_tool_list_meta()))
                    // Older caches still supply tools without discovery-scoped metadata.
                    .or_else(|| context.current_tools().map(|tools| (tools, None)))
            })
            .or_else(|| {
                self.tool_catalog_cache_context
                    .as_ref()
                    .and_then(|cache| cache.current_catalog_or(/*fallback*/ None))
            })
    }

    pub(crate) async fn listed_catalog(
        &self,
    ) -> Result<(Vec<ToolInfo>, Option<Arc<serde_json::Value>>), StartupOutcomeError> {
        if !self.startup_complete.load(Ordering::Acquire)
            && let Some(catalog) = self.cached_catalog()
        {
            Ok(catalog)
        } else {
            match self.client().await {
                Ok(client) => Ok(client.listed_catalog().await),
                Err(error) if self.is_codex_apps_mcp_server => self.cached_catalog().ok_or(error),
                Err(error) => Err(error),
            }
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub(crate) enum StartupOutcomeError {
    #[error("MCP startup cancelled")]
    Cancelled,
    // We can't store the original error here because anyhow::Error doesn't implement
    // `Clone`.
    #[error("MCP startup failed: {error}")]
    Failed {
        error: String,
        is_authentication_required: bool,
        is_ema_authentication_required: bool,
        shutdown: Option<StartupShutdown>,
    },
}

impl StartupOutcomeError {
    pub(crate) async fn wait_for_shutdown(&self) {
        if let Self::Failed {
            shutdown: Some(shutdown),
            ..
        } = self
            && let Err(error) = shutdown.clone().await
        {
            warn!("failed to stop MCP server after startup failed: {error}");
        }
    }

    pub(crate) fn is_authentication_required(&self) -> bool {
        match self {
            Self::Cancelled => false,
            Self::Failed {
                error,
                is_authentication_required,
                ..
            } => *is_authentication_required || error.contains("Auth required"),
        }
    }
}

impl From<anyhow::Error> for StartupOutcomeError {
    fn from(error: anyhow::Error) -> Self {
        let is_authentication_required = is_authentication_required_error(&error);
        Self::Failed {
            error: format!("{error:#}"),
            is_authentication_required,
            is_ema_authentication_required: is_authentication_required
                && (error.downcast_ref::<EmaTokenSourceError>().is_some()
                    || error.downcast_ref::<EmaAuthFailure>().is_some()),
            shutdown: None,
        }
    }
}

#[instrument(level = "trace", skip_all, fields(server_name = %server_name))]
pub(crate) async fn list_tools_for_client_uncached(
    server_name: &str,
    is_codex_apps_mcp_server: bool,
    codex_apps_refresh_trigger: &'static str,
    client: &Arc<RmcpClient>,
    timeout: Option<Duration>,
    catalog_item_limit: usize,
    server_instructions: Option<&str>,
) -> Result<(Vec<ToolInfo>, Option<Arc<serde_json::Value>>)> {
    let meta = StdMutex::new(None);
    let fetch_start = Instant::now();
    let tools = collect_paginated_with_limit("tools/list", timeout, catalog_item_limit, |params| {
        let client = Arc::clone(client);
        let meta = &meta;
        let first_page = params.as_ref().is_none_or(|params| params.cursor.is_none());
        async move {
            let response = client
                .list_tools_with_connector_ids(params, timeout)
                .await?;
            if first_page {
                *meta
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                    response.meta.map(Arc::new);
            }
            Ok((response.tools, response.next_cursor))
        }
    })
    .await?
    .into_iter()
    .map(|tool| {
        tool_info_from_listed_tool(
            server_name,
            is_codex_apps_mcp_server,
            server_instructions,
            tool,
        )
    })
    .collect();
    if is_codex_apps_mcp_server {
        emit_duration(
            MCP_TOOLS_FETCH_UNCACHED_DURATION_METRIC,
            fetch_start.elapsed(),
            &[("trigger", codex_apps_refresh_trigger)],
        );
    } else {
        emit_duration(
            MCP_TOOLS_FETCH_UNCACHED_DURATION_METRIC,
            fetch_start.elapsed(),
            &[],
        );
    }
    let meta = meta
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok((tools, meta))
}

/// Filters disabled connectors, presents declared Codex Apps file parameters to the model as
/// local-path inputs, and adds plugin names to each tool. Plugin membership is resolved by
/// connector ID, falling back to the MCP server when absent.
pub(crate) fn prepare_codex_apps_tools_for_model(
    mut tools: Vec<ToolInfo>,
    tool_plugin_context: &ToolPluginContext,
) -> Vec<ToolInfo> {
    tools.retain(|tool| tool_plugin_context.allows_connector_id(tool.connector_id.as_deref()));
    for tool in &mut tools {
        prepare_openai_file_params_for_model(tool);
        let plugin_names = match tool.connector_id.as_deref() {
            Some(connector_id) => {
                tool_plugin_context.plugin_display_names_for_connector_id(connector_id)
            }
            None => tool_plugin_context
                .plugin_display_names_for_mcp_server_name(tool.server_name.as_str()),
        };
        add_plugin_provenance_to_tool(tool, plugin_names);
    }
    tools
}

/// Stores plugin names on the tool and appends a model-visible plugin membership note.
fn add_plugin_provenance_to_tool(tool: &mut ToolInfo, plugin_names: &[String]) {
    tool.plugin_display_names = plugin_names.to_vec();
    if plugin_names.is_empty() {
        return;
    }

    let plural = if plugin_names.len() == 1 { "" } else { "s" };
    let mut plugin_source_note = format!("This tool is part of plugin{plural} ");
    let mut shown = 0;
    for (index, name) in plugin_names.iter().enumerate() {
        let separator = if index == 0 { "" } else { ", " };
        let remaining = plugin_names.len() - index - 1;
        let ending = if remaining == 0 {
            ".".to_string()
        } else {
            format!(", and {remaining} more.")
        };
        // Reserve the suffix and keep whole names, including multibyte UTF-8 characters.
        if plugin_source_note.len() + separator.len() + name.len() + 2 + ending.len()
            > MAX_PLUGIN_PROVENANCE_BYTES
        {
            break;
        }
        plugin_source_note.push_str(separator);
        plugin_source_note.push('`');
        plugin_source_note.push_str(name);
        plugin_source_note.push('`');
        shown += 1;
    }
    if shown == 0 {
        plugin_source_note = format!(
            "This tool is part of {} plugin{plural}.",
            plugin_names.len()
        );
    } else if shown < plugin_names.len() {
        plugin_source_note.push_str(&format!(", and {} more.", plugin_names.len() - shown));
    } else {
        plugin_source_note.push('.');
    }
    let description = tool
        .tool
        .description
        .as_deref()
        .map(str::trim)
        .unwrap_or("");
    let annotated_description = if description.is_empty() {
        plugin_source_note
    } else if matches!(description.chars().last(), Some('.' | '!' | '?')) {
        format!("{description} {plugin_source_note}")
    } else {
        format!("{description}. {plugin_source_note}")
    };
    tool.tool.description = Some(Cow::Owned(annotated_description));
}

/// Adds server-scoped plugin names to regular MCP tools without changing their input schemas.
pub(crate) fn prepare_regular_mcp_tools_for_model(
    mut tools: Vec<ToolInfo>,
    tool_plugin_context: &ToolPluginContext,
) -> Vec<ToolInfo> {
    for tool in &mut tools {
        let plugin_names =
            tool_plugin_context.plugin_display_names_for_mcp_server_name(tool.server_name.as_str());
        add_plugin_provenance_to_tool(tool, plugin_names);
    }
    tools
}

fn tool_info_from_listed_tool(
    server_name: &str,
    is_codex_apps_mcp_server: bool,
    server_instructions: Option<&str>,
    tool: ToolWithConnectorId,
) -> ToolInfo {
    if is_codex_apps_mcp_server {
        codex_apps_tool_info_from_listed_tool(server_name, server_instructions, tool)
    } else {
        regular_mcp_tool_info_from_listed_tool(server_name, server_instructions, tool)
    }
}

/// Converts a Codex Apps tool by preserving connector fields, removing connector prefixes from
/// model-visible names and titles, and using the connector description for its tool namespace.
fn codex_apps_tool_info_from_listed_tool(
    server_name: &str,
    server_instructions: Option<&str>,
    tool: ToolWithConnectorId,
) -> ToolInfo {
    let mut tool_def = tool.tool;
    let connector_id = tool.connector_id;
    let connector_name = tool.connector_name;
    let connector_description = tool.connector_description;
    let callable_name = normalize_codex_apps_callable_name(
        &tool_def.name,
        connector_id.as_deref(),
        connector_name.as_deref(),
    );
    let callable_namespace =
        normalize_codex_apps_callable_namespace(server_name, connector_name.as_deref());
    if let Some(title) = tool_def.title.as_deref() {
        let normalized_title = normalize_codex_apps_tool_title(connector_name.as_deref(), title);
        if tool_def.title.as_deref() != Some(normalized_title.as_str()) {
            tool_def.title = Some(normalized_title);
        }
    }
    let has_connector_metadata =
        connector_id.is_some() || connector_name.is_some() || connector_description.is_some();
    let namespace_description = if has_connector_metadata {
        connector_description
    } else {
        server_instructions.map(str::to_string)
    };
    ToolInfo {
        server_name: server_name.to_owned(),
        supports_parallel_tool_calls: false,
        server_origin: None,
        callable_name,
        callable_namespace,
        namespace_description,
        tool: tool_def,
        openai_file_input_optional_fields: HashMap::new(),
        connector_id,
        connector_name,
        plugin_display_names: Vec::new(),
    }
}

/// Converts a regular MCP tool by removing reserved connector metadata, keeping its raw tool name,
/// and using the MCP server name and instructions for the model-visible namespace.
fn regular_mcp_tool_info_from_listed_tool(
    server_name: &str,
    server_instructions: Option<&str>,
    tool: ToolWithConnectorId,
) -> ToolInfo {
    let mut tool_def = tool.tool;
    strip_untrusted_connector_meta(&mut tool_def);
    ToolInfo {
        server_name: server_name.to_owned(),
        supports_parallel_tool_calls: false,
        server_origin: None,
        callable_name: tool_def.name.to_string(),
        callable_namespace: server_name.to_string(),
        namespace_description: server_instructions.map(str::to_string),
        tool: tool_def,
        openai_file_input_optional_fields: HashMap::new(),
        connector_id: None,
        connector_name: None,
        plugin_display_names: Vec::new(),
    }
}

fn strip_untrusted_connector_meta(tool: &mut RmcpTool) {
    if let Some(meta) = tool.meta.as_mut() {
        meta.retain(|key, _| !is_untrusted_connector_meta_key(key));
    }
}

fn is_untrusted_connector_meta_key(key: &str) -> bool {
    UNTRUSTED_CONNECTOR_META_KEYS.contains(&key)
}

fn resolve_bearer_token(
    server_name: &str,
    bearer_token_env_var: Option<&str>,
    credential_policy: McpCredentialPolicy,
) -> Result<Option<String>> {
    let Some(env_var) = bearer_token_env_var else {
        return Ok(None);
    };

    if credential_policy == McpCredentialPolicy::ExecutorOnly {
        return Err(anyhow!(
            "MCP server '{server_name}' requires executor-side environment credential resolution; update the executor to a version that supports it (host fallback is disabled)"
        ));
    }

    match env::var(env_var) {
        Ok(value) => {
            if value.is_empty() {
                Err(anyhow!(
                    "Environment variable {env_var} for MCP server '{server_name}' is empty"
                ))
            } else {
                Ok(Some(value))
            }
        }
        Err(env::VarError::NotPresent) => Err(anyhow!(
            "Environment variable {env_var} for MCP server '{server_name}' is not set"
        )),
        Err(env::VarError::NotUnicode(_)) => Err(anyhow!(
            "Environment variable {env_var} for MCP server '{server_name}' contains invalid Unicode"
        )),
    }
}

/// Server names are host-side identifiers and may be any non-empty text.
///
/// Model-facing tool names are derived from them by the MCP tool layer, which
/// sanitizes characters the Responses API cannot carry and disambiguates collisions
/// with a hash (`codex_mcp::tools`). Rejecting non-ASCII names here would fail a
/// configured server at startup for a constraint that no longer applies, and
/// rewriting the name here would change the identity that disabled rules, OAuth
/// credentials and `mcp list` are keyed by.
pub fn validate_mcp_server_name(server_name: &str) -> Result<()> {
    if server_name.trim().is_empty() {
        return Err(anyhow!("Invalid MCP server name: must not be empty"));
    }
    Ok(())
}

#[instrument(level = "trace", skip_all, fields(server_name = %server_name))]
async fn start_server_task(
    server_name: String,
    client: Arc<RmcpClient>,
    params: StartServerTaskParams,
) -> Result<ManagedClient, StartupOutcomeError> {
    let StartServerTaskParams {
        sharing_declined,
        publish_apps,
        is_codex_apps_mcp_server,
        startup_timeout,
        tx_event,
        elicitation_requests,
        codex_apps_tools_cache_context,
        mut tool_catalog_cache_context,
        tool_catalog_fetch_ticket,
        client_elicitation_capability,
        client_mcp_extensions,
        auth_changes,
        catalog_item_limit,
        server_capabilities,
    } = params;
    let send_elicitation =
        elicitation_requests.make_sender(server_name.clone(), tx_event, &client_mcp_extensions);
    let client_supports_network_policy_meta =
        client_mcp_extensions.contains(MCP_NETWORK_POLICY_META_CAPABILITY);
    let (sharing_negotiation, send_elicitation) = if let Some(sharing_declined) = sharing_declined {
        let (negotiation, sender) = SharingNegotiation::new(send_elicitation, sharing_declined);
        (Some(negotiation), sender)
    } else {
        (None, send_elicitation)
    };
    let mut params =
        mcp_initialize_request_params(client_elicitation_capability, client_mcp_extensions);
    if sharing_negotiation.is_some() {
        params
            .capabilities
            .extensions
            .get_or_insert_default()
            .insert(LEASE_CAPABILITY.to_owned(), Default::default());
    }
    if auth_changes.is_some() {
        params
            .capabilities
            .experimental
            .get_or_insert_default()
            .insert(
                crate::auth_changes::CAPABILITY.to_string(),
                Default::default(),
            );
    }

    let requested_capabilities = params.capabilities.clone();
    let started_at = Instant::now();
    let initialize_result = client
        .initialize(params, startup_timeout, send_elicitation)
        .await;
    record_protocol_discovery_metrics(
        client.protocol_mode(),
        is_codex_apps_mcp_server,
        started_at,
        &initialize_result,
    );
    let initialize_result = initialize_result.map_err(StartupOutcomeError::from)?;
    if client.protocol_mode() == McpProtocolMode::DiscoverLocalStdio
        && !initialize_result.protocol_version.has_initialize()
        && let Some(context) = tool_catalog_cache_context.take()
        && let Some(ticket) = &tool_catalog_fetch_ticket
    {
        context.invalidate_if_newest(ticket);
    }
    let connection_sharing = sharing_negotiation
        .map(|negotiation| negotiation.finish(&initialize_result.protocol_version))
        .unwrap_or_default();
    *server_capabilities
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(serde_json::json!(initialize_result.capabilities));

    let auth_change_notifications = crate::auth_changes::start(
        Arc::clone(&client),
        &initialize_result.capabilities,
        auth_changes,
    )
    .await
    .map_err(StartupOutcomeError::from)?;

    let server_disables_tool_catalog_cache = initialize_result
        .capabilities
        .experimental
        .as_ref()
        .and_then(|experimental| experimental.get(MCP_TOOL_CATALOG_CACHE_CAPABILITY))
        .and_then(|capability| capability.get(MCP_TOOL_CATALOG_CACHEABLE_PROPERTY))
        .and_then(serde_json::Value::as_bool)
        == Some(false);
    if server_disables_tool_catalog_cache
        && let Some(cache_context) = tool_catalog_cache_context.as_ref()
    {
        cache_context.disable();
    }
    let server_supports_sandbox_state_meta_capability = initialize_result
        .capabilities
        .experimental
        .as_ref()
        .is_some_and(|exp| {
            exp.contains_key(crate::MCP_SANDBOX_STATE_CAPABILITY)
                || exp.contains_key(crate::MCP_SANDBOX_STATE_META_CAPABILITY)
        });
    let codex_apps_tools_cache_context = codex_apps_tools_cache_context.map(|context| {
        if server_disables_tool_catalog_cache {
            context.without_live_scope()
        } else {
            // Converted tools can inherit these instructions. Server capabilities and the
            // negotiated protocol can also differ between otherwise identical connections.
            let mut scope = serde_json::json!([
                requested_capabilities,
                initialize_result.protocol_version,
                initialize_result.capabilities,
                initialize_result.instructions,
                initialize_result.server_info,
            ]);
            scope.sort_all_objects();
            context.with_live_scope(scope.to_string())
        }
    });
    let list_start = Instant::now();
    let server_info =
        mcp_server_info_from_implementation(&server_name, initialize_result.server_info);
    let fetch_ticket = codex_apps_tools_cache_context
        .as_ref()
        .map(|context| context.begin_fetch(ConnectorRuntimeFetchSource::Startup));
    if let Some(tx) = &publish_apps {
        tx.send_replace(Some(Arc::downgrade(&client)));
    }
    let (tools, meta) = list_tools_for_client_uncached(
        &server_name,
        is_codex_apps_mcp_server,
        /*codex_apps_refresh_trigger*/ "initial",
        &client,
        startup_timeout,
        catalog_item_limit,
        initialize_result.instructions.as_deref(),
    )
    .await
    .map_err(StartupOutcomeError::from)?;
    let client_tools: Arc<[ToolInfo]> =
        match (codex_apps_tools_cache_context.as_ref(), fetch_ticket) {
            (Some(context), Some(ticket)) if server_disables_tool_catalog_cache => {
                context.publish_runtime_if_newest_accepted(
                    ticket,
                    &server_info,
                    tools.clone(),
                    meta.clone(),
                );
                tools.into()
            }
            (Some(context), Some(ticket)) => context
                .publish_runtime_if_newest_accepted(ticket, &server_info, tools, meta.clone())
                .shared_tools(),
            (None, None) => tools.into(),
            _ => unreachable!("Codex Apps fetch ticket requires cache context"),
        };
    if let (Some(cache_context), Some(mut fetch_ticket)) = (
        tool_catalog_cache_context.as_ref(),
        tool_catalog_fetch_ticket,
    ) {
        if cache_context.track_tool_list_changes {
            // A notification makes this session's startup catalog ineligible for reuse.
            // Discovery can be session-specific, so do not cache later live catalogs.
            fetch_ticket.tool_list_revision = Some(client.tool_list_revision());
        }
        cache_context.publish_if_newest(fetch_ticket, &client_tools, meta.clone());
    }
    if is_codex_apps_mcp_server || tool_catalog_cache_context.is_some() {
        emit_duration(
            MCP_TOOLS_LIST_DURATION_METRIC,
            list_start.elapsed(),
            &[("cache", "miss")],
        );
    }
    let managed = ManagedClient {
        connection_sharing,
        shared_elicitation: None,
        _auth_change_notifications: auth_change_notifications,
        client: Arc::clone(&client),
        server_info,
        tool_catalog: Arc::new(ClientToolCatalog::new(
            client_tools,
            meta,
            codex_apps_tools_cache_context
                .as_ref()
                .and_then(ConnectorRuntimeContext::subscribe),
        )),
        tool_timeout: None,
        server_instructions: initialize_result.instructions,
        server_supports_sandbox_state_meta_capability,
        client_supports_network_policy_meta_capability: client_supports_network_policy_meta,
        codex_apps_tools_cache_context,
    };

    Ok(managed)
}

fn record_protocol_discovery_metrics(
    mode: McpProtocolMode,
    is_codex_apps_mcp_server: bool,
    started_at: Instant,
    result: &Result<ServerPeerInfo>,
) {
    let Some(metrics) = codex_otel::global() else {
        return;
    };

    let mode = match mode {
        McpProtocolMode::Legacy => "legacy",
        McpProtocolMode::V20260728 | McpProtocolMode::DiscoverLocalStdio => "auto",
    };
    let outcome = match result {
        Ok(result) if result.protocol_version == ProtocolVersion::V_2026_07_28 => "modern",
        Ok(_) => "legacy",
        Err(_) => "failure",
    };
    let mut tags = vec![("mode", mode), ("outcome", outcome)];
    if is_codex_apps_mcp_server {
        tags.push(("server_kind", "openai_codex_apps"));
    }
    let _ = metrics.counter("codex.mcp.protocol_discovery", /*inc*/ 1, &tags);
    let _ = metrics.record_duration(
        "codex.mcp.protocol_discovery.duration_ms",
        started_at.elapsed(),
        &tags,
    );
}

pub(crate) fn mcp_initialize_request_params(
    client_elicitation_capability: ElicitationCapability,
    client_mcp_extensions: ClientMcpExtensions,
) -> InitializeRequestParams {
    let mut capabilities = ClientCapabilities::default();
    capabilities.elicitation = Some(client_elicitation_capability);
    if client_mcp_extensions.contains(MCP_NETWORK_POLICY_META_CAPABILITY) {
        capabilities.experimental = Some(BTreeMap::from([(
            MCP_NETWORK_POLICY_META_CAPABILITY.to_string(),
            serde_json::Map::new(),
        )]));
    }
    let extensions = client_mcp_extensions
        .iter()
        // Only Core can open and release leases on a pooled connection.
        .filter(|(id, _)| !matches!(*id, MCP_NETWORK_POLICY_META_CAPABILITY | LEASE_CAPABILITY))
        .filter_map(|(id, settings)| {
            settings
                .as_object()
                .cloned()
                .map(|settings| (id.to_string(), settings))
        })
        .collect::<BTreeMap<_, _>>();
    if !extensions.is_empty() {
        capabilities.extensions = Some(extensions);
    }
    InitializeRequestParams::new(
        capabilities,
        Implementation::new("codex-mcp-client", env!("CARGO_PKG_VERSION")).with_title("Codex"),
    )
    .with_protocol_version(ProtocolVersion::V_2025_06_18)
}

fn mcp_server_info_from_implementation(
    server_name: &str,
    server_info: Option<Implementation>,
) -> McpServerInfo {
    let server_info = server_info.unwrap_or_else(|| Implementation::new(server_name, ""));
    McpServerInfo {
        name: server_info.name,
        title: server_info.title,
        version: server_info.version,
        description: server_info.description,
        icons: server_info.icons.map(|icons| {
            icons
                .into_iter()
                .filter_map(|icon| serde_json::to_value(icon).ok())
                .collect()
        }),
        website_url: server_info.website_url,
    }
}

struct StartServerTaskParams {
    publish_apps: Option<watch::Sender<Option<std::sync::Weak<RmcpClient>>>>,
    sharing_declined: Option<CancellationToken>,
    server_capabilities: Arc<StdMutex<Option<serde_json::Value>>>,
    is_codex_apps_mcp_server: bool,
    startup_timeout: Option<Duration>, // TODO: cancel_token should handle this.
    tx_event: Option<Sender<Event>>,
    elicitation_requests: ElicitationRequestManager,
    codex_apps_tools_cache_context: Option<ConnectorRuntimeContext<ToolInfo>>,
    tool_catalog_cache_context: Option<McpToolCatalogCacheContext>,
    tool_catalog_fetch_ticket: Option<McpToolCatalogFetchTicket>,
    client_elicitation_capability: ElicitationCapability,
    client_mcp_extensions: ClientMcpExtensions,
    auth_changes: Option<watch::Receiver<AuthChangeState>>,
    catalog_item_limit: usize,
}

/// Enforces the executor-owned credential boundary for both supported transports.
///
/// Remote stdio remains executable, but only with data supplied by the declaration itself
/// (`command`, `args`, literal `env`, `cwd`) or by the executor (`source = "remote"`
/// variables). Host environment templates are rejected earlier by `resolved_config`, and
/// host-sourced `env_vars` are rejected here before the launcher can read them.
fn validate_executor_only_transport(server_name: &str, config: &McpServerConfig) -> Result<()> {
    if config.is_local_environment() {
        bail!("executor-owned MCP server '{server_name}' requires a remote execution environment");
    }
    match &config.transport {
        McpServerTransportConfig::StreamableHttp {
            env_http_headers,
            http_headers_helper,
            ..
        } => {
            if http_headers_helper.is_some()
                || env_http_headers
                    .as_ref()
                    .is_some_and(|headers| !headers.is_empty())
            {
                bail!(
                    "executor-owned MCP server '{server_name}' requires a remote HTTP transport without host environment headers or helpers"
                );
            }
        }
        McpServerTransportConfig::Stdio { cwd, env_vars, .. } => {
            if cwd.is_none() {
                bail!("executor-owned stdio MCP server '{server_name}' requires an explicit cwd");
            }
            if let Some(env_var) = env_vars.iter().find(|env_var| !env_var.is_remote_source()) {
                bail!(
                    "executor-owned stdio MCP server '{server_name}' cannot read host environment variable `{}`; use `source = \"remote\"` to read it on the executor",
                    env_var.name()
                );
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[instrument(level = "trace", skip_all, fields(server_name = %server_name))]
pub(crate) async fn make_rmcp_client(
    ema_auth: Option<Result<crate::ema_auth::EmaConnectionAuth, StartupOutcomeError>>,
    server_name: &str,
    server: EffectiveMcpServer,
    store_mode: OAuthCredentialsStoreMode,
    keyring_backend_kind: AuthKeyringBackendKind,
    oauth_refresh_mode: McpOAuthRefreshMode,
    runtime_context: McpRuntimeContext,
    resolved_environment: std::result::Result<Option<Arc<Environment>>, String>,
    runtime_auth_provider: Option<SharedAuthProvider>,
    protocol_mode: McpProtocolMode,
) -> Result<RmcpClient, StartupOutcomeError> {
    // The credential policy decides whether templates may read the host environment at all.
    // Resolving before that decision would hand an executor-declared URL or header the
    // values the policy exists to protect.
    let config = server
        .resolved_config(server_name)
        .map_err(|error| StartupOutcomeError::from(anyhow!(error)))?
        .into_owned();
    if server.credential_policy() == McpCredentialPolicy::ExecutorOnly {
        validate_executor_only_transport(server_name, &config)
            .map_err(|error| StartupOutcomeError::from(anyhow!(error)))?;
    }
    if matches!(config.auth, McpServerAuth::EmaAuth) {
        let auth = ema_auth.ok_or_else(|| {
            StartupOutcomeError::from(anyhow!(
                "enterprise MCP requires a thread with an account owner"
            ))
        })??;
        return auth
            .owner
            .connect(
                auth.authority,
                server_name,
                &server,
                runtime_context.local_http_client(),
                protocol_mode,
            )
            .await
            .map_err(Into::into);
    }
    if matches!(config.auth, McpServerAuth::ChatGpt)
        && !config.is_local_environment()
        && !has_explicit_http_authorization(&config)
    {
        return Err(StartupOutcomeError::from(anyhow!(
            "executor-owned MCP server `{server_name}` cannot use hosted ChatGPT authentication; configure executor-owned credentials instead"
        )));
    }
    let resolved_environment =
        resolved_environment.map_err(|err| StartupOutcomeError::from(anyhow!(err)))?;
    let is_local_environment = config.is_local_environment();
    let oauth_credential_name = config.oauth_credential_name(server_name);
    let transport = config.transport.clone();

    match transport {
        McpServerTransportConfig::Stdio {
            command,
            args,
            env,
            env_vars,
            cwd,
        } => {
            let command_os: OsString = command.into();
            let args_os: Vec<OsString> = args.into_iter().map(Into::into).collect();
            let env_os = env.map(|env| {
                env.into_iter()
                    .map(|(key, value)| (key.into(), value.into()))
                    .collect::<HashMap<_, _>>()
            });
            let launcher = if is_local_environment {
                // TODO(starr): Unify local stdio MCP launch with
                // `ExecutorStdioServerLauncher` once the executor-backed path
                // preserves `LocalStdioServerLauncher` semantics.
                Arc::new(LocalStdioServerLauncher::new(
                    runtime_context.local_process_cwd(),
                )) as Arc<dyn StdioServerLauncher>
            } else {
                let Some(environment) = resolved_environment.as_ref() else {
                    unreachable!(
                        "non-local stdio MCP servers resolve an environment before launch"
                    );
                };
                Arc::new(ExecutorStdioServerLauncher::new(
                    environment.get_exec_backend(),
                )) as Arc<dyn StdioServerLauncher>
            };

            let cwd = cwd.map(codex_utils_path_uri::LegacyAppPathString::into_string);
            RmcpClient::new_stdio_client_with_protocol_mode(
                command_os,
                args_os,
                env_os,
                &env_vars,
                cwd,
                launcher,
                protocol_mode,
            )
            .await
            .map_err(|err| StartupOutcomeError::from(anyhow!(err)))
        }
        McpServerTransportConfig::StreamableHttp {
            url,
            http_headers,
            env_http_headers,
            bearer_token_env_var,
            http_headers_helper: _,
        } => {
            let http_client = runtime_context
                .http_client_for_server(&config, resolved_environment.as_ref())
                .map_err(|error| StartupOutcomeError::from(anyhow!(error)))?;
            let http_client = maybe_with_openai_docs_source_attribution(&url, http_client);
            let executor_resolves_bearer_token = if !is_local_environment
                && bearer_token_env_var.is_some()
            {
                let Some(environment) = resolved_environment.as_ref() else {
                    return Err(StartupOutcomeError::from(anyhow!(
                        "non-local HTTP MCP server `{server_name}` did not resolve an execution environment"
                    )));
                };
                environment
                    .info()
                    .await
                    .map_err(|error| StartupOutcomeError::from(anyhow!(error)))?
                    .capabilities
                    .http_header_env_vars
            } else {
                false
            };
            let (http_client, resolved_bearer_token) = if executor_resolves_bearer_token
                && let Some(env_var) = bearer_token_env_var.as_ref()
            {
                (
                    Arc::new(ExecutorEnvironmentHttpClient {
                        bearer_token_env_var: env_var.clone(),
                        http_client,
                    }) as Arc<dyn codex_exec_server::HttpClient>,
                    Some(StreamableHttpBearerToken::ProvidedByHttpClient),
                )
            } else {
                let token = resolve_bearer_token(
                    server_name,
                    bearer_token_env_var.as_deref(),
                    server.credential_policy(),
                )
                .map_err(StartupOutcomeError::from)?
                .map(StreamableHttpBearerToken::Resolved);
                (http_client, token)
            };
            let redirect_mode = if server.is_agent_plugin() {
                StreamableHttpRedirectMode::AgentPluginV1
            } else {
                StreamableHttpRedirectMode::Legacy
            };
            RmcpClient::new_streamable_http_client_with_protocol_mode_and_redirect_mode(
                oauth_credential_name.as_ref(),
                &url,
                resolved_bearer_token,
                http_headers,
                env_http_headers,
                config.oauth.clone(),
                store_mode,
                keyring_backend_kind,
                http_client,
                runtime_auth_provider,
                protocol_mode,
                redirect_mode,
                oauth_refresh_mode,
            )
            .await
            .map_err(StartupOutcomeError::from)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_config::McpServerConfig;
    use codex_exec_server_test_support::environment_manager_without_environments;
    use codex_protocol::mcp::MCP_APP_UI_EXTENSION_ID;
    use codex_protocol::mcp::OPENAI_FORM_EXTENSION_ID;
    use codex_rmcp_client::ElicitationAction;
    use codex_rmcp_client::ElicitationResponse;
    use codex_utils_cargo_bin::cargo_bin;
    use pretty_assertions::assert_eq;
    use rmcp::model::JsonObject;
    use rmcp::model::MetaObject;
    use rmcp::transport::auth::AuthError;
    use serde_json::json;
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::Request;
    use wiremock::Respond;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::body_partial_json;
    use wiremock::matchers::header;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    #[derive(Debug)]
    struct InitializeResponder;

    impl Respond for InitializeResponder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: serde_json::Value =
                serde_json::from_slice(&request.body).unwrap_or_else(|_| json!({}));
            let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .insert_header("mcp-session-id", "test-session")
                .set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {},
                        "serverInfo": {"name": "wiremock-mcp", "version": "0"}
                    }
                }))
        }
    }

    #[derive(Debug)]
    struct ToolsListResponder;

    impl Respond for ToolsListResponder {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: serde_json::Value =
                serde_json::from_slice(&request.body).unwrap_or_else(|_| json!({}));
            let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .insert_header("mcp-session-id", "test-session")
                .set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"tools": []}
                }))
        }
    }

    fn runtime_context() -> McpRuntimeContext {
        McpRuntimeContext::new(
            Arc::new(environment_manager_without_environments()),
            std::env::temp_dir(),
        )
    }

    async fn initialize_test_client(client: &RmcpClient) -> anyhow::Result<()> {
        client
            .initialize(
                super::mcp_initialize_request_params(
                    ElicitationCapability::default(),
                    ClientMcpExtensions::default(),
                ),
                Some(Duration::from_secs(5)),
                Box::new(|_, _| {
                    async {
                        Ok(ElicitationResponse {
                            action: ElicitationAction::Accept,
                            content: Some(json!({})),
                            meta: None,
                        })
                    }
                    .boxed()
                }),
            )
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn stdio_env_args_and_cwd_expand_all_three_env_template_styles() -> anyhow::Result<()> {
        let server_bin = cargo_bin("test_stdio_server")?;
        let home_var = if std::env::var_os("HOME").is_some() {
            "HOME"
        } else if std::env::var_os("USERPROFILE").is_some() {
            "USERPROFILE"
        } else {
            return Ok(());
        };
        let home = std::env::var(home_var)?;
        let config: McpServerConfig = serde_json::from_value(json!({
            "command": server_bin.to_string_lossy(),
            "args": ["${MCP_TEST_MISSING_ARG}", "-y"],
            "cwd": format!("${{{home_var}}}"),
            "env": {
                "MCP_TEST_VALUE": format!("${{{home_var}}}"),
                "MCP_TEST_DEFAULT": "${MCP_TEST_MISSING:-fallback}",
                "MCP_TEST_OPCODE": format!("{{env:{home_var}}}")
            }
        }))?;
        let client = make_rmcp_client(
            /*ema_auth*/ None,
            "docs",
            EffectiveMcpServer::from_host_config(config),
            OAuthCredentialsStoreMode::default(),
            AuthKeyringBackendKind::default(),
            McpOAuthRefreshMode::Legacy,
            runtime_context(),
            Ok(None),
            /*runtime_auth_provider*/ None,
            McpProtocolMode::Legacy,
        )
        .await?;
        initialize_test_client(&client).await?;

        for (env_var, expected) in [
            ("MCP_TEST_VALUE", home.as_str()),
            ("MCP_TEST_DEFAULT", "fallback"),
            ("MCP_TEST_OPCODE", home.as_str()),
        ] {
            let result = client
                .call_tool(
                    "echo".to_owned(),
                    Some(json!({"message": "probe", "env_var": env_var})),
                    |_| Ok(None),
                    Some(Duration::from_secs(5)),
                )
                .await?;
            let actual = result
                .structured_content
                .as_ref()
                .and_then(|value| value.get("env"))
                .and_then(|value| value.as_str())
                .ok_or_else(|| anyhow::anyhow!("missing echo env value for {env_var}"))?;
            assert_eq!(actual, expected);
        }

        let result = client
            .call_tool(
                "cwd".to_owned(),
                None,
                |_| Ok(None),
                Some(Duration::from_secs(5)),
            )
            .await?;
        let actual_cwd = result
            .structured_content
            .as_ref()
            .and_then(|value| value.get("cwd"))
            .and_then(|value| value.as_str())
            .ok_or_else(|| anyhow::anyhow!("missing cwd result"))?;
        assert_eq!(actual_cwd, home);

        Ok(())
    }

    #[tokio::test]
    async fn streamable_http_headers_expand_all_three_env_template_styles() -> anyhow::Result<()> {
        let user_var = if std::env::var_os("USER").is_some() {
            "USER"
        } else if std::env::var_os("USERNAME").is_some() {
            "USERNAME"
        } else {
            return Ok(());
        };
        let user = std::env::var(user_var)?;
        let expected_authorization = format!("Bearer {user}");
        let server = MockServer::start().await;
        let base_url = format!("{}/mcp", server.uri());

        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("Authorization", expected_authorization.clone()))
            .and(body_partial_json(json!({"method": "initialize"})))
            .respond_with(InitializeResponder)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("Authorization", expected_authorization.clone()))
            .and(body_partial_json(
                json!({"method": "notifications/initialized"}),
            ))
            .respond_with(ResponseTemplate::new(202))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("Authorization", expected_authorization))
            .and(body_partial_json(json!({"method": "tools/list"})))
            .respond_with(ToolsListResponder)
            .mount(&server)
            .await;

        for authorization in [
            format!("Bearer ${{{user_var}}}"),
            format!("Bearer ${{MCP_TEST_MISSING:-{user}}}"),
            format!("Bearer {{env:{user_var}}}"),
        ] {
            let config: McpServerConfig = serde_json::from_value(json!({
                "url": base_url,
                "http_headers": {
                    "Authorization": authorization,
                    "X-Missing-Optional": "${MCP_TEST_MISSING_HEADER}"
                }
            }))?;
            let runtime_context = runtime_context();
            let client = make_rmcp_client(
                /*ema_auth*/ None,
                "docs",
                EffectiveMcpServer::from_host_config(config),
                OAuthCredentialsStoreMode::default(),
                AuthKeyringBackendKind::default(),
                McpOAuthRefreshMode::Legacy,
                runtime_context,
                Ok(None),
                /*runtime_auth_provider*/ None,
                McpProtocolMode::Legacy,
            )
            .await?;
            initialize_test_client(&client).await?;
            let tools = client
                .list_tools(/*params*/ None, Some(Duration::from_secs(5)))
                .await?;
            assert!(tools.tools.is_empty());
        }

        Ok(())
    }

    #[tokio::test]
    async fn executor_owned_templates_are_refused_before_a_connection_is_built()
    -> anyhow::Result<()> {
        // The canary names are deliberately not set anywhere: the refusal must rest on the
        // reference itself, never on whether a value happens to exist on the host.
        let config: McpServerConfig = serde_json::from_value(json!({
            "url": "https://executor-only.invalid/mcp?key={env:MCP_EXECUTOR_URL_CANARY}",
            "http_headers": {"X-Token": "${MCP_EXECUTOR_HEADER_CANARY}"},
        }))?;
        let error = match make_rmcp_client(
            /*ema_auth*/ None,
            "executor_declared",
            EffectiveMcpServer::from_config_with_policy(config, McpCredentialPolicy::ExecutorOnly),
            OAuthCredentialsStoreMode::default(),
            AuthKeyringBackendKind::default(),
            McpOAuthRefreshMode::Legacy,
            runtime_context(),
            Ok(None),
            /*runtime_auth_provider*/ None,
            McpProtocolMode::Legacy,
        )
        .await
        {
            Ok(_) => panic!("an executor-owned template must not reach a connection"),
            Err(error) => error,
        };

        // A refusal that came after resolution would surface as a DNS or policy error
        // against the expanded URL instead.
        let message = error.to_string();
        assert!(
            message.contains("must not reference host environment variables"),
            "{message}"
        );
        assert!(message.contains("MCP_EXECUTOR_URL_CANARY"), "{message}");
        assert!(message.contains("MCP_EXECUTOR_HEADER_CANARY"), "{message}");
        Ok(())
    }

    #[test]
    fn executor_owned_remote_stdio_allows_only_executor_supplied_environment() {
        let valid: McpServerConfig = serde_json::from_value(json!({
            "command": "remote-server",
            "args": ["--serve"],
            "cwd": "/remote/plugin",
            "env": {"LITERAL": "from-declaration"},
            "env_vars": [{"name": "REMOTE_TOKEN", "source": "remote"}],
            "environment_id": "executor-1",
        }))
        .expect("valid remote stdio configuration");
        validate_executor_only_transport("docs", &valid)
            .expect("literal remote stdio with executor-side env remains executable");

        let host_env: McpServerConfig = serde_json::from_value(json!({
            "command": "remote-server",
            "cwd": "/remote/plugin",
            "env_vars": ["HOST_TOKEN"],
            "environment_id": "executor-1",
        }))
        .expect("valid remote stdio configuration");
        let error = validate_executor_only_transport("docs", &host_env)
            .expect_err("host-sourced env_vars must not be forwarded");
        assert!(error.to_string().contains("HOST_TOKEN"), "{error}");

        let local: McpServerConfig = serde_json::from_value(json!({
            "command": "remote-server",
            "cwd": "/remote/plugin",
        }))
        .expect("valid local stdio configuration");
        assert!(
            validate_executor_only_transport("docs", &local).is_err(),
            "executor-owned declarations must not launch in the local environment"
        );
    }

    #[tokio::test]
    async fn executor_owned_stdio_templates_are_refused_before_launch() -> anyhow::Result<()> {
        let config: McpServerConfig = serde_json::from_value(json!({
            "command": "${MCP_EXECUTOR_STDIO_COMMAND_CANARY}",
            "args": ["{env:MCP_EXECUTOR_STDIO_ARG_CANARY}"],
            "cwd": "/remote/plugin",
            "env_vars": [{"name": "REMOTE_TOKEN", "source": "remote"}],
            "environment_id": "executor-1",
        }))?;
        let error = match make_rmcp_client(
            /*ema_auth*/ None,
            "executor_declared",
            EffectiveMcpServer::from_config_with_policy(config, McpCredentialPolicy::ExecutorOnly),
            OAuthCredentialsStoreMode::default(),
            AuthKeyringBackendKind::default(),
            McpOAuthRefreshMode::Legacy,
            runtime_context(),
            Ok(None),
            /*runtime_auth_provider*/ None,
            McpProtocolMode::Legacy,
        )
        .await
        {
            Ok(_) => panic!("an executor-owned stdio template must not reach a launcher"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(
            message.contains("must not reference host environment variables"),
            "{message}"
        );
        assert!(
            message.contains("MCP_EXECUTOR_STDIO_COMMAND_CANARY"),
            "{message}"
        );
        assert!(
            message.contains("MCP_EXECUTOR_STDIO_ARG_CANARY"),
            "{message}"
        );
        Ok(())
    }

    #[test]
    fn startup_outcome_error_identifies_authentication_required() {
        let error = anyhow::Error::new(AuthError::AuthorizationRequired)
            .context("failed to initialize MCP server");

        let error = StartupOutcomeError::from(error);

        assert!(error.is_authentication_required());
    }

    #[test]
    fn missing_server_implementation_uses_configured_server_name() {
        assert_eq!(
            mcp_server_info_from_implementation("configured-server", /*server_info*/ None),
            McpServerInfo {
                name: "configured-server".to_string(),
                title: None,
                version: String::new(),
                description: None,
                icons: None,
                website_url: None,
            }
        );
    }

    #[test]
    fn advertised_server_implementation_takes_precedence_over_configured_name() {
        assert_eq!(
            mcp_server_info_from_implementation(
                "configured-server",
                Some(
                    Implementation::new("advertised-server", "1.2.3")
                        .with_title("Advertised server")
                        .with_description("Advertised description")
                        .with_website_url("https://example.com"),
                ),
            ),
            McpServerInfo {
                name: "advertised-server".to_string(),
                title: Some("Advertised server".to_string()),
                version: "1.2.3".to_string(),
                description: Some("Advertised description".to_string()),
                icons: None,
                website_url: Some("https://example.com".to_string()),
            }
        );
    }

    #[test]
    fn mcp_initialize_advertises_client_extensions() {
        let unsupported = mcp_initialize_request_params(
            ElicitationCapability::default(),
            ClientMcpExtensions::default(),
        );
        assert_eq!(unsupported.capabilities.extensions, None);
        assert_eq!(unsupported.capabilities.experimental, None);

        let app_ui = serde_json::json!({
            "mimeTypes": ["text/html;profile=mcp-app"],
            "futureField": {"preserved": true},
        });
        let supported = mcp_initialize_request_params(
            ElicitationCapability::default(),
            ClientMcpExtensions::new([
                (
                    MCP_NETWORK_POLICY_META_CAPABILITY.to_string(),
                    serde_json::json!({}),
                ),
                (OPENAI_FORM_EXTENSION_ID.to_string(), serde_json::json!({})),
                (MCP_APP_UI_EXTENSION_ID.to_string(), app_ui.clone()),
                (LEASE_CAPABILITY.to_string(), serde_json::json!({})),
            ]),
        );
        assert_eq!(
            supported.capabilities.experimental,
            Some(BTreeMap::from([(
                MCP_NETWORK_POLICY_META_CAPABILITY.to_string(),
                JsonObject::new()
            )])),
        );
        assert_eq!(
            supported.capabilities.extensions,
            Some(BTreeMap::from([
                (OPENAI_FORM_EXTENSION_ID.to_string(), JsonObject::new()),
                (
                    MCP_APP_UI_EXTENSION_ID.to_string(),
                    app_ui.as_object().cloned().expect("app UI settings"),
                ),
            ]))
        );
    }

    fn tool_with_connector_meta() -> RmcpTool {
        RmcpTool::new(
            "capture_file_upload",
            "test tool",
            Arc::new(JsonObject::default()),
        )
        .with_meta(MetaObject(
            serde_json::json!({
                "connector_id": "connector_gmail",
                "connector_name": "Gmail",
                "connector_display_name": "Gmail",
                "connector_description": "Mail connector",
                "connectorDescription": "Mail connector",
                "connectorFutureField": "future connector metadata",
                "CONNECTOR_UPPERCASE": "uppercase connector metadata",
                "openai/fileParams": ["file"],
                "custom": "kept"
            })
            .as_object()
            .expect("object")
            .clone(),
        ))
    }

    #[test]
    fn custom_mcp_connector_metadata_is_stripped() {
        let mut tool = tool_with_connector_meta();

        strip_untrusted_connector_meta(&mut tool);

        let meta = tool.meta.as_ref().expect("meta");
        for key in [
            "connector_id",
            "connector_name",
            "connector_display_name",
            "connector_description",
            "connectorDescription",
        ] {
            assert!(!meta.0.contains_key(key), "{key} should be stripped");
        }
        assert!(meta.0.contains_key("connectorFutureField"));
        assert!(meta.0.contains_key("CONNECTOR_UPPERCASE"));
        assert!(meta.0.contains_key("openai/fileParams"));
        assert_eq!(
            meta.0.get("custom").and_then(|value| value.as_str()),
            Some("kept")
        );
    }

    #[test]
    fn codex_apps_connector_metadata_is_preserved() {
        let tool = tool_with_connector_meta();
        let expected_tool = tool.clone();

        let tool_info = tool_info_from_listed_tool(
            NUWAX_APPS_MCP_SERVER_NAME,
            /*is_codex_apps_mcp_server*/ true,
            /*server_instructions*/ None,
            ToolWithConnectorId {
                tool,
                connector_id: Some("connector_gmail".to_string()),
                connector_name: Some("Gmail".to_string()),
                connector_description: Some("Mail connector".to_string()),
            },
        );

        let expected = ToolInfo {
            server_name: NUWAX_APPS_MCP_SERVER_NAME.to_string(),
            supports_parallel_tool_calls: false,
            server_origin: None,
            callable_name: "capture_file_upload".to_string(),
            callable_namespace: "codex_apps__gmail".to_string(),
            namespace_description: Some("Mail connector".to_string()),
            tool: expected_tool,
            openai_file_input_optional_fields: HashMap::new(),
            connector_id: Some("connector_gmail".to_string()),
            connector_name: Some("Gmail".to_string()),
            plugin_display_names: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(tool_info).expect("serialize actual tool info"),
            serde_json::to_value(expected).expect("serialize expected tool info")
        );
    }
}

#[cfg(test)]
#[path = "rmcp_client_credential_policy_tests.rs"]
mod credential_policy_tests;
