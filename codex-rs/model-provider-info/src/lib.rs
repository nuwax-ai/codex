//! Registry of model providers supported by Codex.
//!
//! Providers can be defined in two places:
//!   1. Built-in defaults compiled into the binary so Codex works out-of-the-box.
//!   2. User-defined entries inside `~/.codex/config.toml` under the `model_providers`
//!      key. These override or extend the defaults at runtime.
//!
//! API provider construction applies the process-wide managed residency policy also
//! used by default HTTP headers.

use codex_client::OPENAI_ORGANIZATION_HEADER;
use codex_client::OPENAI_PROJECT_HEADER;
use codex_client::Provider as ApiProvider;
use codex_client::RetryConfig as ApiRetryConfig;
use codex_protocol::auth::AuthMode;
use codex_protocol::config_types::ModelProviderAuthInfo;
use codex_protocol::error::CodexErr;
use codex_protocol::error::EnvVarError;
use codex_protocol::error::Result as CodexResult;
use codex_utils_redacted_string::RedactedString;
use http::HeaderMap;
use http::header::HeaderName;
use http::header::HeaderValue;
use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU64;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::PoisonError;
use std::sync::RwLock;
use std::time::Duration;

mod capabilities;
mod catalog_overrides;
mod gateway_oauth;
mod oauth_session;
mod thinking_config;
pub use capabilities::ModelProviderCapabilities;
pub use capabilities::RemoteCompactionSupport;
pub use catalog_overrides::ignores_catalog_defaults;
pub use catalog_overrides::set_ignores_catalog_defaults;
pub use gateway_oauth::GatewayOAuthConfig;
pub use gateway_oauth::GatewayOAuthDelivery;
pub use oauth_session::OAuthCredentialsStore;
pub use oauth_session::OAuthSessionConfig;

pub const RESIDENCY_HEADER_NAME: &str = "x-openai-internal-codex-residency";

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResidencyRequirement {
    Us,
}

static REQUIREMENTS_RESIDENCY: RwLock<Option<ResidencyRequirement>> = RwLock::new(None);

/// Sets the process-wide residency requirement loaded from managed configuration.
pub fn set_managed_residency_requirement(enforce_residency: Option<ResidencyRequirement>) {
    // Recover the stored policy if the lock is poisoned rather than silently disabling it.
    *REQUIREMENTS_RESIDENCY
        .write()
        .unwrap_or_else(PoisonError::into_inner) = enforce_residency;
}

/// Returns the current process-wide managed residency requirement.
pub fn read_managed_residency_requirement() -> Option<ResidencyRequirement> {
    *REQUIREMENTS_RESIDENCY
        .read()
        .unwrap_or_else(PoisonError::into_inner)
}

const DEFAULT_STREAM_IDLE_TIMEOUT_MS: u64 = 300_000;
const DEFAULT_STREAM_MAX_RETRIES: u64 = 5;
const DEFAULT_REQUEST_MAX_RETRIES: u64 = 4;
const DEFAULT_AWS_CREDENTIAL_EXPORT_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_AWS_AUTH_REFRESH_TIMEOUT_MS: u64 = 300_000;
pub const DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS: u64 = 15_000;
/// Hard cap for user-configured `stream_max_retries`.
const MAX_STREAM_MAX_RETRIES: u64 = 100;
/// Hard cap for user-configured `request_max_retries`.
const MAX_REQUEST_MAX_RETRIES: u64 = 100;

pub const OPENAI_PROVIDER_NAME: &str = "OpenAI";
const OPENAI_ACTOR_AUTHORIZATION_HEADER: &str = "x-openai-actor-authorization";
pub const OPENAI_PROVIDER_ID: &str = "openai";
pub const CHATGPT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
pub const AMAZON_BEDROCK_PROVIDER_NAME: &str = "Amazon Bedrock";
pub const AMAZON_BEDROCK_PROVIDER_ID: &str = "amazon-bedrock";
pub const AMAZON_BEDROCK_RUNTIME_PROVIDER_NAME: &str = "Amazon Bedrock Runtime";
pub const AMAZON_BEDROCK_RUNTIME_PROVIDER_ID: &str = "amazon-bedrock-runtime";
pub const GCP_PROVIDER_NAME: &str = "Google Cloud Vertex AI";
pub const GCP_PROVIDER_ID: &str = "gcp";
pub const AMAZON_BEDROCK_GPT_5_5_MODEL_ID: &str = "openai.gpt-5.5";
pub const AMAZON_BEDROCK_GPT_5_6_SOL_MODEL_ID: &str = "openai.gpt-5.6-sol";
pub const AMAZON_BEDROCK_GPT_6_1_SOL_MODEL_ID: &str = "openai.gpt-6.1-sol";
pub const AMAZON_BEDROCK_GPT_6_1_TERRA_MODEL_ID: &str = "openai.gpt-6.1-terra";
pub const AMAZON_BEDROCK_GPT_6_SOL_MODEL_ID: &str = "openai.gpt-6-sol";
pub const AMAZON_BEDROCK_GPT_6_LUNA_MODEL_ID: &str = "openai.gpt-6-luna";
pub const AMAZON_BEDROCK_GPT_6_ASTRA_MODEL_ID: &str = "openai.gpt-6-astra";
pub const AMAZON_BEDROCK_GPT_5_6_TERRA_MODEL_ID: &str = "openai.gpt-5.6-terra";
pub const AMAZON_BEDROCK_GPT_5_6_LUNA_MODEL_ID: &str = "openai.gpt-5.6-luna";
pub const AMAZON_BEDROCK_RUNTIME_GLOBAL_GPT_5_6_TERRA_MODEL_ID: &str =
    "global.openai.gpt-5.6-terra";
pub const AMAZON_BEDROCK_RUNTIME_GLOBAL_GPT_5_6_LUNA_MODEL_ID: &str = "global.openai.gpt-5.6-luna";
pub const AMAZON_BEDROCK_DEFAULT_BASE_URL: &str =
    "https://bedrock-mantle.us-east-1.api.aws/openai/v1";
const AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_HEADER: &str = "x-amzn-mantle-client-agent";
const AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_VALUE: &str = "codex";
pub const LEGACY_OLLAMA_CHAT_PROVIDER_ID: &str = "ollama-chat";
pub const OLLAMA_CHAT_PROVIDER_REMOVED_ERROR: &str = "`ollama-chat` is no longer supported.\nHow to fix: replace `ollama-chat` with `ollama` in `model_provider`, `oss_provider`, or `--local-provider`.\nMore info: https://github.com/openai/codex/discussions/7782";

/// Wire protocol that the provider speaks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WireApi {
    /// The Responses API exposed by OpenAI at `/v1/responses`.
    #[default]
    Responses,
    /// The Chat Completions API exposed at `/v1/chat/completions`.
    Chat,
    /// The Anthropic Messages API (`/v1/messages`), served through a model
    /// bridge (fork extension). Select this wire explicitly; the endpoint
    /// URL does not override `wire_api`.
    Anthropic,
}

impl fmt::Display for WireApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Responses => "responses",
            Self::Chat => "chat",
            Self::Anthropic => "anthropic",
        };
        f.write_str(value)
    }
}

impl<'de> Deserialize<'de> for WireApi {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            // Fork (nuwax-codex): upstream removed `chat` (discussion #7782),
            // but the fork's model bridges serve Chat Completions and
            // Anthropic for third-party vendors — all three wires stay valid.
            "responses" => Ok(Self::Responses),
            "chat" => Ok(Self::Chat),
            "anthropic" => Ok(Self::Anthropic),
            _ => Err(serde::de::Error::unknown_variant(
                &value,
                &["responses", "chat", "anthropic"],
            )),
        }
    }
}

/// Model bridge implementation backing this provider (fork extension).
/// `Rig` is the default for third-party providers and supports the explicitly
/// selected Responses, Chat Completions, or Anthropic wire. `Native` selects
/// the upstream Responses transport. The legacy `Genai` bridge only supports
/// Chat Completions and Anthropic.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChatBridge {
    /// The `codex-rust-genai-bridge` crate.
    Genai,
    /// The `codex-rust-rig-bridge` crate (fork default).
    #[default]
    Rig,
    /// The upstream-native transport. Only meaningful with
    /// `wire_api = "responses"`; overrides the fork default that routes
    /// third-party Responses providers through the rig bridge.
    Native,
}

impl fmt::Display for ChatBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Genai => "genai",
            Self::Rig => "rig",
            Self::Native => "native",
        };
        f.write_str(value)
    }
}

impl<'de> Deserialize<'de> for ChatBridge {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "genai" => Ok(Self::Genai),
            "rig" => Ok(Self::Rig),
            "native" => Ok(Self::Native),
            _ => Err(serde::de::Error::unknown_variant(
                &value,
                &["genai", "rig", "native"],
            )),
        }
    }
}

/// Serializable representation of a provider definition.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ModelProviderInfo {
    /// Friendly display name.
    #[serde(default)]
    pub name: String,
    /// Base URL for the provider's OpenAI-compatible API.
    pub base_url: Option<String>,
    /// Optional full URL for a Codex-native model catalog. When unset, OpenAI discovery
    /// uses the Codex backend unless `base_url` overrides the inference endpoint.
    /// The endpoint must serve the Codex catalog format, not the public `/v1/models` API.
    ///
    /// For built-in OpenAI, set this under `[model_providers.openai]`; other non-default
    /// provider overrides are rejected. The URL must use HTTPS and an allowed ChatGPT
    /// host. Other hosts require a custom provider. Inference still uses `openai_base_url`.
    ///
    /// Catalog requests use the provider's credentials, including an API key or ChatGPT
    /// access token. Only configure an endpoint you trust with those credentials.
    /// Setting this URL does not grant catalog access or guarantee that the endpoint
    /// accepts a regional API key. Existing discovery gates and entitlement checks apply.
    pub model_catalog_url: Option<RedactedString>,
    /// Environment variable that stores the user's API key for this provider.
    pub env_key: Option<String>,
    /// Fork (nuwax-codex): an API key stored directly in the user-level
    /// config (the "direct API key" credential mode, my-docs/
    /// direct-provider-api-key-2026-11-05). Mutually exclusive with
    /// `env_key`, `experimental_bearer_token`, `auth`, and `aws` — loading a
    /// conflicting combination fails naming the fields, never echoing the
    /// value. Deserialization accepts the field from disk; serialization
    /// skips it so public config projections (config/read, summaries, thread
    /// config, proto round-trips) never carry the key — real values reach
    /// disk only through explicit restricted writes.
    #[serde(default, skip_serializing)]
    pub api_key: Option<RedactedString>,

    /// Optional instructions to help the user get a valid value for the
    /// variable and set it.
    pub env_key_instructions: Option<String>,
    /// Value to use with `Authorization: Bearer <token>` header. Use of this
    /// config is discouraged in favor of `env_key` for security reasons, but
    /// this may be necessary when using this programmatically.
    pub experimental_bearer_token: Option<RedactedString>,
    /// Command-backed bearer-token configuration for this provider.
    pub auth: Option<ModelProviderAuthInfo>,
    /// Secondary OAuth credentials required by the provider's gateway.
    pub gateway_oauth: Option<GatewayOAuthConfig>,
    /// AWS SigV4 auth configuration for this provider.
    pub aws: Option<ModelProviderAwsAuthInfo>,
    /// Google Cloud project ID for the built-in GCP provider. Takes precedence
    /// over `GOOGLE_CLOUD_PROJECT` when deriving the Vertex AI endpoint.
    pub project_id: Option<String>,
    /// Google Cloud location for the built-in GCP provider. Takes precedence
    /// over `GOOGLE_CLOUD_LOCATION`; defaults to `global` when neither is set.
    pub location: Option<String>,
    /// Absolute path to a Google ADC credential file. For GCP, overrides
    /// GOOGLE_APPLICATION_CREDENTIALS in the auth command's environment only.
    pub credential_file: Option<PathBuf>,
    /// Which wire protocol this provider expects.
    #[serde(default)]
    pub wire_api: WireApi,
    /// Which model bridge serves this provider (fork extension). Unset uses
    /// Rig for third-party providers and the native transport for first-party
    /// providers. `native` requires the Responses wire; the legacy `genai`
    /// bridge only supports Chat Completions and Anthropic.
    #[serde(default)]
    pub experimental_bridge: Option<ChatBridge>,
    /// Fork (nuwax-codex): the `model_providers.<id>` config key this entry
    /// was loaded under (`#[serde(skip)]` — filled at load time). Used by
    /// `is_first_party()` instead of matching on the display `name`, which
    /// users can set to anything (a third-party provider named "OpenAI" must
    /// not be routed to the native Responses transport).
    #[serde(skip)]
    #[schemars(skip)]
    pub provider_id: Option<String>,
    /// Optional API capability overrides for a custom Responses-compatible provider.
    /// Unspecified capabilities retain their existing provider defaults.
    pub capabilities: Option<ModelProviderCapabilities>,
    /// Optional query parameters to append to the base URL.
    pub query_params: Option<HashMap<String, RedactedString>>,
    /// Additional HTTP headers to include in requests to this provider where
    /// the (key, value) pairs are the header name and value.
    pub http_headers: Option<HashMap<String, RedactedString>>,
    /// Optional HTTP headers to include in requests to this provider where the
    /// (key, value) pairs are the header name and _environment variable_ whose
    /// value should be used. If the environment variable is not set, or the
    /// value is empty, the header will not be included in the request.
    pub env_http_headers: Option<HashMap<String, String>>,
    /// Maximum number of times to retry a failed HTTP request to this provider.
    pub request_max_retries: Option<u64>,
    /// Fork (nuwax-codex): optional output budget for this provider. The
    /// chat bridge maps it to the wire `max_tokens` (required by Anthropic,
    /// optional for Chat) instead of its built-in default; the Responses
    /// passthrough sends requests verbatim and ignores it.
    pub max_output_tokens: Option<u64>,
    /// Fork (nuwax-codex): whether the Anthropic bridge replays persisted
    /// web-search wire blocks (server_tool_use + result pairs, including
    /// encrypted content) into follow-up requests. Default true; set false
    /// to fall back to dropping search history (the pre-D2 behavior).
    pub hosted_results_replay: Option<bool>,
    /// Fork (nuwax-codex): opt-in for Anthropic prompt caching. When true the
    /// rig bridge places `cache_control` breakpoints (system tail, final
    /// non-deferred tool, conversation tail) with Anthropic's 5-minute TTL;
    /// `cache_read_input_tokens`/`cache_creation_input_tokens` usage already
    /// flow back. Default off: only enable for gateways that accept
    /// Anthropic cache markers.
    pub anthropic_prompt_caching: Option<bool>,
    /// Fork (nuwax-codex): opt-in for the Responses-line gateway compatibility
    /// shims — tool-result image arrays move into a follow-up user message and
    /// a trailing `function_call_output` gains a minimal user turn. Needed for
    /// gateways whose Responses converter rejects content-part arrays (Zhipu
    /// `/v1/responses`: `messages 参数非法`). Default ON (2026-11-14): the
    /// moved shape is valid everywhere including OpenAI-official; spec-faithful
    /// gateways can opt out with `false` to keep the passthrough verbatim.
    pub responses_trailing_tool_result_user_turn: Option<bool>,
    /// Fork (nuwax-codex): the reasoning-effort tiers this provider's models
    /// actually take, in rig's own vocabulary (e.g. GLM-5.3-Flash is
    /// `["low", "high", "max"]`). The Anthropic bridge answers rig's typed
    /// `Reasoning` from this list, so a request naming a tier the model does
    /// not have fails before anything is sent — instead of the gateway
    /// accepting the value and silently applying a different tier. Unset
    /// leaves the wire permissive (rig's default for a model its catalog does
    /// not list), which is how `medium` once reached GLM-5.3-Flash unnoticed.
    ///
    /// The words are read through rig's `Effort` deserializer, so the accepted
    /// vocabulary is rig's and is never a copy kept in step by hand; a word rig
    /// does not spell fails naming the variable and rig's own list. `none` and
    /// `off` are not tiers — they say whether thinking can be turned off,
    /// which these always-thinking gateways refuse. Unset leaves the wire
    /// permissive; a list that is set but names no tier is refused rather than
    /// read as "takes none", which would refuse every effort.
    ///
    /// Gates both rig wires. Anthropic hands the list to rig's typed channel;
    /// Chat checks it in the bridge, because rig's Chat dialect would rename
    /// the output cap in exchange (FORK.md §10).
    pub reasoning_effort_levels: Option<Vec<String>>,
    /// Fork (nuwax-codex, 2026-12-04): how an explicit "turn thinking off"
    /// request is spelled on the Chat wire, by model id — for a gateway whose
    /// two validation layers disagree on `reasoning_effort`. A vLLM/Qwen
    /// deployment is the motivating case: its request schema accepts `none`
    /// and rejects `off`, while its model template accepts `off` and rejects
    /// `none`, so no effort word expresses "off"; the template switch
    /// `chat_template_kwargs: {"enable_thinking": false}` does.
    ///
    /// The map is keyed by the exact model id sent on the wire, so a provider
    /// serving several models cannot apply one model's mechanism to another.
    /// Unset, the engine infers nothing from the endpoint or the model name:
    /// an explicit off request goes out with no reasoning field and the user
    /// is told the deployment default decided (fork 2026-12-05). Which word a
    /// self-hosted deployment takes is a property of its template and startup
    /// flags, so it is the operator's statement, never the engine's guess.
    /// Values: `chat_template_kwargs` (the template switch) or `none`
    /// (`reasoning_effort: "none"`, the OpenAI spelling, for a gateway
    /// verified to take it). An unknown value is refused when the provider is
    /// built, naming this field. Only the chat wire through the `rig` bridge
    /// reads the map, so a non-empty map on any other wire or bridge is
    /// refused at config load rather than silently keeping the old behavior.
    pub thinking_off: Option<HashMap<String, String>>,
    /// Fork (nuwax-codex, 2026-12-04): whether a request may turn this
    /// provider's models' reasoning off — stated apart from the tiers, because
    /// the two are independent facts. A model can take tiers and still be
    /// turned off (DeepSeek-V4, Kimi K2.6 and MiMo record a toggle beside
    /// their effort levels); the pre-existing rule inferred "always thinks"
    /// from "declares tiers", which could not express that.
    ///
    /// Provider-wide: it overrides the per-model catalog inference for every
    /// model this provider serves, so `true` to let one toggle model through
    /// also lets an always-thinking model's off request through. Declare it
    /// on a provider that serves one model family, or leave it unset and let
    /// the catalog decide per model.
    ///
    /// Three states. `Some(true)`: an explicit off request is legal. `Some(false)`:
    /// refused before anything is sent, and a `thinking_off` map is a
    /// configuration error (it would never be used). Unset: a `thinking_off`
    /// map implies `true`; otherwise the vendor catalog's `reasoning_options`
    /// is consulted for a `toggle` when the model has a row; otherwise the
    /// pre-existing rule stands — declared tiers mean always thinking.
    pub reasoning_can_disable: Option<bool>,
    /// Fork (nuwax-codex, 2026-12-06): how a positive effort is spelled on
    /// the Anthropic wire — `adaptive` (`thinking: {"type": "adaptive"}` beside
    /// `output_config.effort`) or `output_config` (the effort alone, the
    /// pre-existing shape). Probed: GLM-5.3 honours the effort alone; MiMo and
    /// MiniMax honour it only beside adaptive thinking; all accept both with a
    /// 200, so a wrong guess is silent. Operator-declared per deployment, never
    /// inferred. Anthropic wire + rig bridge only; anywhere else is refused at
    /// config load. Chat and Responses ignore the field's meaning because they
    /// never read it, so it is refused there rather than accepted uselessly.
    pub thinking_effort_style: Option<String>,
    /// Fork (nuwax-codex, 2026-12-11): the deployment's chat template prefills
    /// the opening `<think>` tag, so the model's ordinary content carries the
    /// thinking followed by a closing `</think>` (vLLM/SGLang Qwen templates
    /// served without a reasoning parser). With `true`, the Chat bridge splits
    /// that span into a Reasoning item so hosts show it as thinking instead of
    /// as the answer. Opt-in: a deployment that does not prefill would
    /// otherwise have its first sentence shown as thinking until a
    /// `</think>` that never comes. An explicit `<think>` in the stream is
    /// split regardless. Chat wire + rig bridge only.
    ///
    /// Fork (2026-12-14): `true` splits from the first stream only when the
    /// request carries a positive tier — the condition under which the
    /// measured deployment prefilled (every tier did; no tier did not). With
    /// no tier, or with an off request nothing could encode for, the request
    /// joins the automatic mode and its learning key. An off request that was
    /// encoded is answered directly: observed, never split on assumption.
    pub thinking_inline: Option<bool>,
    /// Fork (nuwax-codex): the model slugs this provider serves, declared by
    /// the user. When set, `/model` lists exactly these slugs — replacing the
    /// bundled OpenAI seed that env-key providers without a catalog URL would
    /// otherwise show (and any fetched catalog: an explicit declaration wins).
    /// Metadata for each slug still comes from the vendor catalog and
    /// `models.d`-style overrides at selection time; an unknown slug degrades
    /// to placeholder metadata with a warning. Unset keeps the existing
    /// discovery/seed behavior unchanged.
    pub models: Option<Vec<String>>,
    /// Number of times to retry reconnecting a dropped streaming response before failing.
    pub stream_max_retries: Option<u64>,
    /// Idle timeout (in milliseconds) to wait for activity on a streaming response before treating
    /// the connection as lost.
    pub stream_idle_timeout_ms: Option<u64>,
    /// Maximum time (in milliseconds) to wait for a websocket connection attempt before treating
    /// it as failed.
    pub websocket_connect_timeout_ms: Option<u64>,
    /// Does this provider require an OpenAI API key or ChatGPT login token? If true,
    /// the user is presented with a login screen on first run, and credentials are
    /// stored using the backend selected by `cli_auth_credentials_store`.
    /// If false (the default), the login screen is skipped, and the API key
    /// (if needed) comes from the environment variable specified by `env_key`.
    #[serde(default)]
    pub requires_openai_auth: bool,
    /// Whether this provider supports the Responses API WebSocket transport.
    #[serde(default)]
    pub supports_websockets: bool,
    /// Whether this provider supports the standalone web-search endpoint.
    #[serde(default)]
    pub supports_standalone_web_search: bool,
    /// Runtime-only opt-in for internal metadata, independent of the destination check.
    /// This cannot be loaded from or written to serialized provider configuration.
    #[serde(skip)]
    #[schemars(skip)]
    pub include_internal_metadata: bool,
}

/// AWS SigV4 auth configuration for a model provider.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct ModelProviderAwsAuthInfo {
    /// AWS profile name to use. When unset, the AWS SDK default chain decides.
    pub profile: Option<String>,
    /// AWS region to use for provider-specific endpoints.
    pub region: Option<String>,
    /// Optional command whose exported credentials replace the AWS SDK credential chain.
    pub credential_export: Option<AwsCredentialExportConfig>,
    /// Optional command used to reauthenticate after a refreshable AWS auth failure.
    pub auth_refresh: Option<AwsAuthRefreshConfig>,
}

/// Command used to export AWS signing credentials for a model provider.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct AwsCredentialExportConfig {
    /// Executable to invoke directly, without a shell.
    pub command: String,
    /// Arguments passed to the credential export command.
    #[serde(default)]
    pub args: Vec<RedactedString>,
    /// Maximum time to wait for the credential export command to complete.
    #[serde(default = "default_aws_credential_export_timeout_ms")]
    pub timeout_ms: NonZeroU64,
}

impl AwsCredentialExportConfig {
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.get())
    }
}

fn default_aws_credential_export_timeout_ms() -> NonZeroU64 {
    match NonZeroU64::new(DEFAULT_AWS_CREDENTIAL_EXPORT_TIMEOUT_MS) {
        Some(timeout_ms) => timeout_ms,
        None => panic!("AWS credential export timeout must be non-zero"),
    }
}

/// Command used to refresh AWS credentials for a model provider.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct AwsAuthRefreshConfig {
    /// Executable to invoke directly, without a shell.
    pub command: String,
    /// Arguments passed to the refresh command.
    #[serde(default)]
    pub args: Vec<RedactedString>,
    /// Maximum time to wait for the refresh command to complete.
    #[serde(default = "default_aws_auth_refresh_timeout_ms")]
    pub timeout_ms: NonZeroU64,
}

impl AwsAuthRefreshConfig {
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.get())
    }
}

fn default_aws_auth_refresh_timeout_ms() -> NonZeroU64 {
    match NonZeroU64::new(DEFAULT_AWS_AUTH_REFRESH_TIMEOUT_MS) {
        Some(timeout_ms) => timeout_ms,
        None => panic!("AWS auth refresh timeout must be non-zero"),
    }
}

/// Fork (nuwax-codex): credential env vars the auth manager reads for the
/// built-in OpenAI provider. Mirrored here because this crate must not depend
/// on the login crate that owns them.
const OPENAI_API_KEY_ENV_VAR: &str = "OPENAI_API_KEY";
const CODEX_API_KEY_ENV_VAR: &str = "CODEX_API_KEY";

/// Whether `name` names a present, non-blank environment variable. A non-Unicode
/// value counts as present: it is still a credential the process can pass on.
fn env_credential_present(name: &str) -> bool {
    match std::env::var(name) {
        Ok(value) => !value.trim().is_empty(),
        Err(std::env::VarError::NotUnicode(_)) => true,
        Err(std::env::VarError::NotPresent) => false,
    }
}

impl ModelProviderInfo {
    /// Checks that a configured Bedrock entry only customizes supported fields.
    /// Call this on the override before merging it with the built-in provider.
    pub fn validate_bedrock_override(&self) -> Result<(), String> {
        let unsupported_fields = Self {
            base_url: None,
            auth: None,
            aws: None,
            http_headers: None,
            ..self.clone()
        };
        if unsupported_fields != Self::default() {
            return Err("only supports changing \
`base_url`, `auth`, `http_headers`, `aws.profile`, `aws.region`, `aws.credential_export`, \
and `aws.auth_refresh`; \
other non-default provider fields are not supported"
                .to_string());
        }
        Ok(())
    }

    /// Checks the credential-file path for a GCP provider or built-in GCP override.
    pub fn validate_gcp_credential_file(&self) -> Result<(), String> {
        if let Some(credential_file) = &self.credential_file
            && !credential_file.is_absolute()
        {
            return Err("provider credential_file must be an absolute path".to_string());
        }
        Ok(())
    }

    pub fn validate(&self) -> std::result::Result<(), String> {
        // Fork (2026-12-04): the Chat wire's per-model off mechanism is a
        // closed vocabulary, so a typo must fail at config load instead of at
        // the first request that happens to name that model.
        if self.thinking_inline == Some(true) && self.wire_api != WireApi::Chat {
            return Err(format!(
                "thinking_inline applies to the chat wire only; this provider uses `{}`",
                self.wire_api
            ));
        }
        if self.thinking_inline == Some(true)
            && !matches!(self.experimental_bridge, None | Some(ChatBridge::Rig))
        {
            return Err(
                "thinking_inline is implemented by the rig bridge only; leave experimental_bridge unset or set it to `rig`"
                    .to_string(),
            );
        }
        // Fork (2026-12-06): the Anthropic wire's effort spelling is a closed
        // vocabulary too, and only one path applies it.
        if let Some(style) = &self.thinking_effort_style {
            codex_client::ThinkingEffortStyle::from_str(style)
                .map_err(|error| format!("thinking_effort_style: {error}"))?;
            if self.wire_api != WireApi::Anthropic {
                return Err(format!(
                    "thinking_effort_style applies to the anthropic wire only; this provider uses `{}`",
                    self.wire_api
                ));
            }
            if !matches!(self.experimental_bridge, None | Some(ChatBridge::Rig)) {
                return Err(
                    "thinking_effort_style is implemented by the rig bridge only; leave                      experimental_bridge unset or set it to `rig`"
                        .to_string(),
                );
            }
        }
        if let Some(mechanisms) = &self.thinking_off
            && !mechanisms.is_empty()
        {
            for (model, mechanism) in mechanisms {
                codex_client::ThinkingOff::from_str(mechanism)
                    .map_err(|error| format!("thinking_off for model `{model}`: {error}"))?;
            }
            // Only one path applies it. Accepting the map anywhere else would
            // look configured while the wire kept its old behavior.
            if self.wire_api != WireApi::Chat {
                return Err(format!(
                    "thinking_off applies to the chat wire only; this provider uses `{}`",
                    self.wire_api
                ));
            }
            if !matches!(self.experimental_bridge, None | Some(ChatBridge::Rig)) {
                return Err("thinking_off is implemented by the rig bridge only; leave \
                     experimental_bridge unset or set it to `rig`"
                    .to_string());
            }
        }
        // The two axes are independent but must agree: a mechanism for turning
        // reasoning off on a provider that says it cannot be done is a typo.
        if self.reasoning_can_disable == Some(false)
            && self
                .thinking_off
                .as_ref()
                .is_some_and(|map| !map.is_empty())
        {
            return Err(
                "reasoning_can_disable = false contradicts a non-empty thinking_off map: \
                 the mechanism would never be used"
                    .to_string(),
            );
        }
        // The off gate only runs where tiers are declared (an undeclared wire
        // is permissive), so `reasoning_can_disable = false` on its own would
        // be accepted and then never consulted — the request would still go out
        // with `none`. Refuse it here, naming both fields.
        if self.reasoning_can_disable == Some(false)
            && self
                .reasoning_effort_levels
                .as_ref()
                .is_none_or(|tiers| tiers.is_empty())
        {
            return Err(
                "reasoning_can_disable = false needs reasoning_effort_levels: the gate that \
                 refuses an explicit off request only runs where tiers are declared, so \
                 without them this setting would never be consulted"
                    .to_string(),
            );
        }
        if self.is_gcp() {
            self.validate_gcp_credential_file()?;
        }
        if let Some(gateway) = &self.gateway_oauth {
            gateway.validate(self)?;
        }
        if let Some(aws) = self.aws.as_ref() {
            if self.supports_websockets {
                // TODO(celia-oai): Support AWS SigV4 signing for WebSocket
                // upgrade requests before allowing AWS-authenticated providers
                // to enable Responses-over-WebSocket.
                return Err("provider aws cannot be combined with supports_websockets".to_string());
            }

            let mut conflicts = Vec::new();
            if self.env_key.is_some() {
                conflicts.push("env_key");
            }
            if self.experimental_bearer_token.is_some() {
                conflicts.push("experimental_bearer_token");
            }
            if self.auth.is_some() {
                conflicts.push("auth");
            }
            if self.requires_openai_auth {
                conflicts.push("requires_openai_auth");
            }

            if !conflicts.is_empty() {
                return Err(format!(
                    "provider aws cannot be combined with {}",
                    conflicts.join(", ")
                ));
            }

            if let Some(credential_export) = aws.credential_export.as_ref() {
                if aws.profile.is_some() {
                    return Err(
                        "provider aws.credential_export cannot be combined with aws.profile"
                            .to_string(),
                    );
                }
                if credential_export.command.trim().is_empty() {
                    return Err(
                        "provider aws.credential_export.command must not be empty".to_string()
                    );
                }
                let command = Path::new(&credential_export.command);
                let mut components = command.components();
                let is_bare_command = matches!(
                    (components.next(), components.next()),
                    (Some(Component::Normal(name)), None) if name == command.as_os_str()
                );
                if !command.is_absolute() && !is_bare_command {
                    return Err(
                        "provider aws.credential_export.command must be an absolute path or a bare executable name"
                            .to_string(),
                    );
                }
            }

            if let Some(auth_refresh) = aws.auth_refresh.as_ref() {
                if auth_refresh.command.trim().is_empty() {
                    return Err("provider aws.auth_refresh.command must not be empty".to_string());
                }
                if auth_refresh.command != "aws" {
                    return Err("provider aws.auth_refresh.command must be `aws`".to_string());
                }
            }
        }

        // Fork (nuwax-codex): the direct `api_key` is a primary credential —
        // it cannot coexist with another primary source. Errors name fields
        // only and never echo values. `gateway_oauth` is secondary and may
        // combine. Legacy combinations that do not involve api_key keep
        // their existing (permissive) semantics.
        if self.api_key.is_some() {
            if self
                .api_key
                .as_deref()
                .is_none_or(|key| key.trim().is_empty())
            {
                return Err("provider api_key must not be blank".to_string());
            }
            let mut conflicts = Vec::new();
            if self.env_key.is_some() {
                conflicts.push("env_key");
            }
            if self.experimental_bearer_token.is_some() {
                conflicts.push("experimental_bearer_token");
            }
            if self.auth.is_some() {
                conflicts.push("auth");
            }
            if self.aws.is_some() {
                conflicts.push("aws");
            }
            if !conflicts.is_empty() {
                return Err(format!(
                    "provider api_key cannot be combined with {} — configure one \
                     credential source per provider",
                    conflicts.join(", ")
                ));
            }
        }

        if let Some(models) = self.models.as_ref() {
            if models.is_empty() {
                return Err(
                    "provider models must list at least one model slug; an empty list would \
                     leave /model with nothing to offer — remove the key to restore the \
                     default list"
                        .to_string(),
                );
            }
            let mut seen = std::collections::HashSet::with_capacity(models.len());
            for slug in models {
                if slug.trim().is_empty() {
                    return Err("provider models must not contain empty slugs".to_string());
                }
                if !seen.insert(slug.to_ascii_lowercase()) {
                    return Err(format!(
                        "provider models lists `{slug}` more than once (slug comparison is \
                         case-insensitive)"
                    ));
                }
            }
        }

        let Some(auth) = self.auth.as_ref() else {
            return Ok(());
        };

        if auth.command.trim().is_empty() {
            return Err("provider auth.command must not be empty".to_string());
        }

        let mut conflicts = Vec::new();
        if self.env_key.is_some() {
            conflicts.push("env_key");
        }
        if self.experimental_bearer_token.is_some() {
            conflicts.push("experimental_bearer_token");
        }
        if self.requires_openai_auth {
            conflicts.push("requires_openai_auth");
        }

        if conflicts.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "provider auth cannot be combined with {}",
                conflicts.join(", ")
            ))
        }
    }

    /// Resolve configured request headers before choosing credentials or a runtime.
    pub fn build_header_map(&self) -> CodexResult<HeaderMap> {
        let capacity = self.http_headers.as_ref().map_or(0, HashMap::len)
            + self.env_http_headers.as_ref().map_or(0, HashMap::len);
        let mut headers = HeaderMap::with_capacity(capacity);
        if let Some(extra) = &self.http_headers {
            for (k, v) in extra {
                if let (Ok(name), Ok(value)) =
                    (HeaderName::try_from(k), HeaderValue::try_from(v.as_str()))
                {
                    headers.insert(name, value);
                }
            }
        }

        if let Some(env_headers) = &self.env_http_headers {
            for (header, env_var) in env_headers {
                if let Ok(val) = std::env::var(env_var)
                    && !val.trim().is_empty()
                    && let (Ok(name), Ok(value)) =
                        (HeaderName::try_from(header), HeaderValue::try_from(val))
                {
                    headers.insert(name, value);
                }
            }
        }

        Ok(headers)
    }

    /// Builds an API provider with managed residency taking precedence over configured headers.
    pub fn to_api_provider(&self, auth_mode: Option<AuthMode>) -> CodexResult<ApiProvider> {
        let default_base_url = if matches!(
            auth_mode,
            Some(
                AuthMode::Chatgpt
                    | AuthMode::ChatgptAuthTokens
                    | AuthMode::Headers
                    | AuthMode::AgentIdentity
                    | AuthMode::PersonalAccessToken
            )
        ) {
            CHATGPT_CODEX_BASE_URL
        } else {
            "https://api.openai.com/v1"
        };
        let base_url = self
            .base_url
            .clone()
            .unwrap_or_else(|| default_base_url.to_string());

        // Fork (nuwax-codex, 2026-11-10): nothing is configured — no provider
        // `base_url`, no auth, and no key in the provider, its headers, or the
        // environment. Such a request can only come back 401, and it puts a
        // foreign domain in front of the user with no hint about what to fix.
        // Fail before anything is sent, and name the knobs instead.
        //
        // Deliberately does NOT name the default URL: the point is that it never
        // reaches the user's eyes. An explicit OpenAI setup is unaffected — a
        // configured key, a key in `http_headers`, the OpenAI key env vars, or
        // any sign-in auth mode all pass this check.
        // `aws`, `auth.command` and `gateway_oauth` resolve credentials outside
        // this struct (the AWS SDK, a helper command, an OAuth flow), so a
        // provider that uses one of them is configured even when no key field
        // is set. `requires_openai_auth` is NOT such an escape: it means the
        // sign-in path or the OpenAI key env must supply the credential, and
        // when `auth_mode` is `None` neither did — the built-in default then
        // sends a keyless request that can only 401.
        if self.base_url.is_none()
            && auth_mode.is_none()
            && !self.has_static_api_key_source()
            && !self.has_authorization_header()
            && self.aws.is_none()
            && self.auth.is_none()
            && self.gateway_oauth.is_none()
            && !env_credential_present(OPENAI_API_KEY_ENV_VAR)
            && !env_credential_present(CODEX_API_KEY_ENV_VAR)
        {
            return Err(codex_protocol::error::CodexErr::InvalidRequest(
                "no model provider is configured: there is no base_url, no credentials, and no \
                 sign-in, so no request can be sent. Set `model_provider` to an entry under \
                 `[model_providers.<id>]` with `base_url` and `env_key` (then export the key it \
                 names), or sign in with ChatGPT."
                    .to_string(),
            ));
        }

        let mut headers = self.build_header_map()?;
        if let Some(requirement) = read_managed_residency_requirement() {
            let value = match requirement {
                ResidencyRequirement::Us => HeaderValue::from_static("us"),
            };
            headers.insert(RESIDENCY_HEADER_NAME, value);
        }
        let retry = ApiRetryConfig {
            max_attempts: self.request_max_retries(),
            base_delay: Duration::from_millis(200),
            retry_429: false,
            retry_5xx: true,
            retry_transport: true,
        };

        Ok(ApiProvider {
            name: self.name.clone(),
            base_url,
            query_params: self.query_params.clone().map(|params| {
                params
                    .into_iter()
                    .map(|(name, value)| (name, value.into_inner()))
                    .collect()
            }),
            headers,
            retry,
            stream_idle_timeout: self.stream_idle_timeout(),
            max_output_tokens: self.max_output_tokens,
            hosted_results_replay: self.hosted_results_replay,
            anthropic_prompt_caching: self.anthropic_prompt_caching,
            trailing_tool_result_user_turn: self.responses_trailing_tool_result_user_turn,
            reasoning_effort_levels: self.reasoning_effort_levels.clone(),
            reasoning_can_disable: self.reasoning_can_disable,
            thinking_effort_style: self
                .thinking_effort_style
                .as_deref()
                .and_then(|style| style.parse().ok()),
            thinking_inline: self.thinking_inline.unwrap_or(false),
            thinking_inline_declared: self.thinking_inline.is_some(),
            // Parsed here, not at deserialization: the field is a string map so
            // `ModelProviderInfo` keeps one schema, and an unknown mechanism
            // fails provider construction (before any request) naming the
            // model and the field, rather than being silently dropped.
            thinking_off: self
                .thinking_off
                .as_ref()
                .map(|mechanisms| {
                    mechanisms
                        .iter()
                        .map(|(model, mechanism)| {
                            codex_client::ThinkingOff::from_str(mechanism)
                                .map(|parsed| (model.clone(), parsed))
                                .map_err(|error| {
                                    CodexErr::InvalidRequest(format!(
                                        "model_providers.<id>.thinking_off for model `{model}` \
                                         of provider `{}`: {error}",
                                        self.name
                                    ))
                                })
                        })
                        .collect::<CodexResult<HashMap<String, codex_client::ThinkingOff>>>()
                })
                .transpose()?,
        })
    }

    /// If `api_key` is set (direct credential mode), returns it. Otherwise,
    /// if `env_key` is Some, returns the API key for this provider if present
    /// (and non-empty) in the environment. If `env_key` is required but
    /// cannot be found, returns an error. The explicit key never falls back
    /// to the environment or any other source — conflicts are rejected at
    /// load time.
    pub fn api_key(&self) -> CodexResult<Option<String>> {
        if let Some(api_key) = &self.api_key {
            return Ok(Some(api_key.to_string()));
        }
        match &self.env_key {
            Some(env_key) => {
                let api_key = std::env::var(env_key)
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| {
                        CodexErr::EnvVar(EnvVarError {
                            var: env_key.clone(),
                            instructions: self.env_key_instructions.clone(),
                        })
                    })?;
                Ok(Some(api_key))
            }
            None => Ok(None),
        }
    }

    /// Fork (nuwax-codex): whether this provider carries an explicit static
    /// bearer credential in its configuration — the direct `api_key`, an
    /// `env_key` reference, or the legacy experimental token. Describes the
    /// configured source only: side-effect free (never reads the environment
    /// or network), and false for command auth, OAuth, and login flows.
    pub fn has_static_api_key_source(&self) -> bool {
        self.api_key.is_some() || self.env_key.is_some() || self.experimental_bearer_token.is_some()
    }

    /// True when the operator put an `Authorization` header in `http_headers`,
    /// which is a credential even though it is not a key field.
    pub fn has_authorization_header(&self) -> bool {
        // Fork (2026-11-11): an authorization header may come from the
        // environment instead of the config file. Checking only `http_headers`
        // made the unconfigured-provider fail-fast reject a provider whose
        // credential arrives through `env_http_headers`.
        let named_authorization = |name: &String| name.eq_ignore_ascii_case("authorization");
        self.http_headers
            .as_ref()
            .is_some_and(|headers| headers.keys().any(named_authorization))
            || self
                .env_http_headers
                .as_ref()
                .is_some_and(|headers| headers.keys().any(named_authorization))
    }

    /// Effective maximum number of request retries for this provider.
    pub fn request_max_retries(&self) -> u64 {
        self.request_max_retries
            .unwrap_or(DEFAULT_REQUEST_MAX_RETRIES)
            .min(MAX_REQUEST_MAX_RETRIES)
    }

    /// Effective maximum number of stream reconnection attempts for this provider.
    pub fn stream_max_retries(&self) -> u64 {
        self.stream_max_retries
            .unwrap_or(DEFAULT_STREAM_MAX_RETRIES)
            .min(MAX_STREAM_MAX_RETRIES)
    }

    /// Effective idle timeout for streaming responses.
    pub fn stream_idle_timeout(&self) -> Duration {
        self.stream_idle_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_millis(DEFAULT_STREAM_IDLE_TIMEOUT_MS))
    }

    /// Effective timeout for websocket connect attempts.
    pub fn websocket_connect_timeout(&self) -> Duration {
        self.websocket_connect_timeout_ms
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_millis(DEFAULT_WEBSOCKET_CONNECT_TIMEOUT_MS))
    }

    pub fn create_openai_provider(base_url: Option<String>) -> ModelProviderInfo {
        ModelProviderInfo {
            name: OPENAI_PROVIDER_NAME.into(),
            base_url,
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
            http_headers: Some(
                [("version".to_string(), env!("CARGO_PKG_VERSION").into())]
                    .into_iter()
                    .collect(),
            ),
            env_http_headers: Some(
                [
                    (
                        OPENAI_ORGANIZATION_HEADER.to_string(),
                        "OPENAI_ORGANIZATION".to_string(),
                    ),
                    (
                        OPENAI_PROJECT_HEADER.to_string(),
                        "OPENAI_PROJECT".to_string(),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
            // Use global defaults for retry/timeout unless overridden in config.toml.
            request_max_retries: None,
            stream_max_retries: None,
            stream_idle_timeout_ms: None,
            websocket_connect_timeout_ms: None,
            requires_openai_auth: true,
            supports_websockets: true,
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
            include_internal_metadata: true,
        }
    }

    pub fn create_amazon_bedrock_provider(
        aws: Option<ModelProviderAwsAuthInfo>,
    ) -> ModelProviderInfo {
        ModelProviderInfo {
            name: AMAZON_BEDROCK_PROVIDER_NAME.into(),
            // The runtime provider derives the regional Mantle endpoint when
            // this is unset. A configured value is therefore unambiguously an
            // endpoint override.
            base_url: None,
            model_catalog_url: None,
            env_key: None,
            env_key_instructions: None,
            experimental_bearer_token: None,
            auth: None,
            gateway_oauth: None,
            aws: Some(aws.unwrap_or(ModelProviderAwsAuthInfo {
                profile: None,
                region: None,
                credential_export: None,
                auth_refresh: None,
            })),
            wire_api: WireApi::Responses,
            models: None,
            api_key: None,
            query_params: None,
            http_headers: Some(HashMap::from([(
                AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_HEADER.to_string(),
                AMAZON_BEDROCK_MANTLE_CLIENT_AGENT_VALUE.into(),
            )])),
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
    }

    pub fn create_amazon_bedrock_runtime_provider(
        aws: Option<ModelProviderAwsAuthInfo>,
    ) -> ModelProviderInfo {
        let mut provider = Self::create_amazon_bedrock_provider(aws);
        provider.name = AMAZON_BEDROCK_RUNTIME_PROVIDER_NAME.into();
        // Fork: pin the runtime provider id (first-party routing checks);
        // upstream keeps the mantle client-agent header for both bedrock
        // providers, so http_headers is no longer cleared here.
        provider.provider_id = Some(AMAZON_BEDROCK_RUNTIME_PROVIDER_ID.to_string());
        provider
    }

    pub fn create_gcp_provider() -> ModelProviderInfo {
        ModelProviderInfo {
            name: GCP_PROVIDER_NAME.into(),
            base_url: None,
            model_catalog_url: None,
            env_key: None,
            env_key_instructions: None,
            experimental_bearer_token: None,
            // Config loading supplies default command auth after resolving its working directory.
            auth: None,
            gateway_oauth: None,
            aws: None,
            capabilities: None,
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
            project_id: None,
            location: None,
            credential_file: None,
            provider_id: None,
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
            include_internal_metadata: false,
        }
    }

    /// Whether explicit Cyber programs may be selected and forwarded to this provider.
    /// Use the configured provider ID, never its user-controlled display name, for defaults.
    pub fn supports_cyber_access_programs(&self, provider_id: &str) -> bool {
        self.capabilities
            .and_then(|capabilities| capabilities.cyber_access_programs)
            .unwrap_or(provider_id == OPENAI_PROVIDER_ID)
    }

    /// Fork (nuwax-codex): first-party providers (OpenAI and the managed
    /// cloud transports) provably serve the catalog's reviewer/model ids;
    /// third-party providers only serve their configured models, so
    /// alias-backed ids must not be routed to them (see
    /// `reachable_review_model_id`).
    pub fn is_first_party(&self) -> bool {
        matches!(
            self.provider_id.as_deref(),
            Some(OPENAI_PROVIDER_ID)
                | Some(AMAZON_BEDROCK_PROVIDER_ID)
                | Some(AMAZON_BEDROCK_RUNTIME_PROVIDER_ID)
        )
    }

    /// Providers whose ChatGPT credentials travel the first-party auth path:
    /// no `env_key`, bearer, command or AWS override of its own, and an
    /// inference endpoint that is absent or an OpenAI-operated HTTPS origin.
    ///
    /// Fork (2026-12-04): a configured `base_url` outside OpenAI-operated
    /// origins must not activate saved ChatGPT credentials or ChatGPT-managed
    /// configuration. `openai_base_url` pointing at a self-hosted gateway
    /// previously kept `requires_openai_auth`, which refreshed tokens against
    /// `auth.openai.com` and polled `chatgpt.com` for managed config.
    pub fn uses_first_party_auth_path(&self) -> bool {
        self.requires_openai_auth
            && self.env_key.is_none()
            && self.api_key.is_none()
            && self.experimental_bearer_token.is_none()
            && self.auth.is_none()
            && self.aws.is_none()
            && self
                .base_url
                .as_deref()
                .is_none_or(codex_http_client::is_openai_api_url)
    }

    /// Whether this provider's model requests must carry account workspace
    /// routing (routed backend origin, residency and routing-override
    /// headers), and the 401 recovery that discovery on that route performs.
    /// Discovery lives only in `responses_api_provider`, which the bridge
    /// path does not call, so a routing-capable entry keeps the native
    /// Responses transport even when its config key is not first-party.
    pub fn requires_workspace_routing(&self) -> bool {
        self.uses_first_party_auth_path() && self.supports_codex_backend_routes()
    }

    /// Whether inference is routed through a model bridge under the fork
    /// routing policy. The bridge speaks the provider's explicit `wire_api`
    /// (Responses, Chat Completions, or Anthropic) — "bridged" does not imply
    /// Chat Completions. Auxiliary inference and compaction must consult the
    /// same policy as core.
    pub fn uses_model_bridge(&self) -> bool {
        match self.wire_api {
            WireApi::Chat | WireApi::Anthropic => true,
            WireApi::Responses => match self.experimental_bridge {
                Some(ChatBridge::Native) => false,
                Some(ChatBridge::Rig | ChatBridge::Genai) => true,
                None => !(self.is_first_party() || self.requires_workspace_routing()),
            },
        }
    }

    /// Reserved non-Bedrock entries may only select a transport; endpoint and
    /// authentication changes still require a distinct custom provider ID.
    pub fn is_builtin_bridge_override(&self) -> bool {
        self.experimental_bridge.is_some()
            && Self {
                name: String::new(),
                experimental_bridge: None,
                provider_id: None,
                ..self.clone()
            } == Self::default()
    }

    pub fn is_openai(&self) -> bool {
        self.name == OPENAI_PROVIDER_NAME
    }

    pub fn supports_codex_backend_routes(&self) -> bool {
        self.is_openai()
            && self.base_url.as_deref().is_none_or(|base_url| {
                base_url
                    .trim_end_matches('/')
                    .ends_with("/backend-api/codex")
            })
    }

    pub fn uses_openai_actor_authorization(&self) -> bool {
        !self.requires_openai_auth
            && self.http_headers.as_ref().is_some_and(|headers| {
                headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case(OPENAI_ACTOR_AUTHORIZATION_HEADER)
                        && !value.trim().is_empty()
                })
            })
    }

    pub fn is_amazon_bedrock(&self) -> bool {
        self.name == AMAZON_BEDROCK_PROVIDER_NAME
            || self.name == AMAZON_BEDROCK_RUNTIME_PROVIDER_NAME
    }

    pub fn is_amazon_bedrock_runtime(&self) -> bool {
        self.name == AMAZON_BEDROCK_RUNTIME_PROVIDER_NAME
    }

    pub fn is_gcp(&self) -> bool {
        self.name == GCP_PROVIDER_NAME
    }

    pub fn has_command_auth(&self) -> bool {
        self.auth.is_some()
    }
}

pub const DEFAULT_LMSTUDIO_PORT: u16 = 1234;
pub const DEFAULT_OLLAMA_PORT: u16 = 11434;

pub const LMSTUDIO_OSS_PROVIDER_ID: &str = "lmstudio";
pub const OLLAMA_OSS_PROVIDER_ID: &str = "ollama";

/// Built-in default provider list.
pub fn built_in_model_providers(
    openai_base_url: Option<String>,
) -> HashMap<String, ModelProviderInfo> {
    use ModelProviderInfo as P;
    let openai_provider = P::create_openai_provider(openai_base_url);
    let amazon_bedrock_provider = P::create_amazon_bedrock_provider(/*aws*/ None);
    let amazon_bedrock_runtime_provider =
        P::create_amazon_bedrock_runtime_provider(/*aws*/ None);
    let gcp_provider = P::create_gcp_provider();

    // Bundle OpenAI, supported cloud-hosted OpenAI backends, and local OSS providers.
    // Other compatible providers can be added through `model_providers` in config.toml.
    [
        (OPENAI_PROVIDER_ID, openai_provider),
        (AMAZON_BEDROCK_PROVIDER_ID, amazon_bedrock_provider),
        (GCP_PROVIDER_ID, gcp_provider),
        (
            AMAZON_BEDROCK_RUNTIME_PROVIDER_ID,
            amazon_bedrock_runtime_provider,
        ),
        (
            OLLAMA_OSS_PROVIDER_ID,
            create_oss_provider(DEFAULT_OLLAMA_PORT, WireApi::Responses),
        ),
        (
            LMSTUDIO_OSS_PROVIDER_ID,
            create_oss_provider(DEFAULT_LMSTUDIO_PORT, WireApi::Responses),
        ),
    ]
    .into_iter()
    .map(|(k, mut v)| {
        // Fork: pin the runtime provider id on every built-in entry so
        // identity checks match on the config key, not the display name.
        v.provider_id = Some(k.to_string());
        (k.to_string(), v)
    })
    .collect()
}

/// Merge configured providers into the built-in provider catalog.
///
/// Configured providers extend the built-in set. Built-in providers are not
/// generally overridable. OpenAI allows a catalog URL override, while the
/// cloud-hosted OpenAI providers allow a limited
/// set of endpoint, authentication, header, and cloud-specific overrides.
pub fn merge_configured_model_providers(
    mut model_providers: HashMap<String, ModelProviderInfo>,
    configured_model_providers: HashMap<String, ModelProviderInfo>,
) -> Result<HashMap<String, ModelProviderInfo>, String> {
    for (key, mut provider) in configured_model_providers {
        if key == "openai" {
            if provider.models.is_some() {
                return Err(
                    "model_providers.openai does not support `models` — the built-in \
                     OpenAI provider serves its own catalog; declare a custom provider \
                     to curate a model list"
                        .to_string(),
                );
            }
            // Keep the built-in identity, inference routing, and authentication.
            // Only catalog routing is configurable through this provider entry.
            if let Some(catalog_url) = provider.model_catalog_url.take()
                && let Some(built_in_provider) = model_providers.get_mut(&key)
            {
                let allowed = catalog_url.parse::<http::Uri>().ok().is_some_and(|uri| {
                    uri.scheme_str() == Some("https")
                        && uri.host().is_some_and(|host| {
                            codex_http_client::is_allowed_chatgpt_host(&host.to_ascii_lowercase())
                        })
                        && uri
                            .authority()
                            .is_some_and(|authority| !authority.as_str().contains('@'))
                });
                if !allowed {
                    return Err("model_providers.openai.model_catalog_url must use an allowed ChatGPT host. If you need to use a 3rd party host, configure a custom model_provider".to_string());
                }
                built_in_provider.model_catalog_url = Some(catalog_url);
            }
        } else if matches!(
            key.as_str(),
            AMAZON_BEDROCK_PROVIDER_ID | AMAZON_BEDROCK_RUNTIME_PROVIDER_ID
        ) {
            provider
                .validate_bedrock_override()
                .map_err(|message| format!("model_providers.{key} {message}"))?;
            let base_url_override = provider.base_url.take();
            let auth_override = provider.auth.take();
            let aws_override = provider.aws.take();
            let http_headers_override = provider.http_headers.take();
            if let Some(built_in_provider) = model_providers.get_mut(&key) {
                built_in_provider.base_url = base_url_override;
                built_in_provider.auth = auth_override;
                if let Some(aws_override) = aws_override {
                    built_in_provider.aws = Some(aws_override);
                }
                if let Some(http_headers_override) = http_headers_override {
                    built_in_provider
                        .http_headers
                        .get_or_insert_default()
                        .extend(http_headers_override);
                }
            }
        } else if key == GCP_PROVIDER_ID {
            merge_gcp_provider_overrides(model_providers.get_mut(&key), provider)?;
        } else {
            // Fork: when the key collides with a built-in provider, the
            // user's config can at least override the bridge selection
            // (e.g. `experimental_bridge = "native"` on ollama) even though
            // the rest of the built-in defaults stand.
            match model_providers.entry(key) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(provider);
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    if o.get().experimental_bridge != provider.experimental_bridge {
                        o.get_mut().experimental_bridge = provider.experimental_bridge;
                    }
                    // Fork: a declared `models` list rides the same exception —
                    // e.g. curating what `/model` offers for a local ollama
                    // instance while the built-in endpoint defaults stand.
                    if o.get().models != provider.models {
                        o.get_mut().models = provider.models;
                    }
                }
            }
        }
    }

    // Fork (nuwax-codex): stamp every entry with its config key so identity
    // checks (`is_first_party`) match on the key, not the user-controlled
    // display name. Done at merge time so raw configured tables stay
    // comparable with `ModelProviderInfo::default()` (see the GCP override
    // validation above).
    for (key, provider) in model_providers.iter_mut() {
        provider.provider_id = Some(key.clone());
    }
    Ok(model_providers)
}

/// Validates GCP overrides and applies them when the built-in provider is present.
pub fn merge_gcp_provider_overrides(
    built_in: Option<&mut ModelProviderInfo>,
    mut overrides: ModelProviderInfo,
) -> Result<(), String> {
    overrides
        .validate_gcp_credential_file()
        .and_then(|()| overrides.validate())
        .map_err(|message| format!("model_providers.{GCP_PROVIDER_ID} {message}"))?;
    let base_url = overrides.base_url.take();
    let auth = overrides.auth.take();
    let credential_file = overrides.credential_file.take();
    let http_headers = overrides.http_headers.take();
    let project_id = overrides.project_id.take();
    let location = overrides.location.take();
    if overrides != ModelProviderInfo::default() {
        return Err(format!(
            "model_providers.{GCP_PROVIDER_ID} only supports changing \
`base_url`, `auth`, `http_headers`, `project_id`, `location`, and `credential_file`; other non-default provider fields are not supported"
        ));
    }

    if let Some(provider) = built_in {
        provider.project_id = project_id;
        provider.location = location;
        provider.credential_file = credential_file;
        if let Some(base_url) = base_url {
            provider.base_url = Some(base_url);
        }
        if let Some(auth) = auth {
            provider.auth = Some(auth);
        }
        if let Some(http_headers) = http_headers {
            provider
                .http_headers
                .get_or_insert_default()
                .extend(http_headers);
        }
    }
    Ok(())
}

pub fn create_oss_provider(default_provider_port: u16, wire_api: WireApi) -> ModelProviderInfo {
    // These CODEX_OSS_ environment variables are experimental: we may
    // switch to reading values from config.toml instead.
    let default_codex_oss_base_url = format!(
        "http://localhost:{codex_oss_port}/v1",
        codex_oss_port = std::env::var("CODEX_OSS_PORT")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(default_provider_port)
    );

    let codex_oss_base_url = std::env::var("CODEX_OSS_BASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(default_codex_oss_base_url);
    create_oss_provider_with_base_url(&codex_oss_base_url, wire_api)
}

pub fn create_oss_provider_with_base_url(base_url: &str, wire_api: WireApi) -> ModelProviderInfo {
    ModelProviderInfo {
        name: "gpt-oss".into(),
        base_url: Some(base_url.into()),
        model_catalog_url: None,
        env_key: None,
        env_key_instructions: None,
        experimental_bearer_token: None,
        auth: None,
        gateway_oauth: None,
        aws: None,
        wire_api,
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
    }
}

#[cfg(test)]
#[path = "model_provider_info_tests.rs"]
mod tests;
pub use thinking_config::{THINKING_CONFIG_ENV, ThinkingConfig, parse_thinking_config};
