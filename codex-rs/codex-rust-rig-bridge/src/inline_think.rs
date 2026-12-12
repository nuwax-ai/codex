//! Inline `<think>` on the Chat wire (fork, 2026-12-12).
//!
//! Thinking reaches the Chat wire in three shapes:
//!
//! * `reasoning_content` on the deltas — the deployment runs a reasoning
//!   parser. rig surfaces it natively; nothing else is needed.
//! * an explicit `<think>` at the very start of the content — unambiguous;
//!   the stream converter splits it (a tag later in the stream is the answer
//!   quoting it and stays message text).
//! * a template that prefills the opening tag — the content STARTS inside the
//!   thinking and only a closing `</think>` reveals it, in hindsight. Nothing
//!   on the wire says so in advance.
//!
//! For the third shape the engine learns from the deployment's own streams
//! rather than asking the operator. While a provider + model + thinking-knob
//! combination is unknown, its streams pass through unchanged (the behaviour
//! before this module) and are observed. A lone `</think>` — no opening tag
//! anywhere in the content, no `reasoning_content` — is direct evidence that
//! this deployment prefills under exactly those knobs, so later requests with
//! the same key split the leading span as reasoning and stream it live. A
//! split stream that never closes the tag contradicts the evidence: the key is
//! dropped for the rest of the process, which is the pass-through behaviour
//! again. The provider's explicit `thinking_inline` overrides all of this.
//!
//! Why not ask the server: vLLM and SGLang can render their template
//! (`/tokenize`), but the rendering depends on request knobs the template
//! cannot see. On a real Qwen deployment `reasoning_effort: "high"` prefills
//! the tag while `/tokenize` with the same field renders `<think></think>` — a
//! template probe answers a different question from the one the stream raises.
//! The stream itself is the only witness that is always right.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// How the leading inline span of a Chat stream is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineThink {
    /// The stream starts inside a thinking span: split it at the closing
    /// `</think>` (declared on the provider, or learned from its streams).
    Split,
    /// Pass the stream through and observe it for evidence.
    Observe,
    /// Declared off: neither split the prefilled span nor learn.
    Off,
}

/// What a finished stream showed about the deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Evidence {
    /// A closing `</think>` with no opening tag and no `reasoning_content`.
    LoneClose,
    /// A split stream emitted thinking but never reached the closing tag.
    SplitMissed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Learned {
    Yes,
    /// The deployment contradicted what was learned; never learn it again in
    /// this process.
    Contradicted,
}

static LEARNED: LazyLock<Mutex<HashMap<String, Learned>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Keys learned but never contradicted accumulate for the life of the
/// process. Real deployments produce a handful; a param that differs per
/// request would make every request a new key, so the table is reset rather
/// than allowed to grow without bound (a dropped key is simply relearned).
const MAX_LEARNED_KEYS: usize = 256;

/// Outbound params that are not thinking knobs: dropped from the evidence key
/// so a tool list or a cache key does not make every request look different.
/// Anything else stays in the key, so an unknown per-request param prevents
/// learning (pass-through) instead of letting two thinking settings share one
/// answer.
const NOT_THINKING_PARAMS: [&str; 8] = [
    "tools",
    "parallel_tool_calls",
    "service_tier",
    "prompt_cache_key",
    "response_format",
    "store",
    "verbosity",
    "output_config",
];

/// The evidence key: the deployment, the model and the thinking knobs sent
/// with the request. Two requests with one key render the same template.
pub(crate) fn key(
    base_url: &str,
    model: &str,
    additional_params: Option<&serde_json::Value>,
) -> String {
    let mut knobs = std::collections::BTreeMap::new();
    if let Some(serde_json::Value::Object(params)) = additional_params {
        for (name, value) in params {
            if !NOT_THINKING_PARAMS.contains(&name.as_str()) {
                knobs.insert(name.as_str(), value);
            }
        }
    }
    let knobs = serde_json::to_string(&knobs).unwrap_or_default();
    format!("{base_url}\u{1}{model}\u{1}{knobs}")
}

/// The mode for a request: the provider's declaration wins; otherwise what
/// was learned for the key, or pass-through.
pub(crate) fn resolve(declared: Option<bool>, key: Option<&str>) -> InlineThink {
    match declared {
        Some(true) => InlineThink::Split,
        Some(false) => InlineThink::Off,
        None => match key.and_then(|key| {
            LEARNED
                .lock()
                .ok()
                .and_then(|learned| learned.get(key).copied())
        }) {
            Some(Learned::Yes) => InlineThink::Split,
            _ => InlineThink::Observe,
        },
    }
}

/// Records what a finished stream showed (see the module docs).
pub(crate) fn record(key: &str, evidence: Evidence) {
    let Ok(mut learned) = LEARNED.lock() else {
        return;
    };
    match evidence {
        Evidence::LoneClose => {
            if learned.get(key).is_none() {
                if learned.len() >= MAX_LEARNED_KEYS {
                    // Keep what was contradicted: it must not be relearned.
                    learned.retain(|_, state| *state == Learned::Contradicted);
                }
                tracing::info!(
                    key,
                    "inline <think> observed on the deployment's stream; later requests with the same thinking settings split it from the answer (provider thinking_inline overrides)"
                );
            }
            learned.entry(key.to_owned()).or_insert(Learned::Yes);
        }
        Evidence::SplitMissed => {
            // Only what was learned can be contradicted: a declared provider's
            // stream leaves no trace that could outlive the declaration.
            if learned.get(key) == Some(&Learned::Yes) {
                learned.insert(key.to_owned(), Learned::Contradicted);
                tracing::warn!(
                    key,
                    "a stream that was split as inline <think> never closed the tag; the setting is dropped for this process (declare thinking_inline on the provider to pin it)"
                );
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn reset_for_tests() {
    if let Ok(mut learned) = LEARNED.lock() {
        learned.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn params() -> serde_json::Value {
        json!({
            "reasoning_effort": "high",
            "chat_template_kwargs": {"enable_thinking": false},
            "tools": [{"type": "function", "name": "shell"}],
            "prompt_cache_key": "session-1",
            "service_tier": "priority",
        })
    }

    #[test]
    fn the_key_keeps_the_thinking_knobs_and_drops_per_request_noise() {
        let base = key("https://gw.example/v1", "m", Some(&params()));
        let mut other = params();
        other["tools"] = json!([]);
        other["prompt_cache_key"] = json!("session-2");
        other["service_tier"] = json!("default");
        assert_eq!(
            base,
            key("https://gw.example/v1", "m", Some(&other)),
            "noise does not change the key"
        );
        let mut thinking = params();
        thinking["reasoning_effort"] = json!("low");
        assert_ne!(
            base,
            key("https://gw.example/v1", "m", Some(&thinking)),
            "a thinking knob does"
        );
        assert_ne!(base, key("https://gw.example/v1", "other", Some(&params())));
        assert_ne!(base, key("https://other.example/v1", "m", Some(&params())));
        // An unknown param stays in the key: two settings never share one answer.
        let mut unknown = params();
        unknown["vendor_thinking"] = json!({"mode": "on"});
        assert_ne!(base, key("https://gw.example/v1", "m", Some(&unknown)));
    }

    #[test]
    fn a_lone_close_is_learned_and_a_miss_drops_it_for_good() {
        reset_for_tests();
        let first = key("https://gw.example/v1", "m", Some(&params()));
        assert_eq!(resolve(None, Some(&first)), InlineThink::Observe);
        record(&first, Evidence::LoneClose);
        assert_eq!(resolve(None, Some(&first)), InlineThink::Split);
        // Another deployment is not affected.
        let other = key("https://gw.example/v1", "m2", Some(&params()));
        assert_eq!(resolve(None, Some(&other)), InlineThink::Observe);
        record(&first, Evidence::SplitMissed);
        assert_eq!(resolve(None, Some(&first)), InlineThink::Observe);
        record(&first, Evidence::LoneClose);
        assert_eq!(
            resolve(None, Some(&first)),
            InlineThink::Observe,
            "contradicted keys are not relearned"
        );
    }

    #[test]
    fn only_a_learned_key_can_be_contradicted() {
        reset_for_tests();
        // A declared provider's split stream that never closes leaves no trace.
        record("declared-key", Evidence::SplitMissed);
        assert_eq!(resolve(None, Some("declared-key")), InlineThink::Observe);
        record("declared-key", Evidence::LoneClose);
        assert_eq!(
            resolve(None, Some("declared-key")),
            InlineThink::Split,
            "nothing was poisoned"
        );
    }

    #[test]
    fn the_declaration_wins_both_ways() {
        reset_for_tests();
        let declared = key("https://gw.example/v1", "m", None);
        assert_eq!(resolve(Some(true), Some(&declared)), InlineThink::Split);
        assert_eq!(resolve(Some(false), Some(&declared)), InlineThink::Off);
        record(&declared, Evidence::LoneClose);
        assert_eq!(resolve(Some(false), Some(&declared)), InlineThink::Off);
        assert_eq!(resolve(None, Some(&declared)), InlineThink::Split);
        assert_eq!(resolve(None, None), InlineThink::Observe);
    }
}
