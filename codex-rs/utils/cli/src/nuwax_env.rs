//! Fork (nuwax-codex): the `NUWAX_*` process-environment startup group.
//!
//! `NUWAX_BASE_URL` + `NUWAX_WIRE_API` + `NUWAX_API_KEY` (with
//! `NUWAX_MODEL`) start a session against a temporary custom provider for
//! this one process, without touching config files. The group is parsed and
//! validated ONCE per process into seed overrides for the existing `-c`
//! pipeline — no parallel provider storage.
//! `NUWAX_MAX_OUTPUT_TOKENS` optionally caps generated output on all three protocols. Credentials
//! are referenced (`env_key = "NUWAX_API_KEY"`); the raw key never enters a
//! config value, rollout, or diagnostic.
//! `NUWAX_BRIDGE` selects the transport for the temporary provider (`rig`,
//! `native` or `genai`, same values as the provider's `experimental_bridge`
//! key); unset keeps the fork default. `native` requires
//! `NUWAX_WIRE_API=responses` and is the only way to reach the upstream
//! Responses transport from a process environment.
//!
//! Precedence falls out of the existing layers: an explicit typed CLI model
//! (`-m`) or provider selection beats these seeds, and an explicit `-c` key
//! beats the environment. Selecting a different provider explicitly makes
//! the whole group irrelevant, so it is neither applied nor validated in
//! that case — an unused, malformed env value must not break a valid CLI
//! configuration.

use std::ffi::OsStr;
use std::ffi::OsString;

use toml::Table;
use toml::Value;

/// Reserved provider id for the per-run provider (§ spec 5.1): a collision
/// with a user-configured provider of the same id is a hard error, never a
/// silent merge of auth fields. Canonical definition in
/// `codex_protocol::config_types` so the config loader enforces the same
/// reservation at effective-config time.
pub use codex_protocol::config_types::NUWAX_ENV_PROVIDER_ID;

const MODEL_ENV: &str = "NUWAX_MODEL";
const BASE_URL_ENV: &str = "NUWAX_BASE_URL";
const WIRE_API_ENV: &str = "NUWAX_WIRE_API";
const API_KEY_ENV: &str = "NUWAX_API_KEY";
const MAX_OUTPUT_TOKENS_ENV: &str = "NUWAX_MAX_OUTPUT_TOKENS";
const REQUEST_MAX_RETRIES_ENV: &str = "NUWAX_REQUEST_MAX_RETRIES";
const STREAM_MAX_RETRIES_ENV: &str = "NUWAX_STREAM_MAX_RETRIES";
const STREAM_IDLE_TIMEOUT_MS_ENV: &str = "NUWAX_STREAM_IDLE_TIMEOUT_MS";
const BRIDGE_ENV: &str = "NUWAX_BRIDGE";
/// The effort tiers the gateway's model actually takes, in its own
/// vocabulary. A fork variable with no legacy `CODEX_*` spelling to stay
/// compatible with, so the `NUWAX_` name is the only one. Which words are
/// tiers is rig's to answer — see `parse_effort_levels`.
const REASONING_EFFORT_LEVELS_ENV: &str = "NUWAX_REASONING_EFFORT_LEVELS";
/// Fork (2026-12-04): `{ "<model>": "<mechanism>" }` — how an explicit
/// "reasoning off" request is spelled on the Chat wire, per exact model.
/// New name; ACP 1.2.72 shipped `NUWAX_THINKING_OFF`, which the adapter keeps
/// as a deprecated alias and strips before spawning the engine, so the engine
/// reads only this spelling.
const THINKING_OFF_STYLE_ENV: &str = "NUWAX_THINKING_OFF_STYLE";
const THINKING_CONFIG_ENV: &str = codex_model_provider_info::THINKING_CONFIG_ENV;
/// Provider ids whose built-in definition the config loader rebuilds; a
/// `thinking_off` map seeded onto them would be dropped by that merge and the
/// variable would look effective while nothing read it.
const BUILT_IN_PROVIDER_IDS: &[&str] = &[
    "openai",
    "amazon-bedrock",
    "amazon-bedrock-runtime",
    "gcp",
    "ollama",
    "lmstudio",
];

/// The raw environment inputs, owned so the production reader can move the
/// `var_os` values. Non-Unicode values surface as a diagnosable error
/// instead of a lossy conversion. Tests construct this directly;
/// [`from_process`] is the single production reader.
#[derive(Debug, Default, Clone)]
pub struct NuwaxEnvInput {
    pub model: Option<OsString>,
    pub base_url: Option<OsString>,
    pub wire_api: Option<OsString>,
    pub api_key: Option<OsString>,
    pub max_output_tokens: Option<OsString>,
    pub request_max_retries: Option<OsString>,
    pub stream_max_retries: Option<OsString>,
    pub stream_idle_timeout_ms: Option<OsString>,
    pub bridge: Option<OsString>,
    pub reasoning_effort_levels: Option<OsString>,
    pub thinking_off_style: Option<OsString>,
    /// `NUWAX_THINKING_CONFIG` (2026-12-06): one JSON object for the current
    /// deployment's thinking behaviour. Its provider fields are the same
    /// four the single-purpose variables above seed, so the two are merged
    /// per field: equal after parsing is idempotent, a conflict names both.
    pub thinking_config: Option<OsString>,
}

/// Reads the group from the real process environment exactly once per call
/// site. Callers invoke this once during startup; nothing re-reads the
/// environment afterwards.
pub fn from_process() -> NuwaxEnvInput {
    NuwaxEnvInput {
        model: std::env::var_os(MODEL_ENV),
        base_url: std::env::var_os(BASE_URL_ENV),
        wire_api: std::env::var_os(WIRE_API_ENV),
        api_key: std::env::var_os(API_KEY_ENV),
        max_output_tokens: std::env::var_os(MAX_OUTPUT_TOKENS_ENV),
        request_max_retries: std::env::var_os(REQUEST_MAX_RETRIES_ENV),
        stream_max_retries: std::env::var_os(STREAM_MAX_RETRIES_ENV),
        stream_idle_timeout_ms: std::env::var_os(STREAM_IDLE_TIMEOUT_MS_ENV),
        bridge: std::env::var_os(BRIDGE_ENV),
        reasoning_effort_levels: std::env::var_os(REASONING_EFFORT_LEVELS_ENV),
        thinking_off_style: std::env::var_os(THINKING_OFF_STYLE_ENV),
        thinking_config: std::env::var_os(codex_model_provider_info::THINKING_CONFIG_ENV),
    }
}

/// Computes the seed overrides for the startup group.
///
/// * `cli_model` / `cli_provider` — the typed CLI selections (`-m`, `--oss`
///   provider). An explicit provider selection makes the group irrelevant:
///   the result is empty and the env values are not validated.
/// * `existing` — the already-parsed explicit `-c` keys; any key it already
///   set wins over the environment.
///
/// Errors name the offending variable and the expectation, never values
/// (the API key in particular).
pub fn nuwax_env_overrides(
    input: NuwaxEnvInput,
    cli_model: Option<&str>,
    cli_provider: Option<&str>,
    existing: &[(String, Value)],
) -> Result<Vec<(String, Value)>, String> {
    // The declared tier list belongs to whichever provider serves the session,
    // not to the gateway group, so it is resolved before the group's own exits
    // below: an explicit provider selection makes the group irrelevant, but the
    // tiers still describe the provider that was selected.
    let reasoning_effort_levels = parse_effort_levels(
        input.reasoning_effort_levels.as_deref(),
        REASONING_EFFORT_LEVELS_ENV,
    )?;
    let thinking_off_style =
        parse_thinking_off_style(input.thinking_off_style.as_deref(), THINKING_OFF_STYLE_ENV)?;
    // The JSON object and the single-purpose variables describe the same
    // provider fields. Merge per field before anything is seeded: the same
    // value twice is one setting; two different values name both sources.
    let thinking_config = parse_thinking_config(input.thinking_config.as_deref())?;
    let (reasoning_effort_levels, thinking_off_style, thinking_config) =
        merge_thinking_sources(reasoning_effort_levels, thinking_off_style, thinking_config)?;
    if cli_provider.is_some() {
        if reasoning_effort_levels.is_some() {
            return Err(format!(
                "{REASONING_EFFORT_LEVELS_ENV} cannot be attached to an explicit \
                 provider selection; set `reasoning_effort_levels` on that provider \
                 in config.toml instead"
            ));
        }
        if thinking_off_style.is_some() {
            return Err(format!(
                "{THINKING_OFF_STYLE_ENV} cannot be attached to an explicit \
                 provider selection; set `thinking_off` on that provider in \
                 config.toml instead"
            ));
        }
        // Same rule for the JSON object's provider fields; intent-only
        // objects are fine, they ride the session.
        if let Some(config) = &thinking_config
            && !config.provider_overrides().is_empty()
        {
            return Err(format!(
                "{THINKING_CONFIG_ENV} describes a provider's thinking behaviour and cannot be \
                 attached to an explicit provider selection; set the fields on that provider in \
                 config.toml instead"
            ));
        }
        // The group is unused; §5.2 forbids failing a valid CLI config on
        // unadopted env values.
        return Ok(Vec::new());
    }
    let has_existing = |key: &str| existing.iter().any(|(other, _)| other == key);
    if has_existing("model_provider") {
        // An explicit -c provider selection is treated like a typed one.
        // Selecting the reserved id uses the full group (below); anything
        // else makes it irrelevant — except the declared tiers, which still
        // describe the provider that was selected.
        let selected = existing
            .iter()
            .rev()
            .find(|(key, _)| key == "model_provider")
            .and_then(|(_, value)| value.as_str())
            .unwrap_or_default();
        if selected != NUWAX_ENV_PROVIDER_ID {
            let mut seeds =
                reasoning_effort_levels_seeds(reasoning_effort_levels.as_deref(), existing)?;
            seeds.extend(thinking_off_style_seeds(
                thinking_off_style.as_deref(),
                existing,
            )?);
            if let Some(config) = &thinking_config {
                seeds.extend(thinking_config_seeds(config, existing)?);
            }
            return Ok(seeds);
        }
    }
    // Do not validate an environment model that an explicit selection replaces.
    let model = if cli_model.is_some() || has_existing("model") {
        None
    } else {
        unicode(input.model.as_deref(), MODEL_ENV)?
    };
    let base_url = unicode(input.base_url.as_deref(), BASE_URL_ENV)?;
    let wire_api = unicode(input.wire_api.as_deref(), WIRE_API_ENV)?;
    let api_key = unicode(input.api_key.as_deref(), API_KEY_ENV)?;

    let group_set = [base_url, wire_api, api_key];
    let set_count = group_set.iter().filter(|value| value.is_some()).count();
    if set_count == 0 {
        // `MAX_OUTPUT_TOKENS_ENV` is absent on purpose (2026-11-23): the cap
        // now seeds the global `model_max_output_tokens` key instead
        // (`codex_utils_cli::config_override`), so it applies to whichever
        // provider is selected and no longer needs this group to be complete.
        let orphaned = [
            input
                .request_max_retries
                .is_some()
                .then_some(REQUEST_MAX_RETRIES_ENV),
            input
                .stream_max_retries
                .is_some()
                .then_some(STREAM_MAX_RETRIES_ENV),
            input
                .stream_idle_timeout_ms
                .is_some()
                .then_some(STREAM_IDLE_TIMEOUT_MS_ENV),
            input.bridge.is_some().then_some(BRIDGE_ENV),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        if !orphaned.is_empty() {
            return Err(format!(
                "{} requires the complete NUWAX temporary provider group; \
                 set NUWAX_BASE_URL, NUWAX_WIRE_API and NUWAX_API_KEY together",
                orphaned.join(", ")
            ));
        }
        // Group inactive: NUWAX_MODEL may still select an existing
        // provider's model, at env precedence (below explicit -c and the
        // typed CLI flag). A declared tier list is independent of the group
        // and applies to whichever provider ends up selected.
        let mut seeds = seed_model_only(model)?;
        seeds.extend(reasoning_effort_levels_seeds(
            reasoning_effort_levels.as_deref(),
            existing,
        )?);
        seeds.extend(thinking_off_style_seeds(
            thinking_off_style.as_deref(),
            existing,
        )?);
        if let Some(config) = &thinking_config {
            seeds.extend(thinking_config_seeds(config, existing)?);
        }
        return Ok(seeds);
    }
    if set_count < 3 {
        let missing = [
            (BASE_URL_ENV, base_url.is_none()),
            (WIRE_API_ENV, wire_api.is_none()),
            (API_KEY_ENV, api_key.is_none()),
        ]
        .into_iter()
        .filter(|(_, missing)| *missing)
        .map(|(name, _)| name)
        .collect::<Vec<_>>()
        .join(", ");
        return Err(format!(
            "NUWAX temporary provider group is partially set (missing {missing}); \
             set NUWAX_BASE_URL, NUWAX_WIRE_API and NUWAX_API_KEY together, or unset them all"
        ));
    }
    // Group active: validate every adopted field. Errors carry field names
    // and expectations only.
    let base_url = require_non_blank(base_url, BASE_URL_ENV)?;
    validate_base_url(base_url)?;
    let wire_api = require_non_blank(wire_api, WIRE_API_ENV)?;
    if !matches!(wire_api, "responses" | "chat" | "anthropic") {
        return Err(format!(
            "Invalid {WIRE_API_ENV} value; expected one of responses, chat or anthropic"
        ));
    }
    require_non_blank(api_key, API_KEY_ENV)?;
    let bridge = match unicode(input.bridge.as_deref(), BRIDGE_ENV)? {
        Some(raw) => {
            let raw = require_non_blank(Some(raw), BRIDGE_ENV)?;
            if !matches!(raw, "rig" | "native" | "genai") {
                return Err(format!(
                    "Invalid {BRIDGE_ENV} value; expected one of rig, native or genai"
                ));
            }
            // `native` is a Responses-transport selection: on the Chat and
            // Anthropic wires the policy bridges regardless of the override,
            // so accepting it there would silently ignore the variable.
            if raw == "native" && wire_api != "responses" {
                return Err(format!(
                    "{BRIDGE_ENV} = \"native\" requires {WIRE_API_ENV} = \"responses\"; \
                     the chat and anthropic wires are only served by a model bridge"
                ));
            }
            Some(raw)
        }
        None => None,
    };
    let max_output_tokens = match unicode(
        input.max_output_tokens.as_deref(),
        MAX_OUTPUT_TOKENS_ENV,
    )? {
        Some(raw) => {
            let raw = require_non_blank(Some(raw), MAX_OUTPUT_TOKENS_ENV)?;
            let invalid = || {
                format!(
                    "Invalid {MAX_OUTPUT_TOKENS_ENV}: expected a positive integer token count within the i64 range"
                )
            };
            let parsed: i64 = raw.parse().map_err(|_| invalid())?;
            if parsed <= 0 {
                return Err(invalid());
            }
            Some(parsed)
        }
        None => None,
    };
    let request_max_retries = parse_retry_count(
        input.request_max_retries.as_deref(),
        REQUEST_MAX_RETRIES_ENV,
    )?;
    let stream_max_retries =
        parse_retry_count(input.stream_max_retries.as_deref(), STREAM_MAX_RETRIES_ENV)?;
    let stream_idle_timeout_ms = parse_idle_timeout(
        input.stream_idle_timeout_ms.as_deref(),
        STREAM_IDLE_TIMEOUT_MS_ENV,
    )?;
    let reserved_provider = format!("model_providers.{NUWAX_ENV_PROVIDER_ID}");
    let reserved_subkey_prefix = format!("{reserved_provider}.");
    if existing.iter().any(|(key, value)| {
        key == &reserved_provider
            || key.starts_with(&reserved_subkey_prefix)
            || (key == "model_providers" && value.get(NUWAX_ENV_PROVIDER_ID).is_some())
    }) {
        return Err(format!(
            "model_providers.{NUWAX_ENV_PROVIDER_ID} is a reserved id for the NUWAX \
             environment provider; remove the configured provider or unset the \
             NUWAX_* environment group"
        ));
    }
    let model = match model {
        Some(model) => Some(require_non_blank(Some(model), MODEL_ENV)?),
        None => None,
    };

    let mut seeds = Vec::new();
    let mut provider = Table::new();
    provider.insert("name".into(), Value::String("nuwax env provider".into()));
    provider.insert("base_url".into(), Value::String(base_url.to_string()));
    provider.insert("wire_api".into(), Value::String(wire_api.to_string()));
    // Credential by reference: the provider pipeline resolves (and fails
    // fast on) a missing env var at auth time; the key itself is never
    // copied into configuration.
    provider.insert("env_key".into(), Value::String(API_KEY_ENV.into()));
    if let Some(bridge) = bridge {
        provider.insert(
            "experimental_bridge".into(),
            Value::String(bridge.to_string()),
        );
    }
    if let Some(max_output_tokens) = max_output_tokens {
        provider.insert(
            "max_output_tokens".into(),
            Value::Integer(max_output_tokens),
        );
    }
    if let Some(request_max_retries) = request_max_retries {
        provider.insert(
            "request_max_retries".into(),
            Value::Integer(request_max_retries),
        );
    }
    if let Some(stream_max_retries) = stream_max_retries {
        provider.insert(
            "stream_max_retries".into(),
            Value::Integer(stream_max_retries),
        );
    }
    if let Some(stream_idle_timeout_ms) = stream_idle_timeout_ms {
        provider.insert(
            "stream_idle_timeout_ms".into(),
            Value::Integer(stream_idle_timeout_ms),
        );
    }
    if let Some(levels) = reasoning_effort_levels {
        provider.insert(
            "reasoning_effort_levels".into(),
            Value::Array(levels.into_iter().map(Value::String).collect()),
        );
    }
    if let Some(styles) = thinking_off_style {
        let mut map = Table::new();
        for (model, mechanism) in styles {
            map.insert(model, Value::String(mechanism));
        }
        provider.insert("thinking_off".into(), Value::Table(map));
    }
    if let Some(config) = &thinking_config {
        for (field, value) in config.provider_overrides() {
            let value = toml::Value::try_from(value)
                .map_err(|error| format!("{THINKING_CONFIG_ENV}.{field}: {error}"))?;
            provider.insert(field.into(), value);
        }
        // The wire and bridge this provider will have are known here, so the
        // provider-layer rule (`thinking_off` is Chat-only, the effort style
        // Anthropic-only) runs now and names the variable, instead of at the
        // first request or as a bare config error.
        // `to_string` on a toml Value is its debug form, not TOML; serialize
        // through a table so the provider layer parses real TOML.
        let probe: codex_model_provider_info::ModelProviderInfo = provider
            .clone()
            .try_into()
            .map_err(|error: toml::de::Error| format!("{THINKING_CONFIG_ENV}: {error}"))?;
        config.validate_against(&probe)?;
    }
    seeds.push((
        format!("model_providers.{NUWAX_ENV_PROVIDER_ID}"),
        Value::Table(provider),
    ));
    if !has_existing("model_provider") {
        seeds.push((
            "model_provider".into(),
            Value::String(NUWAX_ENV_PROVIDER_ID.into()),
        ));
    }
    // The group needs an explicit model (§5.1.1). The typed CLI flag and an
    // explicit -c both outrank the environment, so no model seed is needed
    // (and none may be added) when either already provides one.
    if !has_existing("model") && cli_model.is_none() {
        let model = model.ok_or_else(|| {
            format!(
                "NUWAX temporary provider requires a model; set {MODEL_ENV} or pass an \
                 explicit --model"
            )
        })?;
        seeds.push(("model".into(), Value::String(model.to_string())));
    }
    Ok(seeds)
}

fn seed_model_only(model: Option<&str>) -> Result<Vec<(String, Value)>, String> {
    let Some(model) = model else {
        return Ok(Vec::new());
    };
    let model = require_non_blank(Some(model), MODEL_ENV)?;
    Ok(vec![("model".into(), Value::String(model.to_string()))])
}

/// Parses `{ "<model>": "<mechanism>" }` into pairs, in document order. Only
/// the shape is checked here: non-empty ids without surrounding blanks and a
/// non-empty mechanism word. Which mechanisms exist is the engine's to answer
/// at provider construction, where an unknown one is refused by name.
fn parse_thinking_off_style(
    value: Option<&std::ffi::OsStr>,
    env_name: &str,
) -> Result<Option<Vec<(String, String)>>, String> {
    let Some(raw) = unicode(value, env_name)? else {
        return Ok(None);
    };
    let invalid = |detail: &str| {
        format!(
            "Invalid {env_name}: {detail}; expected a JSON object such as \
             {{\"<model>\":\"chat_template_kwargs\"}} or {{\"<model>\":\"none\"}}"
        )
    };
    let trimmed = require_non_blank(Some(raw.trim()), env_name)?.trim();
    let parsed: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|error| invalid(&format!("not valid JSON ({error})")))?;
    let map = match parsed {
        serde_json::Value::Object(map) => map,
        _ => {
            return Err(invalid(
                "expected a JSON object mapping model ids to mechanisms",
            ));
        }
    };
    if map.is_empty() {
        return Err(invalid("expected at least one model"));
    }
    let mut styles = Vec::with_capacity(map.len());
    for (model, mechanism) in map {
        if model.trim().is_empty() || model != model.trim() {
            return Err(invalid(
                "model ids must be non-empty and have no surrounding whitespace",
            ));
        }
        let mechanism = match mechanism {
            serde_json::Value::String(mechanism) => mechanism,
            _ => {
                return Err(invalid(&format!(
                    "mechanism for `{model}` must be a string"
                )));
            }
        };
        // Validate against the engine's own vocabulary so a typo fails here,
        // naming the variable, instead of at the provider parse later.
        if let Err(detail) = mechanism.parse::<codex_client::ThinkingOff>() {
            return Err(invalid(&format!("mechanism for `{model}`: {detail}")));
        }
        styles.push((model, mechanism));
    }
    Ok(Some(styles))
}

/// Seeds the off-style map onto the provider `-c` selected, addressed by its
/// config key. Same attachment rule as the tier list: an explicit `-c` map on
/// the same provider wins; no provider to attach to is an error. A built-in
/// provider id is refused: the loader rebuilds those from their built-in
/// definition and drops fields they do not support, so the map would silently
/// never apply.
fn thinking_off_style_seeds(
    styles: Option<&[(String, String)]>,
    existing: &[(String, Value)],
) -> Result<Vec<(String, Value)>, String> {
    let Some(styles) = styles else {
        return Ok(Vec::new());
    };
    let provider = existing
        .iter()
        .rev()
        .find(|(key, _)| key == "model_provider")
        .and_then(|(_, value)| value.as_str())
        .map(str::to_owned)
        .or_else(|| {
            existing.iter().rev().find_map(|(key, value)| {
                key.strip_prefix("model_providers.")
                    .filter(|_| value.get("base_url").is_some())
                    .map(str::to_owned)
            })
        });
    let Some(provider) = provider else {
        return Err(format!(
            "{THINKING_OFF_STYLE_ENV} names off styles but no provider was selected \
             here; pass `-c model_provider=<id>` for the provider it describes, or set \
             `thinking_off` on that provider in config.toml"
        ));
    };
    if BUILT_IN_PROVIDER_IDS.contains(&provider.as_str()) {
        return Err(format!(
            "{THINKING_OFF_STYLE_ENV} cannot be attached to the built-in provider \
             `{provider}`: the loader rebuilds built-in providers from their own \
             definition and would drop the field. Declare a custom provider and select \
             it with `-c model_provider=<id>`"
        ));
    }
    if existing
        .iter()
        .any(|(key, _)| key == &format!("model_providers.{provider}.thinking_off"))
    {
        return Ok(Vec::new());
    }
    let mut map = Table::new();
    for (model, mechanism) in styles {
        map.insert(model.clone(), Value::String(mechanism.clone()));
    }
    Ok(vec![(
        format!("model_providers.{provider}.thinking_off"),
        Value::Table(map),
    )])
}

/// Seeds the declared tier list onto the provider `-c` selected, addressed by
/// its config key so the loader merges it. An explicit `-c` list on the same
/// provider wins, so an unused value never overrides configuration.
///
/// A list with no provider to attach to is an error, not a no-op: the only way
/// to reach that is a provider chosen by `config.toml`, which this layer has
/// not read yet, and dropping the value would leave the operator believing the
/// tiers are checked when nothing checks them.
fn reasoning_effort_levels_seeds(
    levels: Option<&[String]>,
    existing: &[(String, Value)],
) -> Result<Vec<(String, Value)>, String> {
    let Some(levels) = levels else {
        return Ok(Vec::new());
    };
    let provider = existing
        .iter()
        .rev()
        .find(|(key, _)| key == "model_provider")
        .and_then(|(_, value)| value.as_str())
        .map(str::to_owned)
        .or_else(|| {
            existing.iter().rev().find_map(|(key, value)| {
                key.strip_prefix("model_providers.")
                    .filter(|_| value.get("base_url").is_some())
                    .map(str::to_owned)
            })
        });
    let Some(provider) = provider else {
        return Err(format!(
            "{REASONING_EFFORT_LEVELS_ENV} names effort tiers but no provider was \
             selected here; pass `-c model_provider=<id>` for the provider it \
             describes, or set `reasoning_effort_levels` on that provider in \
             config.toml"
        ));
    };
    if existing
        .iter()
        .any(|(key, _)| key == &format!("model_providers.{provider}.reasoning_effort_levels"))
    {
        return Ok(Vec::new());
    }
    Ok(vec![(
        format!("model_providers.{provider}.reasoning_effort_levels"),
        Value::Array(levels.iter().cloned().map(Value::String).collect()),
    )])
}

/// The comma-separated tier list, normalized to lower case with blanks and
/// repeats dropped, so a trailing comma is harmless.
///
/// Which words *are* tiers is rig's to answer, not ours to keep a copy of: the
/// bridge reads each one through rig's own `Effort` deserializer and refuses a
/// word rig does not spell before a request is built
/// (`codex-rust-rig-bridge::reasoning_effort`). Only the shape is checked
/// here, where the value is read. An empty list is refused rather than passed
/// on, because it would mean "takes no effort tier at all" — the opposite of
/// leaving the variable unset, which keeps the wire permissive.
fn parse_effort_levels(
    value: Option<&std::ffi::OsStr>,
    name: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(raw) = unicode(value, name)? else {
        return Ok(None);
    };
    let raw = require_non_blank(Some(raw), name)?;
    let mut levels = Vec::new();
    for token in raw.split(',') {
        let normalized = token.trim().to_ascii_lowercase();
        if !normalized.is_empty() && !levels.contains(&normalized) {
            levels.push(normalized);
        }
    }
    if levels.is_empty() {
        return Err(format!(
            "Invalid {name}: expected a comma-separated list of effort tiers, such as `low,high,max`"
        ));
    }
    Ok(Some(levels))
}

/// Converts one variable to `&str`, mapping non-Unicode to an error that
/// names the variable (never the value).
fn unicode<'a>(value: Option<&'a std::ffi::OsStr>, name: &str) -> Result<Option<&'a str>, String> {
    value
        .map(|value| {
            value
                .to_str()
                .ok_or_else(|| format!("Invalid {name}: expected Unicode text"))
        })
        .transpose()
}

/// Retry counts: non-negative integers where zero (send exactly once) is a
/// legal, meaningful configuration. Errors name the variable, never the value.
fn parse_retry_count(value: Option<&std::ffi::OsStr>, name: &str) -> Result<Option<i64>, String> {
    let Some(raw) = unicode(value, name)? else {
        return Ok(None);
    };
    let raw = require_non_blank(Some(raw), name)?;
    let parsed: i64 = raw.parse().map_err(|_| {
        format!("Invalid {name}: expected a retry count of 0 or more within the i64 range")
    })?;
    if parsed < 0 {
        return Err(format!(
            "Invalid {name}: expected a retry count of 0 or more within the i64 range"
        ));
    }
    Ok(Some(parsed))
}

/// Idle timeout: a positive millisecond count.
fn parse_idle_timeout(value: Option<&std::ffi::OsStr>, name: &str) -> Result<Option<i64>, String> {
    let Some(raw) = unicode(value, name)? else {
        return Ok(None);
    };
    let raw = require_non_blank(Some(raw), name)?;
    let parsed: i64 = raw.parse().map_err(|_| {
        format!("Invalid {name}: expected a positive millisecond count within the i64 range")
    })?;
    if parsed <= 0 {
        return Err(format!(
            "Invalid {name}: expected a positive millisecond count within the i64 range"
        ));
    }
    Ok(Some(parsed))
}

/// Blank values are indistinguishable from unset intent; reject them loudly.
fn require_non_blank<'a>(value: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    let value = value.unwrap_or_default().trim();
    if value.is_empty() {
        return Err(format!(
            "Invalid {name} value: expected non-blank text (the variable is set)"
        ));
    }
    Ok(value)
}

/// Absolute HTTP/HTTPS URL with a host and no credentials; anything else
/// fails the group before a request is ever built. Parsed with the standard
/// URL type so hostless authorities, invalid ports and malformed IPv6 are
/// rejected by the parser, and credentials in the userinfo never reach an
/// endpoint. No URL-based protocol inference — the wire comes from
/// `NUWAX_WIRE_API` alone.
fn validate_base_url(base_url: &str) -> Result<(), String> {
    let invalid = || {
        format!(
            "Invalid {BASE_URL_ENV} value: expected an absolute http:// or https:// URL \
             with a host and without credentials"
        )
    };
    let url = url::Url::parse(base_url).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err(invalid());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
#[path = "nuwax_env_tests.rs"]
mod tests;

/// Parses `NUWAX_THINKING_CONFIG`. A non-Unicode value or invalid JSON fails
/// naming the variable; the message already carries the field path.
fn parse_thinking_config(
    raw: Option<&OsStr>,
) -> Result<Option<codex_model_provider_info::ThinkingConfig>, String> {
    let Some(raw) = unicode(raw, THINKING_CONFIG_ENV)? else {
        return Ok(None);
    };
    codex_model_provider_info::parse_thinking_config(&raw).map(Some)
}

/// Merges the single-purpose variables with the JSON object, field by field.
///
/// Both describe the same provider fields, so the merge compares after
/// parsing: the same value twice is one setting; two different values name
/// the JSON path and the variable. A field set by only one side is taken from
/// that side. The returned levels/styles are what the single-purpose seeding
/// below applies, so a field present in the JSON is *removed* from them to
/// keep exactly one seed per field.
fn merge_thinking_sources(
    levels: Option<Vec<String>>,
    off_style: Option<Vec<(String, String)>>,
    config: Option<codex_model_provider_info::ThinkingConfig>,
) -> Result<
    (
        Option<Vec<String>>,
        Option<Vec<(String, String)>>,
        Option<codex_model_provider_info::ThinkingConfig>,
    ),
    String,
> {
    let Some(config) = config else {
        return Ok((levels, off_style, None));
    };
    if let (Some(from_var), Some(from_json)) = (&levels, &config.reasoning_effort_levels) {
        let same =
            from_var.len() == from_json.len() && from_var.iter().all(|w| from_json.contains(w));
        if !same {
            return Err(format!(
                "{REASONING_EFFORT_LEVELS_ENV} ({}) and {THINKING_CONFIG_ENV}.reasoning_effort_levels \
                 ({}) disagree; unset one of them",
                from_var.join(","),
                from_json.join(",")
            ));
        }
    }
    if let (Some(from_var), Some(from_json)) = (&off_style, &config.thinking_off) {
        let json: std::collections::BTreeMap<String, String> = from_var.iter().cloned().collect();
        if json != *from_json {
            return Err(format!(
                "{THINKING_OFF_STYLE_ENV} ({}) and {THINKING_CONFIG_ENV}.thinking_off ({}) \
                 disagree; unset one of them",
                serde_json::to_string(&json).unwrap_or_default(),
                serde_json::to_string(from_json).unwrap_or_default()
            ));
        }
    }
    // A field the JSON carries is seeded from the JSON alone.
    let levels = if config.reasoning_effort_levels.is_some() {
        None
    } else {
        levels
    };
    let off_style = if config.thinking_off.is_some() {
        None
    } else {
        off_style
    };
    Ok((levels, off_style, Some(config)))
}

/// Seeds the JSON object's provider fields onto the provider the session
/// selected, addressed by config key so the loader merges them. The same
/// attachment rule as the single-purpose variables: an explicit `-c` field on
/// the same provider wins; no provider to attach to is an error naming the
/// variable; a built-in provider id is refused because the loader rebuilds
/// those and would drop the fields.
fn thinking_config_seeds(
    config: &codex_model_provider_info::ThinkingConfig,
    existing: &[(String, Value)],
) -> Result<Vec<(String, Value)>, String> {
    let name = THINKING_CONFIG_ENV;
    if config.provider_overrides().is_empty() {
        return Ok(Vec::new());
    }
    let provider = existing
        .iter()
        .rev()
        .find(|(key, _)| key == "model_provider")
        .and_then(|(_, value)| value.as_str())
        .map(str::to_owned)
        .or_else(|| {
            existing.iter().rev().find_map(|(key, value)| {
                key.strip_prefix("model_providers.")
                    .filter(|_| value.get("base_url").is_some())
                    .map(str::to_owned)
            })
        });
    let Some(provider) = provider else {
        return Err(format!(
            "{name} describes a provider's thinking behaviour but no provider was selected here; \
             pass `-c model_provider=<id>` for the provider it describes, or set the fields on \
             that provider in config.toml"
        ));
    };
    if BUILT_IN_PROVIDER_IDS.contains(&provider.as_str()) {
        return Err(format!(
            "{name} cannot be attached to the built-in provider `{provider}`: the loader \
             rebuilds built-in providers from their own definition and would drop the fields. \
             Declare a custom provider and select it with `-c model_provider=<id>`"
        ));
    }
    // The provider's wire and bridge are known when it was declared with `-c`
    // (a config.toml provider is validated at load, naming the field). Run the
    // provider-layer rule here too so a wire mismatch names the variable.
    if let Some((_, declared)) = existing
        .iter()
        .rev()
        .find(|(key, _)| key == &format!("model_providers.{provider}"))
        && let Some(table) = declared.as_table()
        && table.get("wire_api").is_some()
    {
        let mut probe = table.clone();
        for (field, value) in config.provider_overrides() {
            let value =
                toml::Value::try_from(value).map_err(|error| format!("{name}.{field}: {error}"))?;
            probe.insert(field.into(), value);
        }
        let probe: codex_model_provider_info::ModelProviderInfo = probe
            .try_into()
            .map_err(|error: toml::de::Error| format!("{name}: {error}"))?;
        config.validate_against(&probe)?;
    }
    let has = |field: &str| {
        existing
            .iter()
            .any(|(key, _)| key == &format!("model_providers.{provider}.{field}"))
    };
    config
        .provider_overrides()
        .into_iter()
        .filter(|(field, _)| !has(field))
        .map(|(field, value)| {
            let value =
                toml::Value::try_from(value).map_err(|error| format!("{name}.{field}: {error}"))?;
            Ok((format!("model_providers.{provider}.{field}"), value))
        })
        .collect()
}
