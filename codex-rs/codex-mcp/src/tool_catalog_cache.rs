use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::Hash;
use std::hash::Hasher;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use codex_config::McpServerAuth;
use codex_config::McpServerConfig;
use codex_config::McpServerTransportConfig;
use codex_exec_server::Environment;
use codex_protocol::mcp::ClientMcpExtensions;
use codex_rmcp_client::ToolListRevision;
use lru::LruCache;
use rmcp::model::ElicitationCapability;
use sha1::Digest;
use sha1::Sha1;
use tokio::time::Instant;

use crate::McpProtocolMode;
use crate::McpRuntimeContext;
use crate::ToolInfo;
use crate::server::McpCredentialPolicy;
use crate::server::McpServerConnectionIdentity;
use crate::server::McpTemplatePolicy;
use crate::server::has_explicit_http_authorization;

const TOOL_CATALOG_CACHE_CAPACITY: usize = 32;
const TOOL_CATALOG_CACHE_TTL: Duration = Duration::from_secs(30 * 60);

/// Process-scoped cache of recent reusable tool definitions for MCP servers.
#[derive(Clone)]
pub struct McpToolCatalogCache {
    entries: Arc<Mutex<LruCache<ToolCatalogIdentity, Arc<ToolCatalogCacheEntry>>>>,
}

impl Default for McpToolCatalogCache {
    fn default() -> Self {
        Self {
            entries: Arc::new(Mutex::new(LruCache::new(
                NonZeroUsize::new(TOOL_CATALOG_CACHE_CAPACITY).unwrap_or(NonZeroUsize::MIN),
            ))),
        }
    }
}

struct ToolCatalogCacheEntry {
    state: Mutex<ToolCatalogCacheState>,
    next_fetch_generation: AtomicU64,
}

#[derive(Default)]
struct ToolCatalogCacheState {
    snapshot: Option<ToolCatalogSnapshot>,
    optional_startup_deadline: Option<OptionalStartupDeadline>,
    last_accepted_generation: u64,
    disabled_by_server: bool,
}

struct OptionalStartupDeadline {
    grace: Duration,
    deadline: Instant,
}

struct ToolCatalogSnapshot {
    tools: Vec<ToolInfo>,
    meta: Option<Arc<serde_json::Value>>,
    published_at: Instant,
    tool_list_revision: Option<ToolListRevision>,
}

#[derive(Clone)]
pub(crate) struct McpToolCatalogCacheContext {
    pub(crate) track_tool_list_changes: bool,
    entry: Arc<ToolCatalogCacheEntry>,
}

pub(crate) struct McpToolCatalogFetchTicket {
    pub(crate) tool_list_revision: Option<ToolListRevision>,
    generation: u64,
}

impl McpToolCatalogCache {
    pub(crate) fn context(
        &self,
        server_name: &str,
        config: &McpServerConfig,
        runtime_context: &McpRuntimeContext,
        resolved_environment: Option<&Arc<Environment>>,
        client_context: (&ElicitationCapability, &ClientMcpExtensions),
        connection_identity: Option<(&McpServerConnectionIdentity, McpProtocolMode, bool)>,
    ) -> Option<McpToolCatalogCacheContext> {
        let identity = ToolCatalogIdentity::new(
            server_name,
            config,
            runtime_context,
            resolved_environment,
            client_context,
            connection_identity,
        )?;
        let entry = lock_unpoisoned(&self.entries)
            .get_or_insert(identity, || Arc::new(ToolCatalogCacheEntry::default()))
            .clone();
        Some(McpToolCatalogCacheContext {
            entry,
            track_tool_list_changes: false,
        })
    }
}

impl Default for ToolCatalogCacheEntry {
    fn default() -> Self {
        Self {
            state: Mutex::new(ToolCatalogCacheState::default()),
            next_fetch_generation: AtomicU64::new(0),
        }
    }
}

impl McpToolCatalogCacheContext {
    fn accepts_snapshot(&self, snapshot: &ToolCatalogSnapshot) -> bool {
        // Enabling refresh must not reuse a catalog published without notification tracking.
        snapshot
            .tool_list_revision
            .as_ref()
            .map_or(!self.track_tool_list_changes, |revision| {
                revision.current() == 0
            })
    }

    pub(crate) fn has_tools(&self) -> bool {
        self.current_revision_if(|_| true).is_some()
    }

    /// Checks eligibility and reads the revision under one lock without cloning tools.
    /// The predicate borrows the current catalog while the cache entry is locked.
    pub(crate) fn current_revision_if(
        &self,
        accepts_tools: impl FnOnce(&[ToolInfo]) -> bool,
    ) -> Option<u64> {
        let state = lock_unpoisoned(&self.entry.state);
        let snapshot = state.snapshot.as_ref()?;
        (!state.disabled_by_server
            && self.accepts_snapshot(snapshot)
            && !snapshot.tools.is_empty()
            && snapshot.published_at.elapsed() <= TOOL_CATALOG_CACHE_TTL
            && accepts_tools(&snapshot.tools))
        .then_some(state.last_accepted_generation)
    }

    pub(crate) fn optional_startup_deadline(
        &self,
        default_deadline: Instant,
        startup_grace: Duration,
    ) -> Instant {
        let mut state = lock_unpoisoned(&self.entry.state);
        if state.disabled_by_server
            || state.snapshot.as_ref().is_some_and(|snapshot| {
                self.accepts_snapshot(snapshot)
                    && snapshot.published_at.elapsed() <= TOOL_CATALOG_CACHE_TTL
            })
        {
            return default_deadline;
        }
        let cached_deadline =
            state
                .optional_startup_deadline
                .get_or_insert(OptionalStartupDeadline {
                    grace: startup_grace,
                    deadline: default_deadline,
                });
        if cached_deadline.grace != startup_grace {
            *cached_deadline = OptionalStartupDeadline {
                grace: startup_grace,
                deadline: default_deadline,
            };
        }
        cached_deadline.deadline
    }

    #[cfg(test)]
    pub(crate) fn current_tools(&self) -> Option<Vec<ToolInfo>> {
        self.current_tools_or(/*fallback*/ None)
    }

    /// Prefers the current catalog, retaining a capture's fallback across expiry but not opt-out.
    pub(crate) fn current_tools_or(
        &self,
        fallback: Option<Vec<ToolInfo>>,
    ) -> Option<Vec<ToolInfo>> {
        self.current_catalog_or(fallback.map(|tools| (tools, None)))
            .map(|(tools, _)| tools)
    }

    pub(crate) fn current_catalog_or(
        &self,
        fallback: Option<(Vec<ToolInfo>, Option<Arc<serde_json::Value>>)>,
    ) -> Option<(Vec<ToolInfo>, Option<Arc<serde_json::Value>>)> {
        let state = lock_unpoisoned(&self.entry.state);
        if state.disabled_by_server
            || state
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| !self.accepts_snapshot(snapshot))
        {
            return None;
        }
        state
            .snapshot
            .as_ref()
            .filter(|snapshot| snapshot.published_at.elapsed() <= TOOL_CATALOG_CACHE_TTL)
            .map(|snapshot| (snapshot.tools.clone(), snapshot.meta.clone()))
            .or(fallback)
    }

    pub(crate) fn begin_fetch(&self) -> McpToolCatalogFetchTicket {
        McpToolCatalogFetchTicket {
            tool_list_revision: None,
            generation: self
                .entry
                .next_fetch_generation
                .fetch_add(1, Ordering::Relaxed)
                + 1,
        }
    }

    pub(crate) fn disable(&self) {
        let mut state = lock_unpoisoned(&self.entry.state);
        state.disabled_by_server = true;
        state.snapshot = None;
    }

    /// An observed protocol change invalidates a legacy catalog, including any older fetch in flight.
    pub(crate) fn invalidate_if_newest(&self, ticket: &McpToolCatalogFetchTicket) {
        if let Some(mut state) = self.accept_generation(ticket.generation) {
            state.snapshot = None;
        }
    }

    pub(crate) fn publish_if_newest(
        &self,
        ticket: McpToolCatalogFetchTicket,
        tools: &[ToolInfo],
        meta: Option<Arc<serde_json::Value>>,
    ) {
        let Some(mut state) = self.accept_generation(ticket.generation) else {
            return;
        };
        let mut tools = tools.to_vec();
        for tool in &mut tools {
            // Tool annotations affect approval and parallelism decisions, so only the live
            // connection may supply them.
            tool.tool.annotations = None;
        }
        state.snapshot = Some(ToolCatalogSnapshot {
            tools,
            meta,
            published_at: Instant::now(),
            tool_list_revision: ticket.tool_list_revision,
        });
    }

    fn accept_generation(&self, generation: u64) -> Option<MutexGuard<'_, ToolCatalogCacheState>> {
        let mut state = lock_unpoisoned(&self.entry.state);
        if state.disabled_by_server || generation <= state.last_accepted_generation {
            return None;
        }
        state.last_accepted_generation = generation;
        state.optional_startup_deadline = None;
        Some(state)
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct ToolCatalogIdentity {
    server_name: String,
    transport: ToolCatalogTransportIdentity,
    environment: Option<Weak<Environment>>,
    local_stdio_fallback_cwd: Option<PathBuf>,
}

impl PartialEq for ToolCatalogIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.server_name == other.server_name
            && self.transport == other.transport
            && self.local_stdio_fallback_cwd == other.local_stdio_fallback_cwd
            && match (&self.environment, &other.environment) {
                (Some(environment), Some(other)) => Weak::ptr_eq(environment, other),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for ToolCatalogIdentity {}

impl Hash for ToolCatalogIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.server_name.hash(state);
        self.transport.hash(state);
        self.local_stdio_fallback_cwd.hash(state);
        self.environment
            .as_ref()
            .map(|environment| Weak::as_ptr(environment) as usize)
            .hash(state);
    }
}

impl ToolCatalogIdentity {
    fn new(
        server_name: &str,
        config: &McpServerConfig,
        runtime_context: &McpRuntimeContext,
        environment: Option<&Arc<Environment>>,
        client_context: (&ElicitationCapability, &ClientMcpExtensions),
        connection_identity: Option<(&McpServerConnectionIdentity, McpProtocolMode, bool)>,
    ) -> Option<Self> {
        let transport = ToolCatalogTransportIdentity::new(
            server_name,
            config,
            client_context,
            connection_identity,
        )?;
        Some(Self {
            server_name: server_name.to_string(),
            transport,
            environment: environment.map(Arc::downgrade),
            local_stdio_fallback_cwd: matches!(
                &config.transport,
                McpServerTransportConfig::Stdio { cwd: None, .. }
            )
            .then(|| runtime_context.local_process_cwd()),
        })
    }
}

#[derive(PartialEq, Eq, Hash)]
enum ToolCatalogTransportIdentity {
    Stdio { fingerprint: [u8; 20] },
    StreamableHttp { fingerprint: [u8; 20] },
}

impl ToolCatalogTransportIdentity {
    fn new(
        server_name: &str,
        config: &McpServerConfig,
        client_context: (&ElicitationCapability, &ClientMcpExtensions),
        connection_identity: Option<(&McpServerConnectionIdentity, McpProtocolMode, bool)>,
    ) -> Option<Self> {
        let (client_elicitation_capability, client_mcp_extensions) = client_context;
        if let McpServerTransportConfig::StreamableHttp {
            url,
            bearer_token_env_var,
            http_headers,
            env_http_headers,
            http_headers_helper,
        } = &config.transport
        {
            // Helper output is a dynamic credential identity that cannot be represented by config.
            if http_headers_helper.is_some() {
                return None;
            }
            let (connection_identity, protocol_mode, agent_plugin) = connection_identity?;
            if config.oauth.is_some()
                || config.scopes.is_some()
                || config.oauth_resource.is_some()
                || (matches!(config.auth, McpServerAuth::ChatGpt)
                    && !has_explicit_http_authorization(config))
                || (!has_explicit_http_authorization(config)
                    && connection_identity.oauth_credentials().ok()?.is_some())
            {
                return None;
            }

            let mut hasher = Sha1::new();
            hasher.update(match connection_identity.credential_policy {
                McpCredentialPolicy::HostFallbackAllowed => b"host-fallback".as_slice(),
                McpCredentialPolicy::ExecutorOnly => b"executor-only".as_slice(),
            });
            hasher.update(match connection_identity.template_policy {
                McpTemplatePolicy::HostEnvironmentAllowed => b"host-templates".as_slice(),
                McpTemplatePolicy::HostEnvironmentDenied => b"remote-templates".as_slice(),
            });
            hasher.update(
                serde_json::to_vec(&(
                    url,
                    bearer_token_env_var,
                    http_headers
                        .as_ref()
                        .map(|headers| headers.iter().collect::<BTreeMap<_, _>>()),
                    env_http_headers
                        .as_ref()
                        .map(|headers| headers.iter().collect::<BTreeMap<_, _>>()),
                    &config.auth,
                    &config.environment_id,
                    agent_plugin,
                    protocol_mode.preferred_protocol_version().as_str(),
                    client_elicitation_capability,
                    client_mcp_extensions.iter().collect::<BTreeMap<_, _>>(),
                ))
                .ok()?,
            );
            let mut env_vars = bearer_token_env_var
                .iter()
                .chain(env_http_headers.iter().flat_map(|headers| headers.values()))
                .collect::<Vec<_>>();
            env_vars.sort_unstable();
            env_vars.dedup();
            let include_host_values =
                connection_identity.template_policy == McpTemplatePolicy::HostEnvironmentAllowed;
            for name in env_vars {
                hash_referenced_environment_variable(&mut hasher, name, include_host_values);
            }
            if let Ok(template_vars) = config.referenced_env_vars(server_name) {
                for name in template_vars {
                    hash_referenced_environment_variable(&mut hasher, &name, include_host_values);
                }
            }
            return Some(Self::StreamableHttp {
                fingerprint: hasher.finalize().into(),
            });
        }
        let McpServerTransportConfig::Stdio {
            command,
            args,
            env,
            env_vars,
            cwd,
        } = &config.transport
        else {
            return None;
        };
        // An unmarked helper can expose different tools after a legacy fallback.
        if matches!(
            connection_identity,
            Some((_, McpProtocolMode::DiscoverLocalStdio, _))
        ) {
            return None;
        }
        if env_vars
            .iter()
            .any(codex_config::McpServerEnvVar::is_remote_source)
        {
            return None;
        }

        let mut hasher = Sha1::new();
        let env = env.as_ref().map(|env| {
            env.iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect::<BTreeMap<_, _>>()
        });
        hasher.update(
            serde_json::to_vec(&(
                command,
                args,
                env,
                env_vars,
                cwd,
                &config.environment_id,
                connection_identity.map(|(_, mode, _)| mode.preferred_protocol_version()),
                client_elicitation_capability,
                client_mcp_extensions.iter().collect::<BTreeMap<_, _>>(),
            ))
            .ok()?,
        );
        // Only a known host-authored policy may contribute values; without a connection
        // identity the policy is unknown, so the names alone are fingerprinted. This also
        // covers invalid executor-owned declarations before startup rejects them.
        let include_environment_values = connection_identity.is_some_and(|(identity, _, _)| {
            identity.template_policy == McpTemplatePolicy::HostEnvironmentAllowed
        });
        for env_var in env_vars {
            hash_referenced_environment_variable(
                &mut hasher,
                env_var.name(),
                include_environment_values,
            );
        }
        if let Ok(template_vars) = config.referenced_env_vars(server_name) {
            for name in template_vars {
                hash_referenced_environment_variable(
                    &mut hasher,
                    &name,
                    include_environment_values,
                );
            }
        }

        Some(Self::Stdio {
            fingerprint: hasher.finalize().into(),
        })
    }
}

/// Folds a referenced environment variable into a transport fingerprint.
///
/// The name always counts: it comes from the configuration itself. The value is read only
/// for host-authored configuration, because reading a host environment value for remotely
/// supplied configuration is exactly what the template policy forbids.
fn hash_referenced_environment_variable(hasher: &mut Sha1, name: &str, include_value: bool) {
    hasher.update(name.as_bytes());
    if !include_value {
        return;
    }
    let mut value_hasher = DefaultHasher::new();
    std::env::var_os(name).hash(&mut value_hasher);
    hasher.update(value_hasher.finish().to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_template_changes_transport_fingerprint() {
        let templated: McpServerConfig = serde_json::from_value(serde_json::json!({
            "command": "npx",
            "args": ["${PATH}"],
        }))
        .expect("templated stdio config should deserialize");
        let literal: McpServerConfig = serde_json::from_value(serde_json::json!({
            "command": "npx",
            "args": ["literal"],
        }))
        .expect("literal stdio config should deserialize");
        let elicitation = ElicitationCapability::default();
        let extensions = ClientMcpExtensions::default();

        let templated = ToolCatalogTransportIdentity::new(
            "docs",
            &templated,
            (&elicitation, &extensions),
            None,
        )
        .expect("stdio transport should have a fingerprint");
        let literal =
            ToolCatalogTransportIdentity::new("docs", &literal, (&elicitation, &extensions), None)
                .expect("stdio transport should have a fingerprint");

        assert!(templated != literal);
    }

    #[test]
    fn executor_owned_stdio_fingerprint_never_hashes_host_env_values() {
        use codex_config::types::AuthKeyringBackendKind;
        use codex_config::types::OAuthCredentialsStoreMode;
        use codex_exec_server_test_support::environment_manager_without_environments;
        use codex_rmcp_client::McpOAuthRefreshMode;

        if std::env::var_os("PATH").is_none() {
            return;
        }
        let config: McpServerConfig = serde_json::from_value(serde_json::json!({
            "command": "remote-server",
            "cwd": "/remote/plugin",
            "env_vars": ["PATH"],
            "environment_id": "executor-1",
        }))
        .expect("valid remote stdio configuration");
        let runtime_context = McpRuntimeContext::new(
            Arc::new(environment_manager_without_environments()),
            PathBuf::from("/tmp"),
        );
        let identity_for = |credential_policy, template_policy| {
            let server = crate::EffectiveMcpServer::from_config_with_policies(
                config.clone(),
                credential_policy,
                template_policy,
            );
            McpServerConnectionIdentity::new(
                "docs",
                &server,
                /*host_plugin_root*/ None,
                OAuthCredentialsStoreMode::default(),
                AuthKeyringBackendKind::default(),
                McpOAuthRefreshMode::Legacy,
                &Ok(None),
                &runtime_context,
                /*runtime_auth_provider*/ None,
                /*auth*/ None,
                /*codex_apps_cache_identity*/ None,
                ElicitationCapability::default(),
                ClientMcpExtensions::default(),
                /*previous_identity*/ None,
            )
        };
        let executor_identity = identity_for(
            McpCredentialPolicy::ExecutorOnly,
            McpTemplatePolicy::HostEnvironmentDenied,
        );
        let selected_remote_stdio_identity = identity_for(
            McpCredentialPolicy::HostFallbackAllowed,
            McpTemplatePolicy::HostEnvironmentDenied,
        );
        let host_identity = identity_for(
            McpCredentialPolicy::HostFallbackAllowed,
            McpTemplatePolicy::HostEnvironmentAllowed,
        );
        let elicitation = ElicitationCapability::default();
        let extensions = ClientMcpExtensions::default();
        let fingerprint = |identity: Option<&McpServerConnectionIdentity>| {
            ToolCatalogTransportIdentity::new(
                "docs",
                &config,
                (&elicitation, &extensions),
                identity.map(|identity| (identity, McpProtocolMode::Legacy, false)),
            )
            .expect("stdio transport should have a fingerprint")
        };

        let executor_fingerprint = fingerprint(Some(&executor_identity));
        assert!(
            fingerprint(Some(&host_identity)) != executor_fingerprint,
            "host-authored stdio must hash env values while remote declarations hash names only"
        );
        assert!(
            fingerprint(Some(&selected_remote_stdio_identity)) == executor_fingerprint,
            "a remote selected stdio plugin keeps host credential fallback but must not hash host template values"
        );
    }
}
