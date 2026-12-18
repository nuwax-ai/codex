//! Support for `-c key=value` overrides shared across Codex CLI tools.
//!
//! This module provides a [`CliConfigOverrides`] struct that can be embedded
//! into a `clap`-derived CLI struct using `#[clap(flatten)]`. Each occurrence
//! of `-c key=value` (or `--config key=value`) will be collected as a raw
//! string. Helper methods are provided to convert the raw strings into
//! key/value pairs as well as to apply them onto a mutable
//! `serde_json::Value` representing the configuration tree.

use clap::ArgAction;
use clap::Parser;
use serde::de::Error as SerdeError;
use std::ffi::OsStr;
use std::ffi::OsString;
use toml::Value;

/// CLI option that captures arbitrary configuration overrides specified as
/// `-c key=value`. It intentionally keeps both halves **unparsed** so that the
/// calling code can decide how to interpret the right-hand side.
#[derive(Parser, Debug, Default, Clone)]
pub struct CliConfigOverrides {
    /// Override a configuration value that would otherwise be loaded from
    /// `~/.codex/config.toml`. Use a dotted path (`foo.bar.baz`) to override
    /// nested values. The `value` portion is parsed as TOML. If it fails to
    /// parse as TOML, the raw string is used as a literal.
    ///
    /// Examples:
    ///   - `-c model="o3"`
    ///   - `-c 'sandbox_permissions=["disk-full-read-access"]'`
    ///   - `-c shell_environment_policy.inherit=all`
    #[arg(
        short = 'c',
        long = "config",
        value_name = "key=value",
        action = ArgAction::Append,
        global = true,
    )]
    pub raw_overrides: Vec<String>,
}

impl CliConfigOverrides {
    /// Prepend root-level config flags so they have lower precedence than
    /// command-specific flags parsed after a subcommand.
    pub fn prepend_root_overrides(&mut self, root_overrides: Self) {
        self.raw_overrides
            .splice(0..0, root_overrides.raw_overrides);
    }

    /// Parse the raw strings captured from the CLI into a list of `(path,
    /// value)` tuples where `value` is a `serde_json::Value`.
    pub fn parse_overrides(&self) -> Result<Vec<(String, Value)>, String> {
        let mut overrides: Vec<(String, Value)> = self
            .raw_overrides
            .iter()
            .map(|s| {
                // Only split on the *first* '=' so values are free to contain
                // the character.
                let mut parts = s.splitn(2, '=');
                let key = match parts.next() {
                    Some(k) => k.trim(),
                    None => return Err("Override missing key".to_string()),
                };
                let value_str = parts
                    .next()
                    .ok_or_else(|| format!("Invalid override (missing '='): {s}"))?
                    .trim();

                if key.is_empty() {
                    return Err(format!("Empty key in override: {s}"));
                }

                // Attempt to parse as TOML. If that fails, treat it as a raw
                // string. This allows convenient usage such as
                // `-c model=o3` without the quotes.
                let value: Value = match parse_toml_value(value_str) {
                    Ok(v) => v,
                    Err(_) => {
                        // Strip leading/trailing quotes if present
                        let trimmed = value_str.trim().trim_matches(|c| c == '"' || c == '\'');
                        Value::String(trimmed.to_string())
                    }
                };

                Ok((canonicalize_override_key(key), value))
            })
            .collect::<Result<Vec<_>, String>>()?;
        apply_env_effort_override(
            &mut overrides,
            resolve_seed_alias(NUWAX_MODEL_REASONING_EFFORT_ENV, MODEL_REASONING_EFFORT_ENV)?,
            read_thinking_config_intent()?,
            resolve_seed_alias(NUWAX_DISABLE_THINKING_ENV, DISABLE_THINKING_ENV)?,
        )?;
        apply_env_context_seeds(
            &mut overrides,
            resolve_seed_alias(NUWAX_MODEL_CONTEXT_WINDOW_ENV, MODEL_CONTEXT_WINDOW_ENV)?,
            resolve_seed_alias(
                NUWAX_AUTO_COMPACT_TOKEN_LIMIT_ENV,
                AUTO_COMPACT_TOKEN_LIMIT_ENV,
            )?,
            resolve_seed_alias(NUWAX_AUTO_COMPACT_RATIO_ENV, AUTO_COMPACT_RATIO_ENV)?,
        )?;
        seed_env_tool_search(
            &mut overrides,
            resolve_seed_alias(NUWAX_TOOL_SEARCH_ENV, TOOL_SEARCH_ENV)?,
        )?;
        seed_env_image_byte_budget(
            &mut overrides,
            resolve_seed_alias(NUWAX_IMAGE_MAX_BYTES_ENV, IMAGE_MAX_BYTES_ENV)?,
        )?;
        // Fork (nuwax-codex, 2026-11-23): the global output cap applies to
        // whichever provider is selected, so it seeds a config key instead of
        // only the NUWAX temporary provider group's own field.
        seed_env_max_output_tokens(
            &mut overrides,
            resolve_seed_alias(NUWAX_MAX_OUTPUT_TOKENS_ENV, MAX_OUTPUT_TOKENS_ENV)?,
        )?;
        seed_env_hook_trust_bypass(
            &mut overrides,
            resolve_seed_alias(NUWAX_BYPASS_HOOK_TRUST_ENV, BYPASS_HOOK_TRUST_ENV)?,
        )?;
        seed_env_update_plan(
            &mut overrides,
            (
                std::env::var_os(NUWAX_UPDATE_PLAN_ENV),
                NUWAX_UPDATE_PLAN_ENV,
            ),
        )?;
        seed_env_output_continuation(
            &mut overrides,
            (
                std::env::var_os(NUWAX_OUTPUT_CONTINUATION_ENV),
                NUWAX_OUTPUT_CONTINUATION_ENV,
            ),
        )?;
        Ok(overrides)
    }
}

/// Fork (nuwax-codex): every user-facing CODEX_* seed also accepts a
/// NUWAX_-prefixed alias. `NUWAX_*` wins; both set to the same value is
/// fine; both set with differing values errors naming both variables (see
/// `codex_utils_home_dir::env_alias`). Returns the winning value plus the
/// variable name that provided it, so seed validation errors name the
/// variable the user actually set.
fn resolve_seed_alias(
    nuwax_name: &'static str,
    codex_name: &'static str,
) -> Result<(Option<OsString>, &'static str), String> {
    match codex_utils_home_dir::env_alias::resolve_env_alias(nuwax_name, codex_name)? {
        Some((value, from_nuwax)) => Ok((
            Some(value),
            if from_nuwax { nuwax_name } else { codex_name },
        )),
        None => Ok((None, codex_name)),
    }
}

/// Fork: `CODEX_MODEL_REASONING_EFFORT` (alias `NUWAX_MODEL_REASONING_EFFORT`)
/// seeds `model_reasoning_effort` at a precedence between config.toml and an
/// explicit `-c` override. Values are validated against the canonical effort
/// levels — an unknown value errors here instead of silently becoming a
/// Custom effort that some wires drop.
const MODEL_REASONING_EFFORT_ENV: &str = "CODEX_MODEL_REASONING_EFFORT";
const NUWAX_MODEL_REASONING_EFFORT_ENV: &str = "NUWAX_MODEL_REASONING_EFFORT";

/// Fork (nuwax-codex, 2026-12-14): `NUWAX_DISABLE_THINKING` (alias
/// `CODEX_DISABLE_THINKING`) turns thinking off for the whole run. It is the
/// one-line form of `NUWAX_THINKING_CONFIG.force_off = true`: the off intent
/// is locked, so nothing in the run — `/model`, a collaboration mode, an
/// in-turn settings update, a sub-agent — turns thinking back on. How the off
/// reaches the wire is decided per request in the bridge: a declared spelling
/// is sent, any other model gets no reasoning parameter and a notice, so a
/// self-hosted gateway never sees a parameter it might reject (FORK.md §5.6).
///
/// `true`/`1`/`yes`/`on` switch it on and `false`/`0`/`no`/`off` leave it off,
/// case-insensitive — the words the ACP adapter reads. Anything else is a
/// startup error naming the variable: a misspelling must not read as "off".
/// `false` is not a statement — it neither pins nor cancels a `force_off` from
/// the JSON object.
const DISABLE_THINKING_ENV: &str = "CODEX_DISABLE_THINKING";
const NUWAX_DISABLE_THINKING_ENV: &str = "NUWAX_DISABLE_THINKING";
const FORCE_OFF_CONFIG_KEY: &str = "model_reasoning_force_off";

/// Fork: `CODEX_MODEL_CONTEXT_WINDOW` seeds `model_context_window`,
/// `CODEX_AUTO_COMPACT_TOKEN_LIMIT` seeds `model_auto_compact_token_limit`,
/// and `CODEX_AUTO_COMPACT_RATIO` seeds `model_auto_compact_ratio` — each at
/// a precedence between config.toml and an explicit `-c` override. Container
/// deployments set these instead of baking vendor-specific token counts into
/// config files.
const MODEL_CONTEXT_WINDOW_ENV: &str = "CODEX_MODEL_CONTEXT_WINDOW";
const AUTO_COMPACT_TOKEN_LIMIT_ENV: &str = "CODEX_AUTO_COMPACT_TOKEN_LIMIT";
const AUTO_COMPACT_RATIO_ENV: &str = "CODEX_AUTO_COMPACT_RATIO";
const NUWAX_MODEL_CONTEXT_WINDOW_ENV: &str = "NUWAX_MODEL_CONTEXT_WINDOW";
const NUWAX_AUTO_COMPACT_TOKEN_LIMIT_ENV: &str = "NUWAX_AUTO_COMPACT_TOKEN_LIMIT";
const NUWAX_AUTO_COMPACT_RATIO_ENV: &str = "NUWAX_AUTO_COMPACT_RATIO";

/// Fork: `CODEX_TOOL_SEARCH=false` seeds `tools.tool_search`, forcing MCP
/// tools to be advertised directly instead of deferred behind `tool_search`
/// (see FORK.md §7.1). Same precedence as the other seeds: explicit `-c`
/// wins, config.toml loses; anything other than `true`/`false`
/// (case-insensitive) errors here instead of silently half-applying.
/// Fork: `CODEX_MAX_OUTPUT_TOKENS` (alias `NUWAX_MAX_OUTPUT_TOKENS`) seeds
/// `model_max_output_tokens`, the deployment-wide output cap applied to
/// whichever provider is selected. A provider that declares its own
/// `max_output_tokens` keeps it; a model-catalog output limit is used only
/// when neither is set. Same precedence as every other seed: an explicit `-c`
/// wins, config.toml loses.
const MAX_OUTPUT_TOKENS_ENV: &str = "CODEX_MAX_OUTPUT_TOKENS";
const NUWAX_MAX_OUTPUT_TOKENS_ENV: &str = "NUWAX_MAX_OUTPUT_TOKENS";
const MAX_OUTPUT_TOKENS_CONFIG_KEY: &str = "model_max_output_tokens";

const TOOL_SEARCH_ENV: &str = "CODEX_TOOL_SEARCH";
const NUWAX_TOOL_SEARCH_ENV: &str = "NUWAX_TOOL_SEARCH";
const TOOL_SEARCH_CONFIG_KEY: &str = "tools.tool_search";

/// Fork: `CODEX_IMAGE_MAX_BYTES` (alias `NUWAX_IMAGE_MAX_BYTES`) seeds
/// `image_byte_budget_bytes`, the per-image encoded byte budget applied when
/// images enter history (FORK.md §5.5). Zero disables the re-encoding; a
/// negative or non-integer value errors instead of silently disabling.
/// Fork: `CODEX_BYPASS_HOOK_TRUST` (alias `NUWAX_BYPASS_HOOK_TRUST`) seeds
/// `bypass_hook_trust`, letting enabled hooks run without persisted hook
/// trust. Default off. This grants command execution, so it is never implied:
/// an app-server host (ACP, containers) that has no TUI review step sets it
/// explicitly. Same precedence as every other seed: an explicit `-c` wins,
/// config.toml loses.
const BYPASS_HOOK_TRUST_ENV: &str = "CODEX_BYPASS_HOOK_TRUST";
const NUWAX_BYPASS_HOOK_TRUST_ENV: &str = "NUWAX_BYPASS_HOOK_TRUST";
const BYPASS_HOOK_TRUST_CONFIG_KEY: &str = "bypass_hook_trust";

const IMAGE_MAX_BYTES_ENV: &str = "CODEX_IMAGE_MAX_BYTES";
const NUWAX_IMAGE_MAX_BYTES_ENV: &str = "NUWAX_IMAGE_MAX_BYTES";
const IMAGE_BYTE_BUDGET_CONFIG_KEY: &str = "image_byte_budget_bytes";

fn apply_env_context_seeds(
    overrides: &mut Vec<(String, Value)>,
    context_window: (Option<OsString>, &'static str),
    token_limit: (Option<OsString>, &'static str),
    ratio: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (value, env_name) = context_window;
    seed_env_integer(
        overrides,
        env_name,
        "model_context_window",
        value.as_deref(),
    )?;
    let (value, env_name) = token_limit;
    seed_env_integer(
        overrides,
        env_name,
        "model_auto_compact_token_limit",
        value.as_deref(),
    )?;
    let (value, env_name) = ratio;
    seed_env_ratio(
        overrides,
        env_name,
        "model_auto_compact_ratio",
        value.as_deref(),
    )?;
    Ok(())
}

fn seed_env_tool_search(
    overrides: &mut Vec<(String, Value)>,
    seed: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (value, env_name) = seed;
    let Some(raw) = env_override_text(
        overrides,
        TOOL_SEARCH_CONFIG_KEY,
        env_name,
        value.as_deref(),
    )?
    else {
        return Ok(());
    };
    let canonical = raw.to_ascii_lowercase();
    let parsed = match canonical.as_str() {
        "true" => true,
        "false" => false,
        _ => {
            return Err(format!(
                "Invalid {env_name} value {raw:?}; expected true or false"
            ));
        }
    };
    overrides.push((TOOL_SEARCH_CONFIG_KEY.into(), Value::Boolean(parsed)));
    Ok(())
}

/// Fork (nuwax-codex, 2026-11-27): `NUWAX_UPDATE_PLAN` seeds the
/// `update_plan` checklist tool. Upstream turned the tool opt-in in 0.152.0
/// (openai/codex#41744), so its default stays off; this variable lets a
/// deployment turn it on for every session without editing `config.toml`, and
/// `false` turns it off even when the config file enables it. There is no
/// `CODEX_*` spelling to stay compatible with — upstream never had the
/// variable — so `NUWAX_` is the only name.
const NUWAX_UPDATE_PLAN_ENV: &str = "NUWAX_UPDATE_PLAN";
const UPDATE_PLAN_CONFIG_KEY: &str = "tools.update_plan.enabled";

fn seed_env_update_plan(
    overrides: &mut Vec<(String, Value)>,
    seed: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (value, env_name) = seed;
    let Some(raw) = env_override_text(
        overrides,
        UPDATE_PLAN_CONFIG_KEY,
        env_name,
        value.as_deref(),
    )?
    else {
        return Ok(());
    };
    let canonical = raw.to_ascii_lowercase();
    let parsed = match canonical.as_str() {
        "true" => true,
        "false" => false,
        _ => {
            return Err(format!(
                "Invalid {env_name} value {raw:?}; expected true or false"
            ));
        }
    };
    overrides.push((UPDATE_PLAN_CONFIG_KEY.into(), Value::Boolean(parsed)));
    Ok(())
}

/// Fork (nuwax-codex, 2026-12-18): `NUWAX_OUTPUT_CONTINUATION` seeds the
/// `output_continuation` feature (see FORK.md §7.x): when a sampling is cut by
/// the output cap while streaming plain text, continue the same turn with a
/// transient instruction instead of failing it. Default off — each
/// continuation is another paid sample (at most 2 per turn) — which also
/// matches nuwaxcode, whose text cut simply ends the step. `true` turns it on
/// without editing `config.toml`; `false` turns it off even when the config
/// file enables it. Upstream never had the variable, so `NUWAX_` is the only
/// name.
const NUWAX_OUTPUT_CONTINUATION_ENV: &str = "NUWAX_OUTPUT_CONTINUATION";
const OUTPUT_CONTINUATION_CONFIG_KEY: &str = "features.output_continuation";

fn seed_env_output_continuation(
    overrides: &mut Vec<(String, Value)>,
    seed: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (value, env_name) = seed;
    let Some(raw) = env_override_text(
        overrides,
        OUTPUT_CONTINUATION_CONFIG_KEY,
        env_name,
        value.as_deref(),
    )?
    else {
        return Ok(());
    };
    let parsed = match raw.to_ascii_lowercase().as_str() {
        "true" => true,
        "false" => false,
        _ => {
            return Err(format!(
                "Invalid {env_name} value {raw:?}; expected true or false"
            ));
        }
    };
    overrides.push((
        OUTPUT_CONTINUATION_CONFIG_KEY.into(),
        Value::Boolean(parsed),
    ));
    Ok(())
}

/// Fork: seeds `bypass_hook_trust` from the environment. Only `true`/`false`
/// (case-insensitive) are accepted; anything else errors naming the variable
/// instead of half-applying a grant this powerful.
fn seed_env_hook_trust_bypass(
    overrides: &mut Vec<(String, Value)>,
    seed: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (value, env_name) = seed;
    let Some(raw) = env_override_text(
        overrides,
        BYPASS_HOOK_TRUST_CONFIG_KEY,
        env_name,
        value.as_deref(),
    )?
    else {
        return Ok(());
    };
    let parsed = match raw.to_ascii_lowercase().as_str() {
        "true" => true,
        "false" => false,
        _ => {
            return Err(format!(
                "Invalid {env_name} value {raw:?}; expected true or false"
            ));
        }
    };
    overrides.push((BYPASS_HOOK_TRUST_CONFIG_KEY.into(), Value::Boolean(parsed)));
    Ok(())
}

/// Shared preamble for one environment-seeded override: skips when an
/// explicit `-c` already set the key, and normalizes the raw value. `Ok(None)`
/// means "nothing to seed" (unset or blank).
fn env_override_text<'a>(
    overrides: &[(String, Value)],
    config_key: &str,
    env_name: &str,
    value: Option<&'a OsStr>,
) -> Result<Option<&'a str>, String> {
    if overrides.iter().any(|(key, _)| key == config_key) {
        // An explicit -c wins over the environment.
        return Ok(None);
    }
    env_text(env_name, value)
}

/// The normalized text of one environment value, without the `-c` check:
/// `Ok(None)` for unset or blank; a value that is not Unicode is an error
/// naming the variable.
fn env_text<'a>(env_name: &str, value: Option<&'a OsStr>) -> Result<Option<&'a str>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let raw = value
        .to_str()
        .ok_or_else(|| format!("Invalid {env_name}: expected Unicode text"))?
        .trim();
    Ok((!raw.is_empty()).then_some(raw))
}

fn seed_env_integer(
    overrides: &mut Vec<(String, Value)>,
    env_name: &str,
    config_key: &str,
    value: Option<&OsStr>,
) -> Result<(), String> {
    let Some(raw) = env_override_text(overrides, config_key, env_name, value)? else {
        return Ok(());
    };
    let invalid =
        || format!("Invalid {env_name} value {raw:?}; expected a positive integer token count");
    let parsed: i64 = raw.parse().map_err(|_| invalid())?;
    if parsed <= 0 {
        return Err(invalid());
    }
    overrides.push((config_key.into(), Value::Integer(parsed)));
    Ok(())
}

/// Fork: seeds the deployment-wide output cap (`model_max_output_tokens`)
/// from `CODEX_MAX_OUTPUT_TOKENS` / `NUWAX_MAX_OUTPUT_TOKENS`.
fn seed_env_max_output_tokens(
    overrides: &mut Vec<(String, Value)>,
    seed: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (value, env_name) = seed;
    seed_env_integer(
        overrides,
        env_name,
        MAX_OUTPUT_TOKENS_CONFIG_KEY,
        value.as_deref(),
    )
}

fn seed_env_image_byte_budget(
    overrides: &mut Vec<(String, Value)>,
    seed: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (value, env_name) = seed;
    let Some(raw) = env_override_text(
        overrides,
        IMAGE_BYTE_BUDGET_CONFIG_KEY,
        env_name,
        value.as_deref(),
    )?
    else {
        return Ok(());
    };
    let invalid =
        || format!("Invalid {env_name} value {raw:?}; expected a non-negative integer byte count");
    let parsed: i64 = raw.parse().map_err(|_| invalid())?;
    if !(0..=512 * 1024 * 1024).contains(&parsed) {
        return Err(invalid());
    }
    overrides.push((IMAGE_BYTE_BUDGET_CONFIG_KEY.into(), Value::Integer(parsed)));
    Ok(())
}

fn seed_env_ratio(
    overrides: &mut Vec<(String, Value)>,
    env_name: &str,
    config_key: &str,
    value: Option<&OsStr>,
) -> Result<(), String> {
    let Some(raw) = env_override_text(overrides, config_key, env_name, value)? else {
        return Ok(());
    };
    let invalid = || format!("Invalid {env_name} value {raw:?}; expected a ratio within (0, 1]");
    let parsed: f64 = raw
        .parse()
        .map_err(|_| format!("Invalid {env_name} value {raw:?}; expected a ratio like 0.8"))?;
    if !(0.0..=1.0).contains(&parsed) || parsed == 0.0 {
        return Err(invalid());
    }
    overrides.push((config_key.into(), Value::Float(parsed)));
    Ok(())
}

fn apply_env_effort_override(
    overrides: &mut Vec<(String, Value)>,
    seed: (Option<OsString>, &'static str),
    thinking_config: Option<codex_model_provider_info::ThinkingConfig>,
    disable_seed: (Option<OsString>, &'static str),
) -> Result<(), String> {
    let (env_value, env_name) = seed;
    let (disable_value, disable_name) = disable_seed;
    // An explicit -c wins over every source, the lock included: nothing to
    // seed and nothing to validate.
    if overrides
        .iter()
        .any(|(key, _)| key == "model_reasoning_effort")
    {
        return Ok(());
    }
    let from_env: Option<String> = env_text(env_name, env_value.as_deref())?.map(str::to_owned);
    let disable = parse_disable_thinking(disable_name, disable_value.as_deref())?;
    // `NUWAX_THINKING_CONFIG` carries the same intent as the single-purpose
    // effort variable, plus `force_off`; `NUWAX_DISABLE_THINKING` is the same
    // lock from a third source. Merge per field: a pin wins over any effort, a
    // `default_effort` equal to the variable is one setting, and a conflict
    // names both. `vendor_default` clears the explicit tier, which here means
    // seeding nothing — a config.toml tier still wins, exactly as "no explicit
    // tier" did before this object existed.
    let intent = merge_effort_intent(
        from_env,
        env_name,
        thinking_config.as_ref(),
        disable,
        disable_name,
    )?;
    // Fork (2026-12-06): `force_off` is a lock the engine holds for the whole
    // run, not merely a startup effort — a later `/model` or collaboration-mode
    // change must not turn thinking back on. Seed both: the effort (so the
    // first turn is off) and the lock (so every later turn stays off).
    if intent.force_off {
        overrides.push((FORCE_OFF_CONFIG_KEY.to_owned(), Value::Boolean(true)));
    }
    let Some(text) = intent.effort else {
        return Ok(());
    };
    let canonical = text.to_ascii_lowercase();
    const VALID: [&str; 9] = [
        "none",
        "minimal",
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
    ];
    if !VALID.contains(&canonical.as_str()) {
        return Err(format!(
            "Invalid {env_name} value {text:?}; expected one of {}",
            VALID.join("/")
        ));
    }
    overrides.push(("model_reasoning_effort".into(), Value::String(canonical)));
    Ok(())
}

/// The JSON object's intent fields for the effort seed. Read from the process
/// environment here because this layer has no access to the group's input; the
/// group layer (`nuwax_env`) validates the same value again, so a non-Unicode
/// or malformed value fails there naming the variable — and here too, rather
/// than being silently treated as unset.
fn read_thinking_config_intent() -> Result<Option<codex_model_provider_info::ThinkingConfig>, String>
{
    let name = codex_model_provider_info::THINKING_CONFIG_ENV;
    let Some(raw) = std::env::var_os(name) else {
        return Ok(None);
    };
    let raw = raw
        .into_string()
        .map_err(|_| format!("Invalid {name}: expected Unicode text"))?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    codex_model_provider_info::parse_thinking_config(&raw).map(Some)
}

/// The session's reasoning intent after merging every source: the effort
/// word, and whether the run is pinned to off.
#[derive(Debug, Default, PartialEq, Eq)]
struct MergedIntent {
    effort: Option<String>,
    force_off: bool,
}

/// Merges the single-purpose effort variable, the JSON object's intent fields
/// (2026-12-06) and the `NUWAX_DISABLE_THINKING` switch (2026-12-14). A pin —
/// `force_off` from the object, or the switch — wins over any effort, and a
/// positive tier from another source against it is a conflict naming both.
/// `default_effort` equal to the variable is one setting; otherwise a
/// conflict names both. `vendor_default` means "no explicit tier", which seeds
/// nothing. The switch set to off is not a source.
///
/// This is the contract the ACP adapter implements too (`mergeThinkingSources`
/// in `fork-codex-acp-ts`); `tests/thinking_merge_cases.json` is loaded by both
/// sides and the two copies must stay identical.
fn merge_effort_intent(
    from_env: Option<String>,
    env_name: &str,
    config: Option<&codex_model_provider_info::ThinkingConfig>,
    disable: Option<bool>,
    disable_name: &str,
) -> Result<MergedIntent, String> {
    let json = codex_model_provider_info::THINKING_CONFIG_ENV;
    let no_config = codex_model_provider_info::ThinkingConfig::default();
    let config = config.unwrap_or(&no_config);
    let from_json = config.force_off == Some(true);
    // The object said `false` in so many words and the switch says on: two
    // explicit statements that disagree. (`None` is silence, not a `false`.)
    if config.force_off == Some(false) && disable == Some(true) {
        return Err(format!(
            "{disable_name} conflicts with {json}.force_off = false: the switch pins the whole \
             run to off while the object says this deployment does not pin it; unset one of them"
        ));
    }
    if from_json || disable == Some(true) {
        // Which source pins decides which one a conflict names.
        let pin = || {
            if from_json {
                format!("{json}.force_off = true")
            } else {
                disable_name.to_owned()
            }
        };
        if let Some(existing) = &from_env
            && !existing.eq_ignore_ascii_case("none")
        {
            return Err(format!(
                "{env_name} = `{existing}` conflicts with {}: the session is pinned to off; \
                 unset one of them",
                pin()
            ));
        }
        // The object's own contradictions with `force_off = true` are refused
        // by its parser; against the switch they meet here.
        if let Some(default) = config.default_effort.as_deref()
            && default != "none"
            && default != "vendor_default"
        {
            return Err(format!(
                "{} conflicts with {json}.default_effort = `{default}`: the session is pinned to \
                 off; unset one of them",
                pin()
            ));
        }
        if config.reasoning_can_disable == Some(false) {
            return Err(format!(
                "{} conflicts with {json}.reasoning_can_disable = false: the deployment cannot be \
                 turned off; unset one of them",
                pin()
            ));
        }
        return Ok(MergedIntent {
            effort: Some("none".to_owned()),
            force_off: true,
        });
    }
    let effort = match config.default_effort.as_deref() {
        Some("vendor_default") => from_env,
        Some(default) => match &from_env {
            Some(existing) if existing.eq_ignore_ascii_case(default) => from_env,
            Some(existing) => {
                return Err(format!(
                    "{env_name} = `{existing}` conflicts with {json}.default_effort = `{default}`; \
                     unset one of them"
                ));
            }
            None => Some(default.to_owned()),
        },
        None => from_env,
    };
    Ok(MergedIntent {
        effort,
        force_off: false,
    })
}

/// Parses `NUWAX_DISABLE_THINKING` / `CODEX_DISABLE_THINKING`. `Ok(None)` is
/// unset or blank; a value outside the two word lists is an error naming the
/// variable.
fn parse_disable_thinking(env_name: &str, value: Option<&OsStr>) -> Result<Option<bool>, String> {
    let Some(raw) = env_text(env_name, value)? else {
        return Ok(None);
    };
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(Some(true)),
        "false" | "0" | "no" | "off" => Ok(Some(false)),
        _ => Err(format!(
            "Invalid {env_name} value {raw:?}; expected true/1/yes/on or false/0/no/off"
        )),
    }
}

fn canonicalize_override_key(key: &str) -> String {
    if key == "use_legacy_landlock" {
        "features.use_legacy_landlock".to_string()
    } else {
        key.to_string()
    }
}

fn parse_toml_value(raw: &str) -> Result<Value, toml::de::Error> {
    let wrapped = format!("_x_ = {raw}");
    let table: toml::Table = toml::from_str(&wrapped)?;
    table
        .get("_x_")
        .cloned()
        .ok_or_else(|| SerdeError::custom("missing sentinel key"))
}

/// Collects config overrides across command boundaries in argument order.
///
/// Clap keeps the deepest global argument's values instead of appending across
/// scopes. Reparse with local config arguments after validating the typed CLI.
pub fn collect_config_overrides(
    command: clap::Command,
    args: impl IntoIterator<Item = impl Into<std::ffi::OsString> + Clone>,
) -> Result<CliConfigOverrides, clap::Error> {
    let matches = localize_config_arg(command).try_get_matches_from(args)?;
    let raw_overrides = std::iter::successors(Some(&matches), |scope| {
        scope.subcommand().map(|(_, child)| child)
    })
    .filter_map(|scope| scope.get_many::<String>("raw_overrides"))
    .flatten()
    .cloned()
    .collect();
    Ok(CliConfigOverrides { raw_overrides })
}

fn localize_config_arg(mut command: clap::Command) -> clap::Command {
    use clap::CommandFactory;

    if !command
        .get_arguments()
        .any(|arg| arg.get_id() == "raw_overrides")
    {
        command = command.args(CliConfigOverrides::command().get_arguments().cloned());
    }
    command
        .mut_arg("raw_overrides", |arg| arg.global(false))
        .mut_subcommands(localize_config_arg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nuwax_output_continuation_seeds_the_feature_flag() {
        for (raw, expected) in [
            ("true", true),
            ("TRUE", true),
            ("false", false),
            (" false ", false),
        ] {
            let mut overrides = Vec::new();
            seed_env_output_continuation(
                &mut overrides,
                (Some(OsString::from(raw)), NUWAX_OUTPUT_CONTINUATION_ENV),
            )
            .expect("valid value");
            assert_eq!(
                overrides,
                vec![(
                    OUTPUT_CONTINUATION_CONFIG_KEY.to_string(),
                    Value::Boolean(expected)
                )],
                "{raw} must seed features.output_continuation={expected}"
            );
        }
        // Unset seeds nothing (the feature stays off by default); an explicit
        // -c wins; a non-boolean names the variable instead of half-applying.
        let mut overrides = Vec::new();
        seed_env_output_continuation(&mut overrides, (None, NUWAX_OUTPUT_CONTINUATION_ENV))
            .expect("unset is fine");
        assert!(overrides.is_empty());
        let mut overrides = vec![(
            OUTPUT_CONTINUATION_CONFIG_KEY.to_string(),
            Value::Boolean(true),
        )];
        seed_env_output_continuation(
            &mut overrides,
            (Some(OsString::from("false")), NUWAX_OUTPUT_CONTINUATION_ENV),
        )
        .expect("-c wins without an error");
        assert_eq!(overrides.len(), 1);
        let error = seed_env_output_continuation(
            &mut Vec::new(),
            (Some(OsString::from("yes")), NUWAX_OUTPUT_CONTINUATION_ENV),
        )
        .expect_err("non-boolean is rejected");
        assert!(error.contains(NUWAX_OUTPUT_CONTINUATION_ENV), "{error}");
    }

    #[test]
    fn nuwax_update_plan_seeds_the_tool_flag() {
        for (raw, expected) in [
            ("true", true),
            ("TRUE", true),
            ("false", false),
            (" false ", false),
        ] {
            let mut overrides = Vec::new();
            seed_env_update_plan(
                &mut overrides,
                (Some(OsString::from(raw)), NUWAX_UPDATE_PLAN_ENV),
            )
            .expect("valid value");
            assert_eq!(
                overrides,
                vec![(UPDATE_PLAN_CONFIG_KEY.to_string(), Value::Boolean(expected))],
                "{raw} must seed tools.update_plan.enabled={expected}"
            );
        }
    }

    #[test]
    fn nuwax_update_plan_unset_leaves_the_config_alone() {
        let mut overrides = Vec::new();
        seed_env_update_plan(&mut overrides, (None, NUWAX_UPDATE_PLAN_ENV)).expect("no value");
        assert!(overrides.is_empty());
    }

    /// A misspelled value must fail naming the variable: silently ignoring it
    /// would leave the tool off with no clue why.
    #[test]
    fn nuwax_update_plan_rejects_other_values_by_name() {
        let mut overrides = Vec::new();
        let error = seed_env_update_plan(
            &mut overrides,
            (Some(OsString::from("yes")), NUWAX_UPDATE_PLAN_ENV),
        )
        .expect_err("yes is not true/false");
        assert!(error.contains("NUWAX_UPDATE_PLAN"), "{error}");
        assert!(error.contains("expected true or false"), "{error}");
        assert!(overrides.is_empty());
    }

    /// An explicit `-c tools.update_plan.enabled=...` wins over the environment.
    #[test]
    fn explicit_override_beats_nuwax_update_plan() {
        let mut overrides = vec![(UPDATE_PLAN_CONFIG_KEY.to_string(), Value::Boolean(false))];
        seed_env_update_plan(
            &mut overrides,
            (Some(OsString::from("true")), NUWAX_UPDATE_PLAN_ENV),
        )
        .expect("valid value");
        assert_eq!(
            overrides,
            vec![(UPDATE_PLAN_CONFIG_KEY.to_string(), Value::Boolean(false))]
        );
    }

    #[test]
    fn parses_basic_scalar() {
        let v = parse_toml_value("42").expect("parse");
        assert_eq!(v.as_integer(), Some(42));
    }

    #[test]
    fn parses_bool() {
        let true_literal = parse_toml_value("true").expect("parse");
        assert_eq!(true_literal.as_bool(), Some(true));

        let false_literal = parse_toml_value("false").expect("parse");
        assert_eq!(false_literal.as_bool(), Some(false));
    }

    #[test]
    fn fails_on_unquoted_string() {
        assert!(parse_toml_value("hello").is_err());
    }

    #[test]
    fn parses_array() {
        let v = parse_toml_value("[1, 2, 3]").expect("parse");
        let arr = v.as_array().expect("array");
        assert_eq!(arr.len(), 3);
    }

    #[test]
    fn canonicalizes_use_legacy_landlock_alias() {
        let overrides = CliConfigOverrides {
            raw_overrides: vec!["use_legacy_landlock=true".to_string()],
        };
        let parsed = overrides.parse_overrides().expect("parse_overrides");
        assert_eq!(parsed[0].0.as_str(), "features.use_legacy_landlock");
        assert_eq!(parsed[0].1.as_bool(), Some(true));
    }

    #[test]
    fn prepends_root_overrides() {
        let mut subcommand_overrides = CliConfigOverrides {
            raw_overrides: vec![r#"model="gpt-5.2""#.to_string()],
        };
        subcommand_overrides.prepend_root_overrides(CliConfigOverrides {
            raw_overrides: vec![r#"model="gpt-5.1""#.to_string()],
        });

        assert_eq!(
            subcommand_overrides.raw_overrides,
            vec![
                r#"model="gpt-5.1""#.to_string(),
                r#"model="gpt-5.2""#.to_string(),
            ]
        );
    }

    #[test]
    fn parses_inline_table() {
        let v = parse_toml_value("{a = 1, b = 2}").expect("parse");
        let tbl = v.as_table().expect("table");
        assert_eq!(tbl.get("a").unwrap().as_integer(), Some(1));
        assert_eq!(tbl.get("b").unwrap().as_integer(), Some(2));
    }
}

#[cfg(test)]
/// Test-only constructor for the `(value, env_name)` seed pairs; production
/// callers get them from `resolve_seed_alias`.
fn seed_env(value: Option<&str>, name: &'static str) -> (Option<OsString>, &'static str) {
    (value.map(OsString::from), name)
}

#[cfg(test)]
#[path = "env_effort_tests.rs"]
mod env_effort_tests;

#[cfg(test)]
#[path = "env_disable_thinking_tests.rs"]
mod env_disable_thinking_tests;

#[cfg(test)]
#[path = "env_context_seeds_tests.rs"]
mod env_context_seeds_tests;

#[cfg(test)]
#[path = "env_tool_search_seed_tests.rs"]
mod env_tool_search_seed_tests;

#[cfg(test)]
#[path = "env_hook_trust_seed_tests.rs"]
mod env_hook_trust_seed_tests;

#[cfg(test)]
#[path = "env_max_output_tokens_tests.rs"]
mod env_max_output_tokens_tests;
