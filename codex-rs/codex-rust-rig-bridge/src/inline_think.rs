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
//! anywhere in the content, no `reasoning_content`, and not inside code — is
//! direct evidence that this deployment prefills under exactly those knobs, so
//! later requests with the same key split the leading span as reasoning and
//! stream it live. A split stream that never closes the tag contradicts the
//! evidence: the key is dropped for the rest of the process, which is the
//! pass-through behaviour again. The provider's explicit `thinking_inline`
//! overrides all of this, and a declared provider's streams are no evidence
//! for anyone: the declaration is final and leaves the table untouched.
//!
//! Why not ask the server: vLLM and SGLang can render their template
//! (`/tokenize`), but the rendering depends on request knobs the template
//! cannot see. On a real Qwen deployment `reasoning_effort: "high"` prefills
//! the tag while `/tokenize` with the same field renders `<think></think>` — a
//! template probe answers a different question from the one the stream raises.
//! The stream itself is the only witness that is always right.

use std::collections::HashMap;
use std::fmt;
use std::sync::{LazyLock, Mutex};

/// How the leading inline span of a Chat stream is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineThink {
    /// The stream starts inside a thinking span: split it at the closing
    /// `</think>` (declared on the provider, or learned from its streams).
    Split,
    /// Pass the stream through and observe it for evidence.
    Observe,
    /// Declared off (or not the Chat wire): neither split nor learn.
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
/// request would make every request a new key, so the table is bounded.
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

/// What a stream is evidence for: a deployment, a model and the thinking knobs
/// sent with the request. Two requests with one key render the same template.
///
/// `id` is the table key and holds the base URL as configured — which may
/// carry credentials in a query parameter — so it is never printed. `route`,
/// `model` and `knobs` are what may be logged.
#[derive(Clone)]
pub(crate) struct Key {
    id: String,
    route: String,
    model: String,
    /// The names of the thinking knobs, never their values.
    knobs: String,
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InlineThinkKey")
            .field("route", &self.route)
            .field("model", &self.model)
            .field("knobs", &self.knobs)
            .finish()
    }
}

/// The loggable part of a base URL: scheme, host and path. Userinfo, query
/// and fragment are dropped — a base URL may carry `?api_key=…`.
fn redacted_route(base_url: &str) -> String {
    let without_tail = base_url.split(['?', '#']).next().unwrap_or("");
    let (scheme, rest) = without_tail.split_once("://").unwrap_or(("", without_tail));
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if scheme.is_empty() {
        format!("{authority}/{path}")
    } else {
        format!("{scheme}://{authority}/{path}")
    }
}

/// The evidence key for a request.
pub(crate) fn key(
    base_url: &str,
    model: &str,
    additional_params: Option<&serde_json::Value>,
) -> Key {
    let mut knobs = std::collections::BTreeMap::new();
    if let Some(serde_json::Value::Object(params)) = additional_params {
        for (name, value) in params {
            if !NOT_THINKING_PARAMS.contains(&name.as_str()) {
                knobs.insert(name.as_str(), value);
            }
        }
    }
    let names: Vec<&str> = knobs.keys().copied().collect();
    Key {
        id: format!(
            "{base_url}\u{1}{model}\u{1}{}",
            serde_json::to_string(&knobs).unwrap_or_default()
        ),
        route: redacted_route(base_url),
        model: model.to_owned(),
        knobs: names.join(", "),
    }
}

/// The mode for a request: the provider's declaration wins; otherwise what
/// was learned for the key, or pass-through.
pub(crate) fn resolve(declared: Option<bool>, key: Option<&Key>) -> InlineThink {
    match declared {
        Some(true) => InlineThink::Split,
        Some(false) => InlineThink::Off,
        None => {
            match key.and_then(|key| {
                LEARNED
                    .lock()
                    .ok()
                    .and_then(|learned| learned.get(&key.id).copied())
            }) {
                Some(Learned::Yes) => InlineThink::Split,
                _ => InlineThink::Observe,
            }
        }
    }
}

/// Records what a finished stream showed (see the module docs). Only a stream
/// with a key reports: a declared provider's does not.
pub(crate) fn record(key: &Key, evidence: Evidence) {
    let Ok(mut learned) = LEARNED.lock() else {
        return;
    };
    match evidence {
        Evidence::LoneClose => {
            if learned.get(&key.id).is_none() {
                if learned.len() >= MAX_LEARNED_KEYS {
                    // Keep what was contradicted: it must not be relearned.
                    learned.retain(|_, state| *state == Learned::Contradicted);
                }
                if learned.len() >= MAX_LEARNED_KEYS {
                    // Nothing left to evict: stop learning instead of growing.
                    tracing::debug!(
                        route = %key.route,
                        model = %key.model,
                        "inline <think> evidence not recorded: every key was contradicted"
                    );
                    return;
                }
                tracing::info!(
                    route = %key.route,
                    model = %key.model,
                    knobs = %key.knobs,
                    "inline <think> observed on the deployment's stream; later requests with the same thinking settings split it from the answer (provider thinking_inline overrides)"
                );
            }
            learned.entry(key.id.clone()).or_insert(Learned::Yes);
        }
        Evidence::SplitMissed => {
            // Only what was learned can be contradicted.
            if learned.get(&key.id) == Some(&Learned::Yes) {
                learned.insert(key.id.clone(), Learned::Contradicted);
                tracing::warn!(
                    route = %key.route,
                    model = %key.model,
                    knobs = %key.knobs,
                    "a stream that was split as inline <think> never closed the tag; the setting is dropped for this process (declare thinking_inline on the provider to pin it)"
                );
            }
        }
    }
}

/// Watches passed-through answer text for the two tags, in the code context a
/// Markdown reader would give them. Lines are scanned once complete, so the
/// state of fences and inline code carries across deltas; call [`Self::finish`]
/// before reading the flags.
#[derive(Default)]
pub(crate) struct TagScan {
    /// The line that has not ended yet.
    tail: String,
    in_fence: bool,
    fence_char: u8,
    /// `<think>` anywhere in the text, code or not.
    saw_open: bool,
    /// `</think>` outside code.
    saw_close: bool,
}

impl TagScan {
    pub(crate) fn push(&mut self, text: &str) {
        self.tail.push_str(text);
        while let Some(nl) = self.tail.find('\n') {
            let line: String = self.tail[..=nl].to_owned();
            self.tail.drain(..=nl);
            self.line(&line);
        }
    }

    /// `<think>` anywhere in the text, code or not.
    pub(crate) fn saw_open(&self) -> bool {
        self.saw_open
    }

    /// `</think>` outside code.
    pub(crate) fn saw_close(&self) -> bool {
        self.saw_close
    }

    /// Scans the last, unfinished line.
    pub(crate) fn finish(&mut self) {
        if !self.tail.is_empty() {
            let line = std::mem::take(&mut self.tail);
            self.line(&line);
        }
    }

    fn line(&mut self, line: &str) {
        if line.contains("<think>") {
            self.saw_open = true;
        }
        let marker = line.trim_start();
        let run = marker
            .bytes()
            .take_while(|byte| *byte == b'`' || *byte == b'~')
            .count();
        if let Some(&first) = marker.as_bytes().first()
            && run >= 3
        {
            if !self.in_fence {
                self.in_fence = true;
                self.fence_char = first;
            } else if first == self.fence_char {
                self.in_fence = false;
            }
            return;
        }
        if self.in_fence {
            return;
        }
        // Inline code: a backtick run opens it, a run at least as long closes.
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut code_run = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                let mut length = 0;
                while bytes.get(i + length) == Some(&b'`') {
                    length += 1;
                }
                if code_run == 0 {
                    code_run = length;
                } else if length >= code_run {
                    code_run = 0;
                }
                i += length;
                continue;
            }
            if code_run == 0 && line[i..].starts_with("</think>") {
                self.saw_close = true;
            }
            i += line[i..].chars().next().map_or(1, char::len_utf8);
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

    fn mode_of(k: &Key) -> InlineThink {
        let mode = resolve(None, Some(k));
        reset_for_tests();
        mode
    }

    #[test]
    fn the_key_keeps_the_thinking_knobs_and_drops_per_request_noise() {
        reset_for_tests();
        let base = key("https://gw.example/v1", "m", Some(&params()));
        let mut other = params();
        other["tools"] = json!([]);
        other["prompt_cache_key"] = json!("session-2");
        other["service_tier"] = json!("default");
        assert_eq!(
            base.id,
            key("https://gw.example/v1", "m", Some(&other)).id,
            "noise does not change the key"
        );
        let mut thinking = params();
        thinking["reasoning_effort"] = json!("low");
        assert_ne!(
            base.id,
            key("https://gw.example/v1", "m", Some(&thinking)).id,
            "a thinking knob does"
        );
        assert_ne!(
            base.id,
            key("https://gw.example/v1", "other", Some(&params())).id
        );
        assert_ne!(
            base.id,
            key("https://other.example/v1", "m", Some(&params())).id
        );
        // An unknown param stays in the key: two settings never share one answer.
        let mut unknown = params();
        unknown["vendor_thinking"] = json!({"mode": "on"});
        assert_ne!(
            base.id,
            key("https://gw.example/v1", "m", Some(&unknown)).id
        );
        // Logged: the route and the knob NAMES, never a value.
        assert_eq!(base.route, "https://gw.example/v1");
        assert_eq!(base.knobs, "chat_template_kwargs, reasoning_effort");
    }

    #[test]
    fn nothing_loggable_carries_credentials() {
        let k = key(
            "https://user:TOPSECRET@gw.example/v1?api_key=TOPSECRET#TOPSECRET",
            "m",
            Some(&json!({"chat_template_kwargs": {"key": "TOPSECRET"}})),
        );
        assert_eq!(k.route, "https://gw.example/v1");
        assert_eq!(k.knobs, "chat_template_kwargs");
        let printed = format!("{k:?}");
        assert!(!printed.contains("TOPSECRET"), "{printed}");
        assert!(
            k.id.contains("TOPSECRET"),
            "the table key itself keeps the full route"
        );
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
        record_for("never-learned", Evidence::SplitMissed);
        assert_eq!(mode_of(&key_for("never-learned")), InlineThink::Observe);
        record_for("never-learned", Evidence::LoneClose);
        assert_eq!(mode_of(&key_for("never-learned")), InlineThink::Split);
    }

    fn key_for(model: &str) -> Key {
        key("https://gw.example/v1", model, None)
    }

    fn record_for(model: &str, evidence: Evidence) {
        record(&key_for(model), evidence);
    }

    #[test]
    fn a_table_full_of_learned_keys_makes_room() {
        reset_for_tests();
        for n in 0..MAX_LEARNED_KEYS {
            record_for(&format!("m{n}"), Evidence::LoneClose);
        }
        record_for("extra", Evidence::LoneClose);
        assert_eq!(resolve(None, Some(&key_for("extra"))), InlineThink::Split);
        assert_eq!(
            resolve(None, Some(&key_for("m0"))),
            InlineThink::Observe,
            "an older learned key was evicted"
        );
        reset_for_tests();
    }

    #[test]
    fn a_table_full_of_contradicted_keys_stops_learning_instead_of_growing() {
        reset_for_tests();
        for n in 0..MAX_LEARNED_KEYS {
            record_for(&format!("m{n}"), Evidence::LoneClose);
            record_for(&format!("m{n}"), Evidence::SplitMissed);
        }
        record_for("extra", Evidence::LoneClose);
        record_for("extra-2", Evidence::LoneClose);
        assert_eq!(
            LEARNED.lock().map(|learned| learned.len()).ok(),
            Some(MAX_LEARNED_KEYS),
            "the table does not grow past its bound"
        );
        assert_eq!(resolve(None, Some(&key_for("extra"))), InlineThink::Observe);
        // And what was contradicted stays so.
        assert_eq!(resolve(None, Some(&key_for("m0"))), InlineThink::Observe);
        reset_for_tests();
    }

    #[test]
    fn the_declaration_wins_both_ways() {
        reset_for_tests();
        let declared = key_for("m");
        assert_eq!(resolve(Some(true), Some(&declared)), InlineThink::Split);
        assert_eq!(resolve(Some(false), Some(&declared)), InlineThink::Off);
        record(&declared, Evidence::LoneClose);
        assert_eq!(resolve(Some(false), Some(&declared)), InlineThink::Off);
        assert_eq!(resolve(None, Some(&declared)), InlineThink::Split);
        assert_eq!(resolve(None, None), InlineThink::Observe);
    }

    fn scan(chunks: &[&str]) -> TagScan {
        let mut scan = TagScan::default();
        for chunk in chunks {
            scan.push(chunk);
        }
        scan.finish();
        scan
    }

    #[test]
    fn a_closing_tag_the_answer_shows_as_code_is_not_evidence() {
        // Inline code, with the closing backtick in a later delta.
        let s = scan(&["run `x </think>", "` then stop"]);
        assert!(!s.saw_close);
        // A fenced block, opened in an earlier delta.
        let s = scan(&["example:\n```\n", "</think>\n", "```\ndone"]);
        assert!(!s.saw_close);
        // Backticks elsewhere on the line do not hide a real one.
        let s = scan(&["use `x` then\n</think>\n\nanswer"]);
        assert!(s.saw_close);
    }

    #[test]
    fn a_real_closing_tag_split_across_deltas_is_evidence() {
        assert!(scan(&["reasoning </thi", "nk>\n\nanswer"]).saw_close);
        assert!(!scan(&["reasoning </thi", "nkthing here"]).saw_close);
    }

    #[test]
    fn an_opening_tag_anywhere_even_in_code_cancels_the_evidence() {
        let s = scan(&["```\n<think>x</think>\n```\n", "closes with </think> here"]);
        assert!(s.saw_open && s.saw_close);
    }
}
