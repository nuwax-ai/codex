//! Rig stream events to the Codex item lifecycle.
use std::borrow::Cow;

use crate::inline_think::{Evidence, InlineThink};
use codex_api::ApiError;
use codex_api::ResponseEvent;
use codex_protocol::ResponseItemId;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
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
    /// Fork (2026-12-11): a template-prefilled `<think>` block arriving as
    /// ordinary content. `true` from the first text delta until the closing
    /// `</think>` is seen (or the stream ends); text in that span is routed to
    /// a Reasoning item instead of the message.
    inline_thinking: bool,
    inline_thinking_decided: bool,
    /// Fork (2026-12-12): how the deployment's template treats the opening
    /// `<think>` tag (see `crate::inline_think`). `Split` enables the
    /// prefilled rule — declared on the provider, or learned from the
    /// deployment's own streams; `Observe` passes the stream through and
    /// records what it showed. An explicit tag at the very start of the
    /// stream opens a span in both.
    inline: InlineThink,
    /// What this stream is evidence for (deployment + model + thinking knobs).
    inline_key: Option<crate::inline_think::Key>,
    /// `Split`: the closing tag was found, and some thinking was emitted.
    inline_closed: bool,
    inline_emitted: bool,
    /// A thinking span already opened in this stream (explicit or prefilled).
    span_opened: bool,
    /// Non-whitespace answer text was emitted: the stream's start is decided.
    answer_started: bool,
    /// The routing saw an explicit tag open the span (not the scanner).
    saw_explicit_open: bool,
    /// Stream start: text whose role is not decided yet — leading
    /// whitespace, and a possible beginning of `<think>` split across deltas.
    start_hold: String,
    /// How many leading bytes of `start_hold` are known to be whitespace.
    /// Only bytes beyond it are ever looked at again.
    start_ws: usize,
    /// After a closing tag: the whitespace seen so far is held until the
    /// answer's first character shows whether it is the separator or the
    /// answer's own indentation (see `answer_after_tag`). `after_tag_ws_only`
    /// says whether nothing but whitespace has arrived yet, so that is
    /// decided from each delta alone.
    trim_after_tag: bool,
    after_tag_ws: String,
    after_tag_ws_only: bool,
    /// `Observe`: a native reasoning part arrived, and `scan` watches the
    /// passed-through text for the tags in code context.
    saw_native_reasoning: bool,
    scan: crate::inline_think::TagScan,
    /// Holds text that might be the start of a `</think>` tag split across deltas.
    inline_pending_tag: String,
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

/// The reasoning part id for a template-prefilled inline `<think>` span.
const INLINE_THINKING_PART_ID: &str = "inline-think";

/// What the stream's start turned out to be (see `resolve_stream_start`).
enum Start<'a> {
    /// A possible beginning of `<think>`: wait for the next delta.
    Held,
    /// The stream opens with an explicit tag; the text after it.
    Span(String),
    /// Text to route: the answer, or thinking under `Split`.
    Plain(std::borrow::Cow<'a, str>),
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
            inline_thinking: false,
            inline_thinking_decided: false,
            inline: InlineThink::Off,
            inline_key: None,
            inline_closed: false,
            inline_emitted: false,
            span_opened: false,
            answer_started: false,
            saw_explicit_open: false,
            start_hold: String::new(),
            start_ws: 0,
            trim_after_tag: false,
            after_tag_ws: String::new(),
            after_tag_ws_only: false,
            saw_native_reasoning: false,
            scan: crate::inline_think::TagScan::default(),
            inline_pending_tag: String::new(),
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
        if id != INLINE_THINKING_PART_ID {
            self.saw_native_reasoning = true;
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
        if self.inline == InlineThink::Off || self.span_opened || self.answer_started {
            return Start::Plain(Cow::Borrowed(text));
        }
        let scanned = self.start_hold.len();
        self.start_hold.push_str(text);
        if self.start_ws == scanned {
            // Everything before this delta was whitespace: so is whatever
            // the delta opens with, and no more of it is looked at again.
            let fresh = self.start_hold.split_at(scanned).1;
            self.start_ws += fresh.len() - fresh.trim_start().len();
        }
        let rest = &self.start_hold[self.start_ws..];
        let tag = rest.starts_with("<think>");
        if !tag && !("<think>".starts_with(rest) && rest.len() < "<think>".len()) {
            // Answer text (or, under `Split`, thinking): the held prefix
            // with it, handed over once.
            self.start_ws = 0;
            return Start::Plain(Cow::Owned(std::mem::take(&mut self.start_hold)));
        }
        if tag {
            self.start_ws = 0;
            let after = rest["<think>".len()..].to_owned();
            self.start_hold.clear();
            return Start::Span(after);
        }
        Start::Held
    }

    /// Routes a content delta under the inline-`<think>` rule (see the field).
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
                self.inline_thinking = true;
                self.inline_thinking_decided = true;
                self.span_opened = true;
                self.saw_explicit_open = true;
                owned = after;
                &owned
            }
            Start::Plain(buffer) => {
                if !self.inline_thinking && !self.inline_thinking_decided {
                    // Only when declared on the provider or learned from this
                    // deployment's streams: for a deployment that does not
                    // prefill, the first sentence would otherwise be shown as
                    // thinking until a `</think>` that never comes.
                    if self.opens_thinking_span() {
                        self.inline_thinking = true;
                        self.span_opened = true;
                    } else {
                        self.inline_thinking_decided = true;
                    }
                }
                owned = buffer.into_owned();
                &owned
            }
        };
        if !self.inline_thinking {
            // Right after a closing tag, the whitespace waits for the answer's
            // first character: the same bytes then give the same answer
            // however the server chunks them.
            let trimmed;
            let text: &str = if self.trim_after_tag {
                // Still nothing but whitespace: this delta alone says so, and
                // what was held is not looked at again.
                if self.after_tag_ws_only && text.trim().is_empty() {
                    self.after_tag_ws.push_str(text);
                    return;
                }
                self.trim_after_tag = false;
                self.after_tag_ws_only = false;
                let mut held = std::mem::take(&mut self.after_tag_ws);
                held.push_str(text);
                trimmed = answer_after_tag(&held).to_owned();
                &trimmed
            } else {
                text
            };
            // Answer text: the same prefix every Text event had before the
            // fork — close a native reasoning item whose End has arrived
            // (Chat keeps it open until then), then the message, which opens
            // lazily so a held or thinking start opens none.
            finish_reasoning(self, events);
            self.open_text_item(events);
            self.push_plain_text(text, events);
            return;
        }
        // Thinking span: look for the closing tag, holding back a possible partial tag.
        let mut buffer = std::mem::take(&mut self.inline_pending_tag);
        buffer.push_str(text);
        if let Some(pos) = buffer.find("</think>") {
            let (thinking, after) = buffer.split_at(pos);
            self.inline_thinking_decided = true;
            self.inline_thinking = false;
            self.inline_closed = true;
            self.inline_pending_tag.clear();
            self.push_thinking_text(thinking, events);
            self.finish_inline_thinking(events);
            let after = &after["</think>".len()..];
            if after.trim().is_empty() {
                // Only whitespace so far: separator or indentation is decided
                // by the answer's first character, in this delta or a later one.
                self.trim_after_tag = true;
                self.after_tag_ws = after.to_owned();
                self.after_tag_ws_only = true;
            } else {
                self.push_plain_text(answer_after_tag(after), events);
            }
            return;
        }
        // No closing tag yet: emit what cannot be part of one, hold the rest.
        let hold = pending_tag_start(&buffer).unwrap_or(buffer.len());
        let (emit, held) = buffer.split_at(hold);
        self.push_thinking_text(emit, events);
        self.inline_pending_tag = held.to_string();
    }

    fn push_thinking_text(&mut self, text: &str, events: &mut Vec<ResponseEvent>) {
        if text.is_empty() {
            return;
        }
        self.inline_emitted = true;
        let id = INLINE_THINKING_PART_ID.to_string();
        if !self.active_reasoning_parts.contains(&id) {
            finish_text(self, events);
            self.reasoning_added(&id, events).ok();
            self.open_reasoning_parts.insert(id.clone());
        }
        let index = self.reasoning.delta(id, text);
        events.push(ResponseEvent::ReasoningContentDelta {
            delta: text.to_owned(),
            content_index: index as i64,
        });
    }

    /// Ends an inline thinking span: the reasoning item is closed with the
    /// text accumulated so far (no native block to complete it).
    fn finish_inline_thinking(&mut self, events: &mut Vec<ResponseEvent>) {
        let id = INLINE_THINKING_PART_ID.to_string();
        // Close the part without a native block: `finish_reasoning` builds
        // the item from the text the deltas accumulated.
        if self.open_reasoning_parts.remove(&id) {
            finish_reasoning(self, events);
        }
    }

    fn open_text_item(&mut self, events: &mut Vec<ResponseEvent>) {
        if self.text_item_id.is_some() {
            return;
        }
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

    /// Fork (2026-12-12): reports what the finished stream showed about the
    /// deployment's opening `<think>` (see `crate::inline_think`). Called once
    /// a stream reaches its natural end; a truncated or failed one is no
    /// evidence either way.
    fn report_inline_evidence(&mut self) {
        let Some(key) = self.inline_key.clone() else {
            return;
        };
        match self.inline {
            InlineThink::Split => {
                if self.inline_emitted && !self.inline_closed {
                    crate::inline_think::record(&key, Evidence::SplitMissed);
                }
            }
            InlineThink::Observe => {
                self.scan.finish();
                // A tag the routing consumed at the stream's start is as much
                // an opening tag as one the scanner finds in answer text.
                if self.scan.saw_close()
                    && !self.scan.saw_open()
                    && !self.saw_explicit_open
                    && !self.saw_native_reasoning
                {
                    crate::inline_think::record(&key, Evidence::LoneClose);
                }
            }
            InlineThink::Off => {}
        }
    }

    fn push_plain_text(&mut self, text: &str, events: &mut Vec<ResponseEvent>) {
        if text.is_empty() {
            return;
        }
        if self.inline == InlineThink::Observe {
            self.scan.push(text);
        }
        if !text.trim().is_empty() {
            self.answer_started = true;
        }
        self.open_text_item(events);
        self.text_buffer.push_str(text);
        events.push(ResponseEvent::OutputTextDelta(text.to_owned()));
    }

    fn tool_position(&mut self, id: &str, events: &mut Vec<ResponseEvent>) {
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
            ..
        }) => {
            // A tool part opens once its tool is named; argument fragments
            // may follow. Opening the position here keeps the deferred tool
            // ordering stable even when no fragment ever arrives.
            let id = part_key(part);
            pending.tool_position(&id, &mut events);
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
    pending.report_inline_evidence();
    let mut events = finish_pending_output(pending)?;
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
    Ok(events)
}

fn finish_pending_output(pending: &mut PendingRigMessage) -> Result<Vec<ResponseEvent>, ApiError> {
    // Fork (2026-12-11): a still-open inline `<think>` span closes with the
    // stream; any held partial tag was ordinary thinking text after all. It
    // has no native block to confirm it, so it is closed here, before the
    // unconfirmed-reasoning guard that only concerns rig's own parts.
    let mut inline_events = Vec::new();
    // A held beginning of `<think>` that never resolved was answer text.
    if !pending.start_hold.is_empty() {
        let held = std::mem::take(&mut pending.start_hold);
        finish_reasoning(pending, &mut inline_events);
        pending.open_text_item(&mut inline_events);
        pending.push_plain_text(&held, &mut inline_events);
    }
    // Nothing but whitespace followed the closing tag: there is no answer.
    pending.trim_after_tag = false;
    pending.after_tag_ws.clear();
    pending.after_tag_ws_only = false;
    pending.start_ws = 0;
    if pending.inline_thinking {
        let held = std::mem::take(&mut pending.inline_pending_tag);
        if !held.is_empty() {
            let id = INLINE_THINKING_PART_ID.to_string();
            if !pending.active_reasoning_parts.contains(&id) {
                pending.reasoning_added(&id, &mut inline_events).ok();
                pending.open_reasoning_parts.insert(id.clone());
            }
            let index = pending.reasoning.delta(id, &held);
            inline_events.push(ResponseEvent::ReasoningContentDelta {
                delta: held,
                content_index: index as i64,
            });
        }
        pending.finish_inline_thinking(&mut inline_events);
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
