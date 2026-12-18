//! Rig stream events to the Codex item lifecycle.
use std::borrow::Cow;

use crate::inline_think::{Evidence, InlineThink};
use codex_api::ApiError;
use codex_api::ResponseEvent;
use codex_protocol::ResponseItemId;
use codex_protocol::models::ContentItem;
use codex_protocol::models::OUTPUT_CONTINUATION_MARKER;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::TRUNCATED_TOOL_CALL_MARKER;
use codex_protocol::models::TRUNCATED_TOOL_CALL_NAME;
use codex_protocol::protocol::ReportedResponseUsage;
use codex_protocol::protocol::ReportedUsageCounters;
use codex_protocol::protocol::TokenUsage;
use rig_core::completion::request::FinishReason;
use rig_core::completion::request::Usage as RigUsage;
use rig_core::streaming::Item;
use rig_core::streaming::Part;
use rig_core::streaming::PartKind;
use rig_core::streaming::StreamEvent;
use std::collections::HashSet;

enum DeferredOutput {
    Event(Box<ResponseEvent>),
    Tool(String),
    Reasoning(String),
}

/// The stream's terminal facts, extracted from rig's `CompletionResponse`
/// (or synthesized when replaying a legacy cassette). Decoupled from the
/// rig type so replay paths and the live pump share one implementation.
pub(crate) struct StreamTerminal {
    pub finish_reason: Option<FinishReason>,
    pub response_id: Option<String>,
    pub model: Option<String>,
    pub usage: RigUsage,
}

pub(crate) struct PendingRigMessage {
    tools: crate::response_tools::PendingTools,
    response_id: String,
    /// Presence-preserving usage observed on the raw wire for the response
    /// being converted, supplied by the stream pump before the terminal.
    pub(crate) wire_reported_usage: Option<codex_protocol::protocol::ReportedResponseUsage>,
    segments: Vec<crate::hosted_replay::CapturedSegment>,
    tool_segment_ids: std::collections::HashMap<String, String>,
    text_buffer: String,
    text_item_id: Option<String>,
    /// Fork (2026-12-12): how the deployment's template treats the opening
    /// `<think>` tag (see `crate::inline_think`). `Split` enables the
    /// prefilled rule — declared on the provider, or learned from the
    /// deployment's own streams; `Observe` passes the stream through and
    /// records what it showed. An explicit tag at the very start of the
    /// stream opens a span in both.
    inline: InlineThink,
    /// What this stream is evidence for (deployment + model + thinking knobs).
    inline_key: Option<crate::inline_think::Key>,
    /// Where the stream stands with its inline `<think>`. Every rule below
    /// reads this and nothing else: a combination of flags that cannot
    /// happen cannot be written either.
    inline_state: Inline,
    /// `Observe`: a native reasoning part arrived, and `answer_text` keeps
    /// the passed-through text for the code-aware evidence check.
    saw_native_reasoning: bool,
    answer_text: crate::inline_think::AnswerText,
    /// The inline span's latest reasoning item, and which of its items is
    /// open (see `inline_part_id`).
    inline_item: u32,
    inline_open: Option<u32>,
    reasoning: crate::reasoning::ReasoningState,
    reasoning_item_id: Option<String>,
    source: String,
    completed: bool,
    active_reasoning_parts: HashSet<String>,
    open_reasoning_parts: HashSet<String>,
    closed_reasoning_parts: HashSet<String>,
    deferred_reasoning: std::collections::HashMap<String, Option<ResponseEvent>>,
    tool_positions: HashSet<String>,
    suffix: Vec<DeferredOutput>,
}

/// The reasoning part id of an inline `<think>` span's item number `item`.
/// A span interrupted by a tool call or a native reasoning part continues in
/// a new item: an item ends where the message item it belongs to ends, and
/// nothing may arrive for it after its `Done`.
fn inline_part_id(item: u32) -> String {
    format!("inline-think-{item}")
}

/// Whether `id` names an item of an inline `<think>` span.
fn is_inline_part(id: &str) -> bool {
    id.starts_with("inline-think")
}

/// What the stream's start turned out to be (see `resolve_stream_start`).
enum Start<'a> {
    /// A possible beginning of `<think>`: wait for the next delta.
    Held,
    /// The stream opens with an explicit tag; the text after it.
    Span(String),
    /// Text to route: the answer, or thinking under `Split`.
    Plain(std::borrow::Cow<'a, str>),
}

/// Where a stream stands with its inline `<think>` (see `push_inline_text`).
enum Inline {
    /// The stream's start is not decided. `held` is what has arrived —
    /// leading whitespace and maybe a beginning of `<think>` — and `ws` of
    /// its leading bytes are known to be whitespace.
    Undecided { held: String, ws: usize },
    /// Inside the thinking span. `pending` may begin `</think>`; `emitted`
    /// says whether any thinking text was written; `explicit` says a tag
    /// opened the span rather than a template prefilling it.
    Thinking {
        pending: String,
        emitted: bool,
        explicit: bool,
    },
    /// The answer after the closing tag. `ws` is the whitespace seen since
    /// the tag while nothing else has: the template's separator or the
    /// answer's own indentation, decided by the answer's first character.
    AfterTag { ws: Option<String>, explicit: bool },
    /// Answer text, with no thinking span before it in this stream.
    Answer,
}

/// The answer that follows a closing `</think>`'s leading whitespace, which
/// is all of `after`. The template's separator is dropped, the answer's own
/// layout is kept: the whitespace up to the last newline of the leading run
/// goes (the blank line after the tag), what follows — an indented code block,
/// for one — stays. A rule about bytes, applied once the run is complete, so
/// it does not depend on how the server chunks the text.
fn answer_after_tag(after: &str) -> &str {
    let ws = after.len() - after.trim_start().len();
    match after[..ws].rfind('\n') {
        Some(newline) => &after[newline + 1..],
        None => &after[ws..],
    }
}

/// Where a `</think>` that is split across deltas begins in `buffer`: the
/// latest `<` whose remainder is a beginning of the tag, or none.
fn pending_tag_start(buffer: &str) -> Option<usize> {
    buffer.rmatch_indices('<').take(4).find_map(|(pos, _)| {
        let tail = &buffer[pos..];
        (tail.len() < 8 && "</think>".starts_with(tail)).then_some(pos)
    })
}

pub(crate) fn unique_suffix() -> String {
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;
    use std::time::SystemTime;
    use std::time::UNIX_EPOCH;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}{seq:x}")
}

impl PendingRigMessage {
    pub(crate) fn new(
        custom_tools: std::sync::Arc<std::collections::HashSet<String>>,
        source: String,
    ) -> Self {
        Self {
            tools: crate::response_tools::PendingTools::new(custom_tools),
            wire_reported_usage: None,
            response_id: unique_suffix(),
            segments: Vec::new(),
            tool_segment_ids: std::collections::HashMap::new(),
            text_buffer: String::new(),
            inline: InlineThink::Off,
            inline_key: None,
            inline_state: Inline::Answer,
            saw_native_reasoning: false,
            answer_text: crate::inline_think::AnswerText::default(),
            inline_item: 0,
            inline_open: None,
            text_item_id: None,
            reasoning: Default::default(),
            reasoning_item_id: None,
            source,
            completed: false,
            active_reasoning_parts: HashSet::new(),
            open_reasoning_parts: HashSet::new(),
            closed_reasoning_parts: HashSet::new(),
            deferred_reasoning: std::collections::HashMap::new(),
            tool_positions: HashSet::new(),
            suffix: Vec::new(),
        }
    }
    /// Sets how the leading inline span is treated and what the stream is
    /// evidence for (see `crate::inline_think`). Chat only.
    pub(crate) fn with_inline_think(
        mut self,
        inline: InlineThink,
        key: Option<crate::inline_think::Key>,
    ) -> Self {
        // Nothing is split and nothing observed under `Off`; otherwise the
        // stream's start is the first thing to resolve.
        self.inline_state = if inline == InlineThink::Off {
            Inline::Answer
        } else {
            Inline::Undecided {
                held: String::new(),
                ws: 0,
            }
        };
        self.inline = inline;
        self.inline_key = key;
        self
    }

    pub(crate) fn response_id(&self) -> &str {
        &self.response_id
    }
    pub(crate) fn segments(&self) -> &[crate::hosted_replay::CapturedSegment] {
        &self.segments
    }

    fn new_segment(&mut self, kind: crate::hosted_replay::SegmentKind) -> String {
        let id = crate::hosted_replay::segment_id(&self.response_id, self.segments.len());
        self.segments.push(crate::hosted_replay::CapturedSegment {
            id: id.clone(),
            kind,
        });
        id
    }

    pub(crate) fn completed_emitted(&self) -> bool {
        self.completed
    }

    fn reasoning_added(
        &mut self,
        id: &str,
        events: &mut Vec<ResponseEvent>,
    ) -> Result<(), ApiError> {
        if !is_inline_part(id) {
            self.saw_native_reasoning = true;
            self.end_message_item(events, false);
        }
        if self.closed_reasoning_parts.contains(id) {
            return Err(ApiError::Stream(
                "Rig reasoning changed after its item was completed".into(),
            ));
        }
        self.active_reasoning_parts.insert(id.to_string());
        if self.reasoning_item_id.is_none() {
            let id = self.new_segment(crate::hosted_replay::SegmentKind::Reasoning);
            self.reasoning_item_id = Some(id.clone());
            events.push(ResponseEvent::OutputItemAdded(ResponseItem::Reasoning {
                id: Some(ResponseItemId::from_server(id)),
                summary: vec![],
                content: None,
                encrypted_content: None,
                internal_chat_message_metadata_passthrough: None,
            }));
        }
        Ok(())
    }

    /// Whether a stream's first text opens the thinking span under `Split`.
    ///
    /// A prefilled template puts the stream inside the thinking from its first
    /// character, so everything up to the closing tag is thinking, whatever
    /// it looks like — markup included. The rule reads the bytes, not the
    /// deltas: `<b>reason</b></think>answer` splits the same way in one delta
    /// or in three. Only text that follows a native reasoning part is the
    /// answer (that deployment has a parser).
    fn opens_thinking_span(&self) -> bool {
        self.inline == InlineThink::Split
            && self.text_buffer.is_empty()
            && self.reasoning_item_id.is_none()
            && self.active_reasoning_parts.is_empty()
            && self.closed_reasoning_parts.is_empty()
    }

    /// Resolves the stream's start, where an explicit `<think>` is
    /// unambiguous: the first non-whitespace characters of the WHOLE stream,
    /// and nothing else.
    ///
    /// Deciding per delta would make the result depend on how the server
    /// chunks the text: `Example: <think>x</think>` arriving as one delta
    /// must read exactly like `Example: ` and then the tag. So the start is
    /// resolved against everything held so far, and a possible beginning of
    /// the tag (`<thi`) is held until a later delta completes or rules it
    /// out. Leading whitespace is held with it for as long as it takes: a
    /// prefix that is nothing but whitespace is either dropped (a tag
    /// follows) or the answer's own layout, and which one it is must not
    /// depend on a bound that one chunking crosses and another does not.
    ///
    /// Such a prefix can last for the whole stream, so each delta looks at
    /// its own bytes only — never at the prefix again — and the work stays
    /// linear in the length of the text.
    fn resolve_stream_start<'a>(&mut self, text: &'a str) -> Start<'a> {
        let Inline::Undecided { held, ws } = &mut self.inline_state else {
            return Start::Plain(Cow::Borrowed(text));
        };
        let scanned = held.len();
        held.push_str(text);
        if *ws == scanned {
            // Everything before this delta was whitespace: so is whatever
            // the delta opens with, and no more of it is looked at again.
            let fresh = held.split_at(scanned).1;
            *ws += fresh.len() - fresh.trim_start().len();
        }
        let rest = &held[*ws..];
        let tag = rest.starts_with("<think>");
        if !tag && !("<think>".starts_with(rest) && rest.len() < "<think>".len()) {
            // Answer text (or, under `Split`, thinking): the held prefix
            // with it, handed over once.
            return Start::Plain(Cow::Owned(std::mem::take(held)));
        }
        if tag {
            let after = rest["<think>".len()..].to_owned();
            held.clear();
            return Start::Span(after);
        }
        Start::Held
    }

    /// Routes a content delta under the inline-`<think>` rule (see `Inline`).
    ///
    /// A stream that opens with `<think>`, or — under `Split` — one whose
    /// template prefilled it, starts a thinking span. The span closes at
    /// `</think>`; text before it is thinking, text after it is the answer.
    /// A tag split across deltas is held back until it resolves.
    fn push_inline_text(&mut self, text: &str, events: &mut Vec<ResponseEvent>) {
        let owned;
        let text: &str = match self.resolve_stream_start(text) {
            Start::Held => return,
            Start::Span(after) => {
                self.inline_state = Inline::Thinking {
                    pending: String::new(),
                    emitted: false,
                    explicit: true,
                };
                owned = after;
                &owned
            }
            Start::Plain(buffer) => {
                // The stream's first text decides its start. Under `Split` it
                // is thinking — declared on the provider, or learned from this
                // deployment's streams; anywhere else the first sentence of a
                // deployment that does not prefill would be shown as thinking
                // until a `</think>` that never comes.
                if matches!(self.inline_state, Inline::Undecided { .. }) {
                    self.inline_state = if self.opens_thinking_span() {
                        Inline::Thinking {
                            pending: String::new(),
                            emitted: false,
                            explicit: false,
                        }
                    } else {
                        Inline::Answer
                    };
                }
                owned = buffer.into_owned();
                &owned
            }
        };
        let (explicit, mut buffer) = match &mut self.inline_state {
            Inline::Thinking {
                pending, explicit, ..
            } => (*explicit, std::mem::take(pending)),
            _ => {
                self.push_answer(text, events);
                return;
            }
        };
        // Thinking span: look for the closing tag, holding back a possible partial tag.
        buffer.push_str(text);
        if let Some(pos) = buffer.find("</think>") {
            let (thinking, after) = buffer.split_at(pos);
            let after = &after["</think>".len()..];
            self.inline_state = Inline::AfterTag {
                ws: after.trim().is_empty().then(|| after.to_owned()),
                explicit,
            };
            self.push_thinking_text(thinking, events);
            self.finish_inline_thinking(events);
            if !after.trim().is_empty() {
                self.push_plain_text(answer_after_tag(after), events);
            }
            return;
        }
        // No closing tag yet: emit what cannot be part of one, hold the rest.
        let hold = pending_tag_start(&buffer).unwrap_or(buffer.len());
        let (emit, held) = buffer.split_at(hold);
        self.push_thinking_text(emit, events);
        if let Inline::Thinking { pending, .. } = &mut self.inline_state {
            *pending = held.to_string();
        }
    }

    /// Answer text: the same prefix every Text event had before the fork —
    /// close a native reasoning item whose End has arrived (Chat keeps it
    /// open until then), then the message, which opens lazily so a held or
    /// thinking start opens none.
    fn push_answer(&mut self, text: &str, events: &mut Vec<ResponseEvent>) {
        let trimmed;
        let text: &str = if let Inline::AfterTag { ws, .. } = &mut self.inline_state
            && ws.is_some()
        {
            // Right after a closing tag the whitespace waits for the answer's
            // first character: the same bytes then give the same answer
            // however the server chunks them. Each delta alone says whether it
            // is still nothing but whitespace; what was held is not looked at
            // again.
            let mut seen = ws.take().unwrap_or_default();
            if text.trim().is_empty() {
                seen.push_str(text);
                *ws = Some(seen);
                return;
            }
            seen.push_str(text);
            trimmed = answer_after_tag(&seen).to_owned();
            &trimmed
        } else {
            text
        };
        finish_reasoning(self, events);
        self.open_text_item(events);
        self.push_plain_text(text, events);
    }

    fn push_thinking_text(&mut self, text: &str, events: &mut Vec<ResponseEvent>) {
        if text.is_empty() {
            return;
        }
        if let Inline::Thinking { emitted, .. } = &mut self.inline_state {
            *emitted = true;
        }
        // The span's item that is open, or a new one: the last was closed
        // where its message item ended.
        let item = match self.inline_open {
            Some(item) => item,
            None => {
                self.inline_item += 1;
                let item = self.inline_item;
                let id = inline_part_id(item);
                finish_text(self, events);
                self.reasoning_added(&id, events).ok();
                self.open_reasoning_parts.insert(id);
                self.inline_open = Some(item);
                item
            }
        };
        let index = self.reasoning.delta(inline_part_id(item), text);
        events.push(ResponseEvent::ReasoningContentDelta {
            delta: text.to_owned(),
            content_index: index as i64,
        });
    }

    /// Closes the inline span's open reasoning item with the text accumulated
    /// so far (no native block to complete it). The span itself may go on.
    fn finish_inline_thinking(&mut self, events: &mut Vec<ResponseEvent>) {
        let Some(item) = self.inline_open.take() else {
            return;
        };
        // Close the part without a native block: `finish_reasoning` builds
        // the item from the text the deltas accumulated.
        if self.open_reasoning_parts.remove(&inline_part_id(item)) {
            finish_reasoning(self, events);
        }
    }

    fn open_text_item(&mut self, events: &mut Vec<ResponseEvent>) {
        if self.text_item_id.is_some() {
            return;
        }
        // A new message item is a new block of answer text: the evidence it
        // shows is judged on its own (see `AnswerText`).
        self.answer_text.start_item();
        let id = self.new_segment(crate::hosted_replay::SegmentKind::Text);
        self.text_item_id = Some(id.clone());
        events.push(ResponseEvent::OutputItemAdded(ResponseItem::Message {
            id: Some(ResponseItemId::from_server(id)),
            role: "assistant".into(),
            content: vec![],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }));
    }

    /// Whether the thinking span never saw its closing tag.
    fn thinking_left_open(&self) -> bool {
        matches!(self.inline_state, Inline::Thinking { emitted: true, .. })
    }

    /// Whether a tag — not a template — opened the span, and it closed.
    fn explicit_span_closed(&self) -> bool {
        matches!(self.inline_state, Inline::AfterTag { explicit: true, .. })
    }

    /// Whether the inline thinking span closed, whoever opened it.
    fn span_closed(&self) -> bool {
        matches!(self.inline_state, Inline::AfterTag { .. })
    }

    /// Fork (2026-12-14): a split stream whose thinking span closed and
    /// nothing but whitespace followed it. The gateway answered with thinking
    /// alone (seen on m10092 at `low`/`high`/`xhigh`, `finish_reason: stop`);
    /// the answer is left empty as it came — nothing is recovered from the
    /// thinking, nothing is re-requested — but the cause is stated once on
    /// stderr, so an empty message is not mistaken for a split fault.
    fn reports_an_empty_answer_after_the_tag(&self) -> bool {
        self.inline == InlineThink::Split
            && self.span_closed()
            && self.text_buffer.trim().is_empty()
    }

    /// Fork (2026-12-12): what the finished stream showed about the
    /// deployment's opening `<think>` (see `crate::inline_think`). Only a
    /// candidate: the caller records it once the stream turned out complete,
    /// because a stream that fails its final checks — a tool call whose
    /// arguments never arrived — is no evidence either way.
    fn inline_evidence(&self) -> Option<(crate::inline_think::Key, Evidence)> {
        let key = self.inline_key.clone()?;
        // A stream that handed the tool layer arguments nothing can parse is
        // no evidence either way: the request that continues the turn can
        // fail on them, and a failed turn must not have taught anything.
        if self.tools.has_malformed_arguments() {
            return None;
        }
        match self.inline {
            InlineThink::Split => {
                // The deployment contradicted what was learned: the answer
                // was shown as thinking.
                self.thinking_left_open()
                    .then_some((key, Evidence::SplitMissed))
            }
            InlineThink::Observe => {
                // A tag the routing consumed at the stream's start is as much
                // an opening tag as one in the answer text.
                (!self.explicit_span_closed()
                    && !self.saw_native_reasoning
                    && self.answer_text.shows_a_lone_closing_tag())
                .then_some((key, Evidence::LoneClose))
            }
            InlineThink::Off => None,
        }
    }

    fn push_plain_text(&mut self, text: &str, events: &mut Vec<ResponseEvent>) {
        if text.is_empty() {
            return;
        }
        // The item opens first: the text is then read as part of it.
        self.open_text_item(events);
        if self.inline == InlineThink::Observe {
            self.answer_text.push(text);
        }
        self.text_buffer.push_str(text);
        events.push(ResponseEvent::OutputTextDelta(text.to_owned()));
    }

    /// A tool call or a native reasoning part ends the message item — and so
    /// does the end of the stream. Whatever a rule still holds belongs to the
    /// item that ends: nothing may be completed by the text of the next one.
    /// At the stream's end whitespace alone is left in place: it is the whole
    /// answer when nothing else ever came, and the caller shows it.
    fn end_message_item(&mut self, events: &mut Vec<ResponseEvent>, at_stream_end: bool) {
        /// What the ending item still holds, by state.
        enum Held {
            /// The stream's start is undecided: leading whitespace and maybe
            /// a beginning of `<think>`.
            Start(String),
            /// A possible beginning of `</think>`, held back inside the span.
            Thinking(String),
            /// No text: the start is decided and no span is open, or only
            /// whitespace after a closing tag — dropped here, since it is not
            /// the next item's separator or indentation.
            None,
        }
        let held = match &mut self.inline_state {
            Inline::Undecided { held, .. } if at_stream_end && held.trim().is_empty() => Held::None,
            Inline::Undecided { held, ws } => {
                let held = std::mem::take(held);
                *ws = 0;
                Held::Start(held)
            }
            Inline::Thinking { pending, .. } => Held::Thinking(std::mem::take(pending)),
            Inline::AfterTag { ws, .. } => {
                *ws = None;
                Held::None
            }
            Inline::Answer => Held::None,
        };
        // Text held at the boundary goes out before the call or the reasoning
        // it precedes — as answer text, or as thinking under `Split` — and
        // never as the first half of a tag the next item closes. Whitespace
        // alone carries nothing: it is dropped, and the start stays undecided.
        match held {
            Held::Start(held) if !held.trim().is_empty() => {
                if self.opens_thinking_span() {
                    self.inline_state = Inline::Thinking {
                        pending: String::new(),
                        emitted: false,
                        explicit: false,
                    };
                    self.push_thinking_text(&held, events);
                } else {
                    self.inline_state = Inline::Answer;
                    finish_reasoning(self, events);
                    self.open_text_item(events);
                    self.push_plain_text(&held, events);
                    // The held text is the message item that ends here: closed
                    // at once, so what follows the call or the reasoning opens
                    // its own.
                    finish_text(self, events);
                }
            }
            // It was thinking text after all.
            Held::Thinking(pending) => self.push_thinking_text(&pending, events),
            Held::Start(_) | Held::None => {}
        }
        // A thinking item ends here as every item does at a boundary; the
        // span stays open, and thinking that follows continues in a new item.
        // Nothing may arrive for it after its `Done`.
        self.finish_inline_thinking(events);
    }

    fn tool_position(&mut self, id: &str, events: &mut Vec<ResponseEvent>) {
        self.end_message_item(events, false);
        if !self.open_reasoning_parts.is_empty()
            && let Some(reasoning_id) = &self.reasoning_item_id
            && !self.deferred_reasoning.contains_key(reasoning_id)
        {
            self.deferred_reasoning.insert(reasoning_id.clone(), None);
            self.suffix
                .push(DeferredOutput::Reasoning(reasoning_id.clone()));
        }
        finish_reasoning(self, events);
        finish_text(self, events);
        self.suffix
            .extend(events.drain(..).map(Box::new).map(DeferredOutput::Event));
        if self.tool_positions.insert(id.to_string()) {
            let segment_id = self.new_segment(crate::hosted_replay::SegmentKind::Tool);
            self.tool_segment_ids.insert(id.to_string(), segment_id);
            self.suffix.push(DeferredOutput::Tool(id.to_string()));
        }
    }
}

/// A stream part's correlation key: parts are stream-local positions, used
/// only to correlate growth events with their `End` within one attempt.
fn part_key(part: Part) -> String {
    part.index().to_string()
}

pub(crate) fn rig_event_to_response_events(
    event: Item<StreamEvent>,
    pending: &mut PendingRigMessage,
) -> Result<Vec<ResponseEvent>, ApiError> {
    if pending.completed {
        return Ok(Vec::new());
    }
    let mut events = Vec::new();
    match event {
        Item::Event(StreamEvent::Text { text, .. }) => {
            // Fork (2026-12-11/12): a text delta may be answer text or
            // thinking (an explicit tag at the stream's start, or a prefilled
            // template), and the stream's first characters may have to wait
            // for the next delta. The routing decides and opens the item it
            // needs; answer text closes a ready native reasoning item first.
            pending.push_inline_text(&text, &mut events);
        }
        Item::Event(StreamEvent::Reasoning { part, text }) => {
            let id = part_key(part);
            if !pending.active_reasoning_parts.contains(&id) {
                finish_text(pending, &mut events);
            }
            pending.reasoning_added(&id, &mut events)?;
            let index = pending.reasoning.delta(id, &text);
            events.push(ResponseEvent::ReasoningContentDelta {
                delta: text,
                content_index: index as i64,
            });
        }
        Item::Event(StreamEvent::Arguments { part, json }) => {
            let id = part_key(part);
            pending.tool_position(&id, &mut events);
            pending.tools.delta(id, &json)?;
        }
        Item::Event(StreamEvent::Start {
            kind: PartKind::Reasoning,
            part,
            ..
        }) => {
            finish_text(pending, &mut events);
            let id = part_key(part);
            pending.reasoning_added(&id, &mut events)?;
            pending.open_reasoning_parts.insert(id);
        }
        Item::Event(StreamEvent::Start {
            kind: PartKind::ToolCall,
            part,
            name,
            ..
        }) => {
            // A tool part opens once its tool is named; argument fragments
            // may follow. Opening the position here keeps the deferred tool
            // ordering stable even when no fragment ever arrives.
            let id = part_key(part);
            pending.tool_position(&id, &mut events);
            // Fork (2026-12-14): the name is not an argument, so it may be
            // published now while the call itself stays buffered until the
            // terminal. `start_id` is the segment id the call's
            // `OutputItemAdded` will carry, so core can link the two. This
            // must return directly: the tail gate below would defer it.
            if let (Some(name), Some(start_id)) = (name, pending.tool_segment_ids.get(&id).cloned())
            {
                return Ok(vec![ResponseEvent::ToolCallStarted {
                    start_id,
                    name: name.to_string(),
                }]);
            }
        }
        Item::Event(StreamEvent::End { part, content }) => {
            match content {
                rig_core::completion::message::AssistantContent::Text(_) => {
                    // Deltas already streamed the text; the completed content
                    // confirms the accumulated buffer.
                }
                rig_core::completion::message::AssistantContent::Reasoning(reasoning) => {
                    let id = part_key(part);
                    if !pending.active_reasoning_parts.contains(&id) {
                        finish_text(pending, &mut events);
                    }
                    pending.reasoning_added(&id, &mut events)?;
                    pending.open_reasoning_parts.remove(&id);
                    pending.reasoning.complete(id, reasoning);
                }
                rig_core::completion::message::AssistantContent::ToolCall(call) => {
                    let id = part_key(part);
                    pending.tool_position(&id, &mut events);
                    pending.tools.complete(id, call)?;
                }
                // Images and opaque provider items have no Codex item here.
                _ => {}
            }
        }
        Item::Event(StreamEvent::Start { .. }) => {}
        Item::Unknown(unknown) => {
            tracing::debug!(?unknown, "Ignoring unmodeled Rig stream item")
        }
    }
    if !pending.completed && !pending.suffix.is_empty() {
        pending
            .suffix
            .extend(events.into_iter().map(Box::new).map(DeferredOutput::Event));
        return Ok(Vec::new());
    }
    Ok(events)
}

fn finish_reasoning(pending: &mut PendingRigMessage, events: &mut Vec<ResponseEvent>) {
    // Chat keeps its reasoning part open while answer text or tools stream.
    // Only End carries the authoritative native reasoning item for replay.
    if !pending.open_reasoning_parts.is_empty() {
        return;
    }
    if let Some((content, encoded)) = pending.reasoning.finish(&pending.source) {
        pending
            .closed_reasoning_parts
            .extend(pending.active_reasoning_parts.drain());
        let id = pending.reasoning_item_id.take();
        let event = ResponseEvent::OutputItemDone(ResponseItem::Reasoning {
            id: id.clone().map(ResponseItemId::from_server),
            summary: vec![],
            content: Some(content),
            encrypted_content: Some(encoded),
            internal_chat_message_metadata_passthrough: None,
        });
        if let Some(slot) = id.and_then(|id| pending.deferred_reasoning.get_mut(&id)) {
            *slot = Some(event);
        } else {
            events.push(event);
        }
    }
}

fn finish_text(pending: &mut PendingRigMessage, events: &mut Vec<ResponseEvent>) {
    if let Some(id) = pending.text_item_id.take() {
        events.push(ResponseEvent::OutputItemDone(ResponseItem::Message {
            id: Some(ResponseItemId::from_server(id)),
            role: "assistant".into(),
            content: vec![ContentItem::OutputText {
                text: std::mem::take(&mut pending.text_buffer),
                annotations: None,
                logprobs: None,
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }));
    }
}

/// Flushes a PAUSED attempt's content without a Completed terminal: the
/// turn continues via bridge-internal re-request (see stream.rs), and the
/// concatenated events of all attempts form the user-visible turn.
pub(crate) fn paused_final_events(
    terminal: StreamTerminal,
    pending: &mut PendingRigMessage,
) -> Result<Vec<ResponseEvent>, ApiError> {
    let mut events = finish_pending_output(pending)?;
    if let Some(model) = terminal.model {
        events.push(ResponseEvent::ServerModel(model));
    }
    Ok(events)
}

/// Maps rig's normalized usage to a presence-preserving report.
///
/// 0.44 reports counters as `Option`: `None` is unreported, `Some(0)` an
/// explicit zero, so both survive as claimed counters.
fn rig_usage_report(usage: &RigUsage) -> Option<ReportedResponseUsage> {
    let counter = |value: Option<u64>| value.and_then(|value| i64::try_from(value).ok());
    let counts = ReportedUsageCounters {
        input_tokens: counter(usage.input_tokens),
        cached_input_tokens: counter(usage.cached_input_tokens),
        cache_write_input_tokens: counter(usage.cache_creation_input_tokens),
        output_tokens: counter(usage.output_tokens),
        reasoning_output_tokens: counter(usage.reasoning_tokens),
        // Rig may derive this value; raw wire presence is required before
        // it can be claimed as a provider-reported total.
        total_tokens: None,
    };
    ReportedResponseUsage::from_counters(counts)
}

pub(crate) fn handle_stream_terminal(
    terminal: StreamTerminal,
    pending: &mut PendingRigMessage,
) -> Result<Vec<ResponseEvent>, ApiError> {
    // Match native Responses' response.incomplete behavior. Never publish
    // executable tool Done items from a truncated or unsupported terminal.
    let mut truncated_tools = Vec::new();
    let mut text_continuation = false;
    let mut continuation_payload = codex_protocol::models::OutputContinuationPayload::default();
    let end_turn = match terminal.finish_reason.as_ref() {
        Some(FinishReason::Stop) => Some(true),
        Some(FinishReason::ToolCalls) => Some(false),
        Some(FinishReason::Other(reason)) if reason == "model_context_window_exceeded" => {
            return Err(ApiError::ContextWindowExceeded);
        }
        // Same terminal-budget semantics as the native Responses decoder:
        // exhausting the caller-selected output cap is a configuration
        // condition, not a transport failure — retrying the same budget is
        // another paid sample, so the error is non-retryable and names the
        // fix. Partial output already streamed stays visible.
        Some(FinishReason::Length) => {
            // A cap cannot confirm pending tool calls or promote partial
            // content into ordinary completed history. Already-delivered
            // deltas stay visible; durable diagnostics require their own
            // bounded, explicitly partial representation.
            if pending.tools.has_cut_tools() {
                // Recoverable shape: a tool call was cut mid-arguments. Never
                // execute any buffered call from this sampling; instead hand
                // the model a bounded invalid-tool error and continue the
                // same turn so it can split the work into smaller calls.
                truncated_tools = pending.tools.take_for_length_terminal();
                Some(false)
            } else if !pending.tools.has_buffered_calls() && pending.text_item_id.is_some() {
                // Plain text cut by the cap: the streamed text is finalized
                // as it stands and the same turn may continue (see the marker
                // item below, which carries the usage report so core can
                // still fail with exact accounting when continuation is
                // disabled). Nothing is recovered from the cut itself.
                text_continuation = true;
                continuation_payload = codex_protocol::models::OutputContinuationPayload {
                    response_id: terminal.response_id.clone(),
                    reported_usage: pending
                        .wire_reported_usage
                        .clone()
                        .or_else(|| rig_usage_report(&terminal.usage)),
                };
                Some(false)
            } else {
                // Complete calls that the cap still cannot confirm execute
                // nothing; the turn ends with the structured output-limit error.
                return Err(ApiError::CapExhausted {
                    message: "Output token limit reached; increase max_tokens before retrying"
                        .to_string(),
                    response_id: terminal.response_id.clone(),
                    reported_usage: pending
                        .wire_reported_usage
                        .take()
                        .or_else(|| rig_usage_report(&terminal.usage)),
                });
            }
        }
        // The native Responses decoder classifies content_filter distinctly.
        Some(FinishReason::ContentFilter) => return Err(ApiError::ContentFilter),
        Some(reason @ FinishReason::Other(_)) => {
            return Err(ApiError::Stream(format!(
                "Incomplete Rig response, reason: {reason:?}"
            )));
        }
        // `FinishReason` is non-exhaustive upstream; an unmodeled reason
        // ends the turn the same way an unsupported one does.
        Some(_) => {
            return Err(ApiError::Stream(
                "Incomplete Rig response, reason: unsupported".into(),
            ));
        }
        None => None,
    };
    // The continuation marker precedes the text Done on purpose: when core
    // does not continue (feature off, budget spent) it fails at the marker,
    // so the cut text is never finalized into an ordinary message or history
    // — exactly the pre-continuation cap behavior. When core does continue,
    // the text right after it is recorded as the trailing assistant message.
    let mut events = Vec::new();
    if text_continuation {
        events.push(ResponseEvent::OutputItemDone(
            text_continuation_marker_item(continuation_payload),
        ));
    }
    events.extend(finish_pending_output(pending)?);
    if !truncated_tools.is_empty() {
        events.push(ResponseEvent::OutputItemDone(truncated_tool_call_item(
            truncated_tools,
        )));
    }
    if pending.reports_an_empty_answer_after_the_tag() {
        eprintln!(
            "nuwax-harness: the model's inline <think> span closed with no answer after it (model: {}); \
             the gateway returned thinking only — shown as it came, nothing is recovered",
            terminal.model.clone().unwrap_or_default()
        );
    }
    // What the stream showed is evidence only once the stream is complete —
    // and only as it stands after the end-of-stream flush: a split stream
    // that was nothing but a partial closing tag has its held text flushed
    // to reasoning here, and that empty answer is what contradicts what was
    // learned. Every check has passed by now, so nothing below can fail.
    let evidence = pending.inline_evidence();
    if let Some(model) = terminal.model {
        events.push(ResponseEvent::ServerModel(model));
    }
    let token_usage = terminal
        .usage
        .is_reported()
        .then(|| map_usage(&terminal.usage));
    events.push(ResponseEvent::Completed {
        // One completion identifier for both wires, never a transport
        // request ID.
        response_id: terminal.response_id.unwrap_or_default(),
        token_usage,
        usage_metadata: None,
        end_turn,
    });
    pending.completed = true;
    if let Some((key, evidence)) = evidence {
        crate::inline_think::record(&key, evidence);
    }
    Ok(events)
}

/// The synthetic item telling core this sampling ended on the output cap
/// with plain text only. Core records and shows nothing of it; it only
/// continues the turn with a transient instruction, or fails with the
/// carried response id / usage report when continuation is disabled.
/// `unreachable!` is sound: the payload is a plain data struct.
fn text_continuation_marker_item(
    payload: codex_protocol::models::OutputContinuationPayload,
) -> ResponseItem {
    let mut content = vec![ContentItem::OutputText {
        text: OUTPUT_CONTINUATION_MARKER.to_string(),
        annotations: None,
        logprobs: None,
    }];
    if payload != codex_protocol::models::OutputContinuationPayload::default() {
        let encoded = serde_json::to_string(&payload)
            .unwrap_or_else(|error| unreachable!("OutputContinuationPayload serializes: {error}"));
        content.push(ContentItem::OutputText {
            text: encoded,
            annotations: None,
            logprobs: None,
        });
    }
    ResponseItem::Message {
        id: None,
        role: "developer".into(),
        content,
        phase: None,
        internal_chat_message_metadata_passthrough: None,
        encrypted_content: None,
        status: None,
    }
}

fn truncated_tool_call_item(tools: Vec<crate::response_tools::LengthTerminalTool>) -> ResponseItem {
    let details = tools
        .iter()
        .map(|tool| {
            if tool.arguments_truncated {
                format!(
                    "{} (arguments truncated after {} bytes)",
                    tool.tool_name, tool.raw_bytes
                )
            } else {
                format!(
                    "{} (not executed because the response hit its output limit)",
                    tool.tool_name
                )
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    let error = format!(
        "Output token limit reached. The following tool calls from this response were not \
         executed: {details}. Retry with smaller tool calls; split long writes into chunks."
    );
    let call_id = tools
        .first()
        .map(|tool| tool.call_id.clone())
        .unwrap_or_else(|| "truncated_tool_call".to_string());
    let arguments = serde_json::json!({
        TRUNCATED_TOOL_CALL_MARKER: true,
        "tools": tools.iter().map(|tool| tool.tool_name.clone()).collect::<Vec<_>>(),
        "error": error,
    })
    .to_string();
    ResponseItem::FunctionCall {
        encrypted_content: None,
        status: None,
        id: None,
        name: TRUNCATED_TOOL_CALL_NAME.to_string(),
        namespace: None,
        arguments,
        encrypted_function_args: None,
        call_id,
        internal_chat_message_metadata_passthrough: None,
    }
}

fn finish_pending_output(pending: &mut PendingRigMessage) -> Result<Vec<ResponseEvent>, ApiError> {
    // Fork (2026-12-11/12): what the inline `<think>` state still holds is
    // settled with the stream — before the unconfirmed-reasoning guard, which
    // only concerns rig's own parts.
    let mut inline_events = Vec::new();
    // Settled as at any item boundary: a half tag held inside the span was
    // thinking text, whitespace after a closing tag is dropped, and a held
    // stream start is answer text — thinking under `Split`.
    pending.end_message_item(&mut inline_events, true);
    match &mut pending.inline_state {
        // Only whitespace ever came: it is the answer, shown as it arrived.
        // It does not settle the start: a paused attempt may end with nothing
        // else, and the tag can still open the next one.
        Inline::Undecided { held, .. } => {
            let held = std::mem::take(held);
            if !held.is_empty() {
                finish_reasoning(pending, &mut inline_events);
                pending.open_text_item(&mut inline_events);
                pending.push_plain_text(&held, &mut inline_events);
            }
            pending.inline_state = Inline::Undecided {
                held: String::new(),
                ws: 0,
            };
        }
        // A span still open closes here. It has no native block to confirm it.
        Inline::Thinking { .. } => pending.finish_inline_thinking(&mut inline_events),
        Inline::AfterTag { .. } | Inline::Answer => {}
    }
    if !pending.open_reasoning_parts.is_empty() {
        return Err(ApiError::Stream(
            "stream ended with unconfirmed reasoning".into(),
        ));
    }
    let mut tool_events = pending.tools.finish()?;
    let mut events = inline_events;
    finish_reasoning(pending, &mut events);
    finish_text(pending, &mut events);
    if !pending.suffix.is_empty() {
        pending
            .suffix
            .extend(events.drain(..).map(Box::new).map(DeferredOutput::Event));
        for item in std::mem::take(&mut pending.suffix) {
            match item {
                DeferredOutput::Event(event) => events.push(*event),
                DeferredOutput::Reasoning(id) => {
                    let event = pending
                        .deferred_reasoning
                        .remove(&id)
                        .flatten()
                        .ok_or_else(|| ApiError::Stream("missing completed reasoning".into()))?;
                    events.push(event);
                }
                DeferredOutput::Tool(id) => {
                    if let Some(mut call) = tool_events.remove(&id) {
                        if let Some(segment_id) = pending.tool_segment_ids.get(&id) {
                            for event in &mut call {
                                match event {
                                    ResponseEvent::OutputItemAdded(
                                        ResponseItem::FunctionCall { id, .. }
                                        | ResponseItem::CustomToolCall { id, .. },
                                    )
                                    | ResponseEvent::OutputItemDone(
                                        ResponseItem::FunctionCall { id, .. }
                                        | ResponseItem::CustomToolCall { id, .. },
                                    ) => {
                                        *id = Some(ResponseItemId::from_server(segment_id.clone()));
                                    }
                                    ResponseEvent::ToolCallInputDelta { item_id, .. } => {
                                        *item_id = segment_id.clone();
                                    }
                                    _ => {}
                                }
                            }
                        }
                        events.extend(call);
                    }
                }
            }
        }
    }
    Ok(events)
}

pub(crate) fn map_usage(usage: &RigUsage) -> TokenUsage {
    // 0.44's `input_tokens` already includes cached and cache-written input
    // for every provider, so the total never re-adds them.
    let input_tokens = usage.input_tokens.unwrap_or_default();
    let output_tokens = usage.output_tokens.unwrap_or_default();
    let total = usage
        .total_tokens
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));
    let count = |value: Option<u64>| i64::try_from(value.unwrap_or_default()).unwrap_or(i64::MAX);
    TokenUsage {
        input_tokens: count(usage.input_tokens),
        cached_input_tokens: count(usage.cached_input_tokens),
        cache_write_input_tokens: count(usage.cache_creation_input_tokens),
        output_tokens: count(Some(output_tokens)),
        reasoning_output_tokens: count(usage.reasoning_tokens),
        total_tokens: i64::try_from(total).unwrap_or(i64::MAX),
        codex_rollout_budget_units: None,
    }
}

#[cfg(test)]
#[path = "convert_response_tests.rs"]
mod tests;
