//! `NUWAX_THINKING_CONFIG`: one JSON object describing the current deployment's
//! thinking behaviour — the default effort, the allowed tiers, whether thinking
//! can be turned off, and how an off or a positive tier is spelled on the wire.
//!
//! Fork (nuwax-codex, 2026-12-06, `my-docs/thinking-json-config-plan-2026-12-06.md`).
//! It replaces a growing set of single-purpose environment variables with one
//! object the platform serializes per deployment. Two rules carry over from
//! those variables unchanged: the engine infers nothing from endpoints or model
//! names (every wire fact here is the operator's statement about this
//! deployment), and a malformed value fails at startup naming the variable and
//! the field path.
//!
//! The parser is shared by the CLI seed and by the ACP adapter (which reuses
//! the same vocabulary through its own reader), so neither side keeps a second
//! copy of the tier or mechanism words.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use crate::ModelProviderInfo;

/// The environment variable the object arrives in.
pub const THINKING_CONFIG_ENV: &str = "NUWAX_THINKING_CONFIG";

/// The effort words the intent fields may name. A positive tier must also be
/// one the wire spells (`reasoning_effort_levels` is checked against rig's
/// vocabulary when the provider is built); `none` is the explicit off and
/// `vendor_default` clears any explicit tier so the deployment default decides.
const EFFORT_WORDS: [&str; 10] = [
    "vendor_default",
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

/// One deployment's thinking configuration, as `NUWAX_THINKING_CONFIG` spells it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkingConfig {
    /// The effort a session uses when the user has not chosen one.
    /// `vendor_default` clears the explicit tier.
    pub default_effort: Option<String>,
    /// Pins the session to the off *intent*: the user may not pick another tier
    /// while it is set. The encoding of the off still follows the Chat decision
    /// or the Anthropic wire, so an unknown spelling may still fall back to the
    /// vendor default — which the turn reports.
    ///
    /// Three states, kept apart (fork, 2026-12-14): `None` says nothing,
    /// `Some(true)` pins, and `Some(false)` is an explicit "this deployment
    /// does not pin". The last two only differ when a second source asks for
    /// the lock — `NUWAX_DISABLE_THINKING` seeds the same intent — and the two
    /// contradict instead of one silently winning.
    pub force_off: Option<bool>,
    /// The tiers a request may name on the rig Chat / Anthropic wires.
    pub reasoning_effort_levels: Option<Vec<String>>,
    /// Whether thinking may be turned off on this deployment.
    pub reasoning_can_disable: Option<bool>,
    /// Per exact model id, how an off is spelled on the Chat wire.
    pub thinking_off: Option<BTreeMap<String, String>>,
    /// How a positive tier is spelled on the Anthropic wire.
    pub thinking_effort_style: Option<String>,
    /// Overrides the automatic inline-`<think>` split on the Chat wire:
    /// `Some(true)` forces the split, `Some(false)` turns the split and the
    /// learning off, `None` learns from the deployment's own streams.
    pub thinking_inline: Option<bool>,
}

impl ThinkingConfig {
    /// Whether the object said nothing at all (an empty object is a valid,
    /// empty configuration).
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Raw {
    default_effort: Option<String>,
    #[serde(default)]
    force_off: Option<bool>,
    reasoning_effort_levels: Option<Vec<String>>,
    reasoning_can_disable: Option<bool>,
    thinking_off: Option<BTreeMap<String, String>>,
    thinking_effort_style: Option<String>,
    thinking_inline: Option<bool>,
}

/// Parses the variable's value. `Err` carries the whole message, naming the
/// variable and the offending path, ready to be surfaced as a startup error.
pub fn parse_thinking_config(raw: &str) -> Result<ThinkingConfig, String> {
    let bad = |path: &str, detail: String| format!("Invalid {THINKING_CONFIG_ENV}{path}: {detail}");
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| bad("", format!("expected a JSON object: {error}")))?;
    let Value::Object(fields) = &value else {
        return Err(bad("", "expected a JSON object".to_owned()));
    };
    // `null` for an optional field reads as "unset" to serde; the contract
    // refuses it so a typo'd value never silently disappears.
    for key in fields.keys() {
        if matches!(fields.get(key), Some(Value::Null)) {
            return Err(bad(
                &format!(".{key}"),
                "null is not a value; omit the field".to_owned(),
            ));
        }
    }
    let raw: Raw = serde_json::from_value(value)
        .map_err(|error| format!("Invalid {THINKING_CONFIG_ENV}: {error}"))?;
    let mut config = ThinkingConfig {
        default_effort: raw.default_effort,
        force_off: raw.force_off,
        reasoning_effort_levels: raw.reasoning_effort_levels,
        reasoning_can_disable: raw.reasoning_can_disable,
        thinking_off: raw.thinking_off,
        thinking_effort_style: raw.thinking_effort_style,
        thinking_inline: raw.thinking_inline,
    };
    if let Some(effort) = &config.default_effort {
        let word = effort.trim();
        if word != effort || !EFFORT_WORDS.contains(&word) {
            return Err(bad(
                ".default_effort",
                format!("expected one of {}", EFFORT_WORDS.join("/")),
            ));
        }
        config.default_effort = Some(word.to_owned());
    }
    if let Some(levels) = &config.reasoning_effort_levels {
        if levels.is_empty() {
            return Err(bad(
                ".reasoning_effort_levels",
                "must list at least one tier; omit the field to leave the wire permissive"
                    .to_owned(),
            ));
        }
        for (index, level) in levels.iter().enumerate() {
            if level.trim() != level || level.is_empty() {
                return Err(bad(
                    &format!(".reasoning_effort_levels[{index}]"),
                    "tiers must be non-empty and have no surrounding whitespace".to_owned(),
                ));
            }
            if matches!(level.as_str(), "none" | "off") {
                return Err(bad(
                    &format!(".reasoning_effort_levels[{index}]"),
                    format!(
                        "`{level}` is not an effort tier: it says whether thinking can be turned \
                         off; use `reasoning_can_disable` or `default_effort`"
                    ),
                ));
            }
        }
    }
    // `{}` in `thinking_off` is a deliberate "no off mechanism on this
    // deployment": it clears a map a lower layer declared (the config merge
    // replaces the whole map). Anything else empty-shaped was already refused
    // by the parser. It clears the map and nothing else: the loop is a no-op
    // for it, and every rule after this point still runs. (Fork fix,
    // 2026-12-14: the empty map used to return early and skip them, so
    // `{"force_off":true,"default_effort":"high","thinking_off":{}}` parsed.)
    if let Some(styles) = &config.thinking_off {
        for (model, mechanism) in styles {
            if model.trim().is_empty() || model != model.trim() {
                return Err(bad(
                    &format!(".thinking_off[{model:?}]"),
                    "model ids must be non-empty and have no surrounding whitespace".to_owned(),
                ));
            }
            if let Err(error) = mechanism.parse::<codex_client::ThinkingOff>() {
                return Err(bad(&format!(".thinking_off[{model:?}]"), error));
            }
        }
    }
    if let Some(style) = &config.thinking_effort_style {
        if let Err(error) = style.parse::<codex_client::ThinkingEffortStyle>() {
            return Err(bad(".thinking_effort_style", error));
        }
    }
    // Cross-field rules the provider layer would otherwise catch later, with
    // less context about where the values came from.
    if config.reasoning_can_disable == Some(false) {
        if config.force_off == Some(true) {
            return Err(bad(
                ".force_off",
                "conflicts with reasoning_can_disable = false: the deployment cannot be turned off"
                    .to_owned(),
            ));
        }
        if config.default_effort.as_deref() == Some("none") {
            return Err(bad(
                ".default_effort",
                "conflicts with reasoning_can_disable = false: the deployment cannot be turned off"
                    .to_owned(),
            ));
        }
        if config
            .thinking_off
            .as_ref()
            .is_some_and(|map| !map.is_empty())
        {
            return Err(bad(
                ".thinking_off",
                "conflicts with reasoning_can_disable = false: a mechanism to turn thinking off \
                 on a deployment that cannot be turned off"
                    .to_owned(),
            ));
        }
        if config.reasoning_effort_levels.is_none() {
            return Err(bad(
                ".reasoning_can_disable",
                "false needs reasoning_effort_levels: the gate that consults it runs only when \
                 tiers are declared"
                    .to_owned(),
            ));
        }
    }
    if config
        .default_effort
        .as_deref()
        .is_some_and(|e| e != "none" && e != "vendor_default")
        && let Some(levels) = &config.reasoning_effort_levels
        && !levels
            .iter()
            .any(|level| level == config.default_effort.as_deref().unwrap_or(""))
    {
        return Err(bad(
            ".default_effort",
            format!(
                "`{}` is not in reasoning_effort_levels ({})",
                config.default_effort.as_deref().unwrap_or(""),
                levels.join("/")
            ),
        ));
    }
    // `vendor_default` with force_off is consistent: the deployment's default is
    // "no explicit tier", and the pin still turns the session off.
    if config.force_off == Some(true)
        && config
            .default_effort
            .as_deref()
            .is_some_and(|e| e != "none" && e != "vendor_default")
    {
        return Err(bad(
            ".default_effort",
            "conflicts with force_off = true: the session is pinned to off".to_owned(),
        ));
    }
    Ok(config)
}

impl ThinkingConfig {
    /// The provider fields this object carries, keyed as
    /// `model_providers.<id>.<field>` overrides. Intent fields
    /// (`default_effort`, `force_off`) are not here: they ride the session, not
    /// the provider.
    pub fn provider_overrides(&self) -> Vec<(&'static str, Value)> {
        let mut out = Vec::new();
        if let Some(levels) = &self.reasoning_effort_levels {
            out.push((
                "reasoning_effort_levels",
                Value::Array(levels.iter().map(|l| Value::String(l.clone())).collect()),
            ));
        }
        if let Some(can_disable) = self.reasoning_can_disable {
            out.push(("reasoning_can_disable", Value::Bool(can_disable)));
        }
        if let Some(styles) = &self.thinking_off {
            out.push((
                "thinking_off",
                Value::Object(
                    styles
                        .iter()
                        .map(|(m, s)| (m.clone(), Value::String(s.clone())))
                        .collect(),
                ),
            ));
        }
        if let Some(style) = &self.thinking_effort_style {
            out.push(("thinking_effort_style", Value::String(style.clone())));
        }
        if let Some(inline) = self.thinking_inline {
            out.push(("thinking_inline", Value::Bool(inline)));
        }
        out
    }

    /// Runs the provider-layer validation on a provider carrying these
    /// fields, so a wire/bridge mismatch (`thinking_off` or `thinking_inline`
    /// on Anthropic, `thinking_effort_style` on Chat) is refused here with
    /// the variable's name rather than at the first request.
    pub fn validate_against(&self, provider: &ModelProviderInfo) -> Result<(), String> {
        let mut probe = provider.clone();
        if let Some(levels) = &self.reasoning_effort_levels {
            probe.reasoning_effort_levels = Some(levels.clone());
        }
        probe.reasoning_can_disable = self.reasoning_can_disable.or(probe.reasoning_can_disable);
        if let Some(styles) = &self.thinking_off {
            let mut map = probe.thinking_off.take().unwrap_or_default();
            map.extend(styles.clone());
            probe.thinking_off = Some(map);
        }
        if let Some(style) = &self.thinking_effort_style {
            probe.thinking_effort_style = Some(style.clone());
        }
        if let Some(inline) = self.thinking_inline {
            probe.thinking_inline = Some(inline);
        }
        probe
            .validate()
            .map_err(|error| format!("Invalid {THINKING_CONFIG_ENV}: {error}"))
    }
}

#[cfg(test)]
#[path = "thinking_config_tests.rs"]
mod tests;
