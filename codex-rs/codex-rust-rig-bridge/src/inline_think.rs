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
use std::ops::Range;
use std::sync::{LazyLock, Mutex};

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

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

/// The answer text of a passed-through stream, kept to find out — once the
/// stream ends — whether it showed a lone closing `</think>` outside code.
///
/// "Code" is whatever Markdown treats as code: fenced, indented or inline,
/// inside lists, after headings, across lines. Deciding that by hand, rule by
/// rule, leaked (a tag after a heading; a fence of another length; inline code
/// spanning a line): so the decision is left to the parser the TUI renders
/// with, with the TUI's options. What the user sees as code is not evidence,
/// and what the user sees as text is.
#[derive(Default)]
pub(crate) struct AnswerText {
    /// One buffer: a delta costs an append, never an allocation of its own,
    /// however finely the server chunks the text.
    text: String,
    /// Where each message item's text begins in `text` (the first begins at
    /// 0). Answer text is judged per item: two items are two blocks to a
    /// reader, and a closing tag half of which came before a tool call and
    /// half after it was never on the page.
    items: Vec<usize>,
    /// Past [`MAX_RETAINED_BYTES`] nothing is kept — the buffer is released,
    /// not just marked full: a closing tag that far into an answer is no
    /// template's separator, and a huge answer must not be held twice for the
    /// length of the stream.
    overflow: bool,
}

/// Real thinking closes its tag early; this leaves room for far more.
const MAX_RETAINED_BYTES: usize = 256 * 1024;

impl AnswerText {
    pub(crate) fn push(&mut self, text: &str) {
        if self.overflow {
            return;
        }
        if self.text.len() + text.len() > MAX_RETAINED_BYTES {
            self.text = String::new();
            self.overflow = true;
            return;
        }
        self.text.push_str(text);
    }

    /// Whether some message item shows a lone closing `</think>` outside
    /// code, read as the TUI reads it — each item on its own, as each is a
    /// block of its own. Cheap when there is no closing tag at all.
    pub(crate) fn shows_a_lone_closing_tag(&self) -> bool {
        if self.overflow || self.text.is_empty() {
            return false;
        }
        let begins = std::iter::once(0).chain(self.items.iter().copied());
        let begins: Vec<usize> = begins.collect();
        let item = |index: usize| {
            let end = begins.get(index + 1).copied().unwrap_or(self.text.len());
            &self.text[begins[index]..end]
        };
        // An opening tag — a whole one, in one item — says the stream writes
        // the tag itself. Two halves in two items are not on the page.
        if (0..begins.len()).any(|index| item(index).contains("<think>")) {
            return false;
        }
        (0..begins.len()).any(|index| shows_a_lone_closing_tag(item(index)))
    }

    /// A new message item: what it shows is judged on its own.
    pub(crate) fn start_item(&mut self) {
        if self.overflow {
            return;
        }
        let at = self.text.len();
        if self.items.last().copied().unwrap_or(0) != at {
            self.items.push(at);
        }
    }

    /// Whether anything is kept.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

fn shows_a_lone_closing_tag(text: &str) -> bool {
    // An opening tag anywhere — in code or not — says this is a stream that
    // writes the tag itself, not one a template closed.
    if !text.contains("</think>") || text.contains("<think>") {
        return false;
    }
    let (code_blocks, code_spans) = code_ranges(text);
    lone_close_outside(text, &code_blocks, &code_spans)
}

/// Where the code is in `text`, as the TUI's parser reads it: the code blocks
/// and the inline code. Each list comes in document order, and its ranges do
/// not overlap — code nests no code.
fn code_ranges(text: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES;
    let mut code_blocks: Vec<Range<usize>> = Vec::new();
    let mut open_block: Option<usize> = None;
    let mut code_spans: Vec<Range<usize>> = Vec::new();
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => open_block = Some(range.start),
            Event::End(TagEnd::CodeBlock) => {
                if let Some(start) = open_block.take() {
                    code_blocks.push(start..range.end);
                }
            }
            Event::Code(_) => code_spans.push(range),
            _ => {}
        }
    }
    // A block left open by the end of the text runs to the end.
    if let Some(start) = open_block {
        code_blocks.push(start..text.len());
    }
    (code_blocks, code_spans)
}

/// Whether `text` shows a `</think>` outside every code range.
///
/// The occurrences come in increasing order, and so do the ranges (see
/// `code_ranges`): one walk looks at each of them once, however dense the
/// tags and the code. Checking every occurrence against every range instead
/// grows with their product, right before the stream's terminal goes out.
fn lone_close_outside(
    text: &str,
    code_blocks: &[Range<usize>],
    code_spans: &[Range<usize>],
) -> bool {
    let (mut block, mut span) = (0usize, 0usize);
    text.match_indices("</think>").any(|(at, _)| {
        while code_blocks.get(block).is_some_and(|range| range.end <= at) {
            block += 1;
        }
        while code_spans.get(span).is_some_and(|range| range.end <= at) {
            span += 1;
        }
        let inside = |ranges: &[Range<usize>], next: usize| {
            ranges.get(next).is_some_and(|range| range.start <= at)
        };
        !inside(code_blocks, block) && !inside(code_spans, span)
    })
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

    /// Whether the text a test feeds in chunks shows a lone closing tag.
    fn shows(chunks: &[&str]) -> bool {
        let mut text = AnswerText::default();
        for chunk in chunks {
            text.push(chunk);
        }
        text.shows_a_lone_closing_tag()
    }

    #[test]
    fn a_closing_tag_the_answer_shows_as_code_is_not_evidence() {
        // Inline code, with the closing backtick in a later delta.
        assert!(!shows(&["run `x </think>", "` then stop"]));
        // A fenced block, opened in an earlier delta and closed by its own marker.
        assert!(!shows(&["example:\n```\n", "</think>\n", "```\ndone"]));
        // Backticks elsewhere on the line do not hide a real one.
        assert!(shows(&["use `x` then\n</think>\n\nanswer"]));
    }

    #[test]
    fn inline_code_reads_as_markdown_does() {
        // Inline code may span lines.
        assert!(!shows(&["see `x\n</think>", "` done"]));
        // Only a run of exactly the opener's length closes it.
        assert!(!shows(&["`a `` b </think> c` more"]));
        assert!(!shows(&["``a ` b </think> c`` more"]));
        // Outside the span the tag is evidence.
        assert!(shows(&["`a `` b` x </think> more"]));
    }

    #[test]
    fn fenced_blocks_read_as_markdown_does() {
        // A four-backtick fence is not closed by three, nor by its marker
        // followed by text, and a tilde fence is not closed by backticks.
        assert!(!shows(&["````\n```\n</think>\n````\n"]));
        assert!(!shows(&["```\n```x\n</think>\n```\n"]));
        assert!(!shows(&["~~~\n```\n</think>\n~~~\n"]));
        // Its own marker closes it, and a tag after it counts.
        assert!(shows(&["````\n```\n````\n</think>\n"]));
        // A block never closed runs to the end of the text.
        assert!(!shows(&["```\ncode\n</think>\n"]));
        // A fence inside a list item is a fence.
        assert!(!shows(&["- example:\n\n  ```\n  </think>\n  ```\n"]));
    }

    #[test]
    fn indented_code_reads_as_markdown_does() {
        // A blank line, then four columns — or a tab; at the start of the text;
        // across blank lines; after a list item.
        assert!(!shows(&["\n", "    </think>\n", "\nanswer"]));
        assert!(!shows(&["    </think>\n"]));
        assert!(!shows(&["\t</think>\n"]));
        assert!(!shows(&[
            "text\n",
            "\n",
            "    x = 1\n",
            "\n",
            "    </think>\n",
            "\nanswer"
        ]));
        // In a list item the columns count from its content: two more make
        // four, so the tag there is a paragraph of the item, i.e. text.
        assert!(!shows(&["- item\n\n      </think>\n"]));
        assert!(shows(&["- item\n\n    </think>\n"]));
        // After a heading or a thematic break: single-line blocks, which a
        // paragraph does not continue.
        assert!(!shows(&["# Title\n", "    </think>\n"]));
        assert!(!shows(&["Title\n=====\n", "    </think>\n"]));
        assert!(!shows(&["---\n", "    </think>\n"]));
        assert!(!shows(&["***\n", "    </think>\n"]));
        assert!(!shows(&["> quote\n\n", "    </think>\n"]));
        // Four columns cannot interrupt a paragraph: the line is its text.
        assert!(shows(&["text\n", "    still text </think>\n", "\nanswer"]));
        // A tag on an ordinary line after such a block is evidence.
        assert!(shows(&[
            "think\n",
            "\n",
            "    code\n",
            "</think>\n",
            "\nanswer"
        ]));
    }

    #[test]
    fn an_opening_tag_anywhere_cancels_the_evidence() {
        assert!(!shows(&[
            "```\n<think>x</think>\n```\n",
            "closes with </think> here"
        ]));
        assert!(!shows(&["a <think> b\n</think>\n"]));
    }

    #[test]
    fn an_answer_too_long_to_hold_is_no_evidence() {
        let mut text = AnswerText::default();
        let filler = "x".repeat(MAX_RETAINED_BYTES);
        text.push(&filler);
        assert!(!text.shows_a_lone_closing_tag());
        text.push("\n</think>\n");
        assert!(
            !text.shows_a_lone_closing_tag(),
            "nothing is kept past the bound"
        );
        assert!(text.is_empty(), "and what was kept is released");
        // Long text within the bound is read like any other.
        let filler = "x".repeat(MAX_RETAINED_BYTES - 1024);
        let mut text = AnswerText::default();
        for chunk in filler.as_bytes().chunks(16) {
            text.push(std::str::from_utf8(chunk).expect("ascii"));
        }
        text.push("\n</think>\nanswer");
        assert!(text.shows_a_lone_closing_tag());
    }

    #[test]
    fn dense_tags_are_read_in_one_pass_whether_in_code_or_not() {
        // Thousands of tags, each in a code span of its own: not evidence.
        let mut text = String::new();
        for _ in 0..4_000 {
            text.push_str("`</think>` and ```a </think> b``` and\n\n    </think>\n\n");
        }
        assert!(!shows_a_lone_closing_tag(&text));
        // One tag outside code, before or after all of them, is evidence.
        let mut first = String::from("closes </think> here\n");
        first.push_str(&text);
        assert!(shows_a_lone_closing_tag(&first));
        text.push_str("\ncloses </think> here\n");
        assert!(shows_a_lone_closing_tag(&text));
    }

    #[test]
    fn evidence_is_judged_per_message_item() {
        // Half a tag before a tool call and half after: never on the page.
        let mut text = AnswerText::default();
        text.push("</thi");
        text.start_item();
        text.push("nk> tail");
        assert!(!text.shows_a_lone_closing_tag());
        // The same bytes in one item, split across deltas, are a tag.
        let mut same = AnswerText::default();
        same.push("</thi");
        same.push("nk> tail");
        assert!(same.shows_a_lone_closing_tag());
        // A tag in the second item alone is evidence; an opening tag in
        // either cancels it.
        let mut second = AnswerText::default();
        second.push("first item");
        second.start_item();
        second.push("closes </think> here");
        assert!(second.shows_a_lone_closing_tag());
        let mut cancelled = AnswerText::default();
        cancelled.push("<think>x");
        cancelled.start_item();
        cancelled.push("closes </think> here");
        assert!(!cancelled.shows_a_lone_closing_tag());
        // Two halves of an OPENING tag in two items are not on the page
        // either: they cancel nothing.
        let mut stitched_open = AnswerText::default();
        stitched_open.push("<thi");
        stitched_open.start_item();
        stitched_open.push("nk>a</think>b");
        assert!(stitched_open.shows_a_lone_closing_tag());
        // An item with no text is nothing.
        let mut empty = AnswerText::default();
        empty.start_item();
        empty.start_item();
        empty.push("a </think> b");
        assert!(empty.shows_a_lone_closing_tag());
        assert_eq!(empty.items.len(), 0);
    }

    #[test]
    fn the_observed_text_is_one_buffer_whatever_the_deltas() {
        let mut text = AnswerText::default();
        for _ in 0..MAX_RETAINED_BYTES {
            text.push("x");
        }
        assert_eq!(text.text.len(), MAX_RETAINED_BYTES);
        assert!(
            text.text.capacity() <= 2 * MAX_RETAINED_BYTES,
            "grown as one buffer, not one allocation per delta: {}",
            text.text.capacity()
        );
    }

    /// A small deterministic generator: the corpus is the same every run.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    /// The one-pass scan must read exactly like the definition — "a closing
    /// tag that is in no code range" — on whatever the parser makes of any
    /// text. Random documents built from backticks, fences, indentation,
    /// newlines and tags; the same ones every run.
    #[test]
    fn the_one_pass_scan_agrees_with_the_straightforward_definition() {
        let tokens = [
            "`", "``", "```", "~~~~", " ", "    ", "\t", "\n", "\n\n", "x ", "</think>", "<think>",
            "<", "~", "> ", "- ", "```x\n", "\r\n",
        ];
        let mut rng = Lcg(0x5eed_1234_5678);
        for _ in 0..600 {
            let mut text = String::new();
            for _ in 0..(rng.next() % 40) + 1 {
                text.push_str(tokens[(rng.next() % tokens.len() as u64) as usize]);
            }
            let (blocks, spans) = code_ranges(&text);
            // The order and the lack of overlap are what the one pass relies on.
            for ranges in [&blocks, &spans] {
                for pair in ranges.windows(2) {
                    assert!(pair[0].end <= pair[1].start, "{text:?}: {ranges:?}");
                }
            }
            let straightforward = text.match_indices("</think>").any(|(at, _)| {
                let out = |ranges: &[Range<usize>]| {
                    !ranges
                        .iter()
                        .any(|range| range.start <= at && at < range.end)
                };
                out(&blocks) && out(&spans)
            });
            let expected = !text.contains("<think>") && straightforward;
            assert_eq!(shows_a_lone_closing_tag(&text), expected, "{text:?}");
        }
    }
}
