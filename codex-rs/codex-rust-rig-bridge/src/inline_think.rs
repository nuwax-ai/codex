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
/// carry credentials in a query parameter or a path segment — so it is never
/// printed. `route`, `model` and `knobs` are what may be logged: the scheme
/// and host, a digest of the whole URL, and the knobs' names.
#[derive(Clone)]
pub(crate) struct Key {
    id: String,
    route: String,
    model: String,
    /// The names of the thinking knobs, never their values.
    knobs: String,
}

/// Per-process salt for the route digest, so a log line cannot be used to
/// test candidate paths offline. Unknown to whoever reads the log.
static ROUTE_SALT: LazyLock<u64> = LazyLock::new(|| {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64)
        ^ u64::from(std::process::id())
});

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InlineThinkKey")
            .field("route", &self.route)
            .field("model", &self.model)
            .field("knobs", &self.knobs)
            .finish()
    }
}

/// The loggable identity of a base URL: scheme, host and a salted digest of
/// the whole URL. The path is dropped like the userinfo, query and fragment —
/// a credential may sit in a path segment too — and the digest keeps two
/// routes on one host apart in the logs. The digest is for correlation, not
/// for anything else: it cannot be undone to the URL.
fn route_label(base_url: &str) -> String {
    let without_tail = base_url.split(['?', '#']).next().unwrap_or("");
    let (scheme, rest) = without_tail.split_once("://").unwrap_or(("", without_tail));
    let (authority, _) = rest.split_once('/').unwrap_or((rest, ""));
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let mut hash = 0xcbf29ce484222325u64;
    for byte in ROUTE_SALT
        .to_le_bytes()
        .iter()
        .copied()
        .chain(base_url.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    if scheme.is_empty() {
        format!("{authority}/{hash:016x}")
    } else {
        format!("{scheme}://{authority}/{hash:016x}")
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
        route: route_label(base_url),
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
/// state of fences and inline code carries across deltas and across lines, and
/// each byte is looked at a bounded number of times; call [`Self::finish`]
/// before reading the flags.
#[derive(Default)]
pub(crate) struct TagScan {
    /// Text that is not scanned yet, from `line_start` on. The scanned part
    /// in front of it is dropped once it outweighs what is left, and a
    /// newline is only ever looked for in the bytes that are new, so the
    /// work stays linear in the length of the text.
    tail: String,
    line_start: usize,
    /// How far though `tail` a newline has been looked for and not found.
    /// Only bytes past it are searched again, so a line that never ends
    /// (minified output, base64) is not rescanned with every delta.
    searched: usize,
    in_fence: bool,
    fence_char: u8,
    /// How many marker characters opened the fence: a closing fence has the
    /// same character and at least this length.
    fence_len: usize,
    /// The backtick run that opened the inline code still open, 0 if none.
    /// Inline code may span lines; a blank line ends it.
    code_run: usize,
    /// The previous non-blank line was paragraph text: an indented line that
    /// follows continues it instead of opening a code block.
    in_paragraph: bool,
    /// Inside an indented code block: it runs through blank lines and
    /// further indented lines, and ends at the first other line.
    in_indented_code: bool,
    /// `<think>` anywhere in the text, code or not.
    saw_open: bool,
    /// `</think>` outside code.
    saw_close: bool,
}

impl TagScan {
    pub(crate) fn push(&mut self, text: &str) {
        self.tail.push_str(text);
        loop {
            let from = self.line_start.max(self.searched);
            match self.tail[from..].find('\n') {
                Some(offset) => {
                    let end = from + offset;
                    let line: String = self.tail[self.line_start..=end].to_owned();
                    self.line_start = end + 1;
                    self.searched = self.line_start;
                    self.line(&line);
                }
                None => {
                    self.searched = self.tail.len();
                    break;
                }
            }
        }
        if self.line_start > 4096 && self.line_start * 2 > self.tail.len() {
            self.tail.drain(..self.line_start);
            self.searched -= self.line_start;
            self.line_start = 0;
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
        if self.line_start < self.tail.len() {
            let line = self.tail[self.line_start..].to_owned();
            self.tail.clear();
            self.line_start = 0;
            self.searched = 0;
            self.line(&line);
        }
    }

    fn line(&mut self, line: &str) {
        if line.contains("<think>") {
            self.saw_open = true;
        }
        // Indentation in columns; a tab counts as four.
        let mut indent = 0usize;
        for c in line.chars() {
            match c {
                ' ' => indent += 1,
                '\t' => indent += 4,
                _ => break,
            }
        }
        let marker = line.trim_start();
        let run = marker
            .bytes()
            .take_while(|byte| *byte == b'`' || *byte == b'~')
            .count();
        // A fence opens with at most three columns of indentation; further in,
        // the same characters are the content of an indented code block.
        if indent < 4
            && run >= 3
            && let Some(&first) = marker.as_bytes().first()
        {
            if !self.in_fence {
                self.in_fence = true;
                self.fence_char = first;
                self.fence_len = run;
            } else if first == self.fence_char
                && run >= self.fence_len
                && marker[run..].trim().is_empty()
            {
                self.in_fence = false;
            }
            self.code_run = 0;
            self.in_paragraph = false;
            self.in_indented_code = false;
            return;
        }
        if self.in_fence {
            return;
        }
        if marker.is_empty() {
            // A blank line ends the paragraph, and with it any open inline
            // code. It does not end an indented code block.
            self.code_run = 0;
            self.in_paragraph = false;
            return;
        }
        if self.in_indented_code {
            if indent >= 4 {
                return;
            }
            self.in_indented_code = false;
        }
        // Four columns of indentation open a code block — unless they continue
        // a paragraph, which they cannot interrupt.
        if indent >= 4 && !self.in_paragraph {
            self.in_indented_code = true;
            self.code_run = 0;
            return;
        }
        self.in_paragraph = true;
        // Inline code: a backtick run opens it, and only a run of exactly the
        // same length closes it — any other run is content, as in Markdown.
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut code_run = self.code_run;
        while i < bytes.len() {
            if bytes[i] == b'`' {
                let mut length = 0;
                while bytes.get(i + length) == Some(&b'`') {
                    length += 1;
                }
                if code_run == 0 {
                    code_run = length;
                } else if length == code_run {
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
        self.code_run = code_run;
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
        // Logged: scheme, host, a digest of the route, and the knob NAMES — never a path or a value.
        assert!(
            base.route.starts_with("https://gw.example/"),
            "{}",
            base.route
        );
        assert_eq!(base.route.len(), "https://gw.example/".len() + 16);
        assert_eq!(base.knobs, "chat_template_kwargs, reasoning_effort");
    }

    #[test]
    fn nothing_loggable_carries_credentials() {
        for url in [
            "https://user:TOPSECRET@gw.example/v1?api_key=TOPSECRET#TOPSECRET",
            "https://gw.example/TOPSECRET/v1",
        ] {
            let k = key(
                url,
                "m",
                Some(&json!({"chat_template_kwargs": {"key": "TOPSECRET"}})),
            );
            assert!(k.route.starts_with("https://gw.example/"), "{}", k.route);
            assert!(!k.route.contains("TOPSECRET"), "{}", k.route);
            assert!(!format!("{k:?}").contains("TOPSECRET"), "{k:?}");
            assert!(
                k.id.contains("TOPSECRET"),
                "the table key itself keeps the full route"
            );
        }
        // Two routes on one host stay apart in the logs, and one route keeps one label.
        let a = key("https://gw.example/one/v1", "m", None);
        let b = key("https://gw.example/two/v1", "m", None);
        let a2 = key("https://gw.example/one/v1", "m", None);
        assert_ne!(a.route, b.route);
        assert_eq!(a.route, a2.route);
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
    fn inline_code_may_span_lines_and_a_fence_closes_only_with_its_own_marker() {
        // Inline code that continues on the next line still hides the tag.
        assert!(!scan(&["see `x\n</think>", "` done"]).saw_close);
        // A stray backtick stops hiding at the end of its paragraph.
        assert!(scan(&["a ` stray\n", "\n</think>\n\nanswer"]).saw_close);
        // A four-backtick fence is not closed by three backticks.
        assert!(!scan(&["````\n```\n</think>\n````\n"]).saw_close);
        // Nor by its marker followed by text.
        assert!(!scan(&["```\n```x\n</think>\n```\n"]).saw_close);
        // Its own, long enough marker closes it, and a tag after it counts.
        assert!(scan(&["````\n```\n````\n</think>\n"]).saw_close);
        // A tilde fence is not closed by backticks.
        assert!(!scan(&["~~~\n```\n</think>\n~~~\n"]).saw_close);
    }

    #[test]
    fn a_backtick_run_of_another_length_is_content_not_the_end_of_inline_code() {
        // Markdown: only a run of exactly the opener's length closes a code
        // span. The shorter/longer run inside is content, and so is the tag.
        assert!(!scan(&["`a `` b </think> c` more\n"]).saw_close);
        assert!(!scan(&["`a ``` b </think> c` more\n"]).saw_close);
        assert!(!scan(&["``a ` b </think> c`` more\n"]).saw_close);
        // Outside the span, as Markdown reads it, a tag is evidence.
        assert!(scan(&["`a `` b` x </think> more\n"]).saw_close);
        assert!(scan(&["``a ` b`` x </think> more\n"]).saw_close);
    }

    #[test]
    fn an_indented_code_block_is_code_too() {
        // A blank line, then four columns: Markdown reads a code block.
        assert!(!scan(&["\n", "    </think>\n", "\nanswer"]).saw_close);
        // It runs through blank lines and further indented lines…
        assert!(
            !scan(&[
                "text\n",
                "\n",
                "    x = 1\n",
                "\n",
                "    </think>\n",
                "\nanswer"
            ])
            .saw_close
        );
        // …and at the very start of the text, and with a tab.
        assert!(!scan(&["    </think>\n"]).saw_close);
        assert!(!scan(&["\t</think>\n"]).saw_close);
        // A fence indented by four columns is that block's content, not a fence.
        assert!(!scan(&["\n", "    ```\n", "    </think>\n", "    ```\n"]).saw_close);
        // Four columns cannot interrupt a paragraph: the line is its text.
        assert!(scan(&["text\n", "    still text </think>\n", "\nanswer"]).saw_close);
        // A tag on an ordinary line after such a block is evidence.
        assert!(scan(&["think\n", "\n", "    code\n", "</think>\n", "\nanswer"]).saw_close);
        // As is one inside a properly fenced block's wake: the fence closed.
        assert!(scan(&["```\nx\n```\n", "</think>\n"]).saw_close);
    }

    #[test]
    fn long_text_arriving_in_small_pieces_is_scanned_correctly() {
        // One very long line, sixteen bytes at a time.
        let mut s = TagScan::default();
        let filler = "x".repeat(200_000);
        for chunk in filler.as_bytes().chunks(16) {
            s.push(std::str::from_utf8(chunk).expect("ascii"));
        }
        s.push(" then </think> answer");
        s.finish();
        assert!(s.saw_close);
        // Many short lines.
        let mut s = TagScan::default();
        for n in 0..20_000 {
            s.push(if n % 7 == 0 { "```\n" } else { "line\n" });
        }
        s.push("</think>\n");
        s.finish();
        // 20000 / 7 fences: an odd count leaves the last one open or closed;
        // what matters is that the scanner kept up: decide by the fence parity.
        let fences = (0..20_000).filter(|n| n % 7 == 0).count();
        assert_eq!(s.saw_close, fences % 2 == 0);
    }
}
