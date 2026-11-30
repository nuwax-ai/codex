//! Fork (nuwax-codex): per-turn tool-loop detection.
//!
//! A model that keeps emitting the *same* failing call burns tokens without making
//! progress. This module counts consecutive model responses that produce the same
//! deterministic, argument-level tool error and lets the dispatch path block the
//! call once the pattern is unmistakable.
//!
//! Design constraints that shaped it:
//!
//! - **Only classified errors count.** Execution failures (non-zero exit, timeouts,
//!   sandbox denials) and user rejections repeat for legitimate reasons; they never
//!   reach this module.
//! - **One count per response.** Several identical calls inside one response are a
//!   single data point, not several.
//! - **The fingerprint is stable.** It hashes the tool name, the canonical arguments
//!   and the execution environment (cwd + sandbox), never mutable state, so editing a
//!   file between attempts changes the fingerprint only through the arguments the
//!   model sends.
//! - **State is per turn and process-local.** Keyed by the turn id, dropped when the
//!   turn ends; nothing is persisted, so a resumed session starts clean.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::OnceLock;

use codex_config::config_toml::LoopDetectionMode;
use codex_tools::ToolPayload;

/// Consecutive identical failures after which the model is warned (not yet blocked).
pub(crate) const NUDGE_THRESHOLD: u32 = 3;
/// Consecutive identical failures after which the next call is blocked before it runs.
pub(crate) const BLOCK_THRESHOLD: u32 = 5;
/// Upper bound on tracked fingerprints per turn; a loop detector must not grow forever.
const MAX_TRACKED: usize = 64;
/// Upper bound on live turn detectors; the least recently used one is evicted first.
const MAX_TRACKED_TURNS: usize = 64;

/// Advisory appended to the tool result when the same call keeps failing.
pub(crate) fn nudge_note() -> String {
    format!(
        "Note: the previous {} identical calls failed with the same error. Change the \
         arguments or take a different approach; repeating this call unchanged will be \
         blocked.",
        NUDGE_THRESHOLD - 1
    )
}

/// Appends an advisory to a tool result the model will read.
pub(crate) fn append_nudge_note(envelope: &mut codex_history::ResponseItemEnvelope, note: &str) {
    use codex_protocol::models::FunctionCallOutputBody;
    use codex_protocol::models::FunctionCallOutputContentItem;
    use codex_protocol::models::ResponseItem;

    fn append(body: &mut FunctionCallOutputBody, note: &str) {
        match body {
            FunctionCallOutputBody::Text(text) => {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(note);
            }
            FunctionCallOutputBody::ContentItems(items) => {
                items.push(FunctionCallOutputContentItem::InputText {
                    text: note.to_string(),
                });
            }
        }
    }

    match &mut envelope.item {
        ResponseItem::FunctionCallOutput { output, .. } => append(&mut output.body, note),
        ResponseItem::CustomToolCallOutput { output, .. } => append(&mut output.body, note),
        _ => {}
    }
}

/// Message returned to the model in place of a blocked call.
pub(crate) fn blocked_message() -> String {
    format!(
        "Not executed: tool-loop detection stopped this call because the identical call \
         (same tool, same arguments, same directory) already failed {} times in a row. \
         Change the arguments or take a different approach.",
        BLOCK_THRESHOLD - 1
    )
}

/// What the dispatch path should do with one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DispatchAction {
    /// Run the call normally.
    Allow,
    /// Run it, but tell the model this exact call keeps failing.
    Nudge,
    /// Do not run it; answer with the block message instead.
    Block,
}

#[derive(Debug, Clone, Copy, Default)]
struct Entry {
    consecutive: u32,
    last_response: u64,
}

#[derive(Debug)]
pub(crate) struct ToolLoopDetector {
    mode: LoopDetectionMode,
    response: u64,
    entries: HashMap<String, Entry>,
    recorded_this_response: HashSet<String>,
    blocked_this_response: usize,
    dispatched_this_response: usize,
    nudged_this_response: usize,
    /// Used to evict the least recently used turn when the registry is full.
    last_touched: std::time::Instant,
}

impl ToolLoopDetector {
    pub(crate) fn new(mode: LoopDetectionMode) -> Self {
        Self {
            mode,
            response: 0,
            entries: HashMap::new(),
            recorded_this_response: HashSet::new(),
            blocked_this_response: 0,
            dispatched_this_response: 0,
            nudged_this_response: 0,
            last_touched: std::time::Instant::now(),
        }
    }

    pub(crate) fn mode(&self) -> LoopDetectionMode {
        self.mode
    }

    /// Starts tracking a new model response.
    pub(crate) fn begin_response(&mut self) {
        self.response += 1;
        self.recorded_this_response.clear();
        self.blocked_this_response = 0;
        self.dispatched_this_response = 0;
        self.nudged_this_response = 0;
    }

    /// Records that the last response produced `fingerprint` as a classified error.
    ///
    /// Several identical calls in one response count once: the body of the evidence is
    /// the response, not the call.
    pub(crate) fn record_error(&mut self, fingerprint: &str) {
        if self.mode == LoopDetectionMode::Off {
            return;
        }
        if !self.recorded_this_response.insert(fingerprint.to_string()) {
            return;
        }
        if self.entries.len() >= MAX_TRACKED && !self.entries.contains_key(fingerprint) {
            // Keep the map bounded without an LRU: drop the entry that was last seen
            // longest ago. A loop makes one fingerprint hot, so this never evicts it.
            if let Some(stalest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_response)
                .map(|(key, _)| key.clone())
            {
                self.entries.remove(&stalest);
            }
        }
        let entry = self.entries.entry(fingerprint.to_string()).or_default();
        if entry.last_response + 1 == self.response {
            entry.consecutive += 1;
        } else {
            entry.consecutive = 1;
        }
        entry.last_response = self.response;
        tracing::debug!(
            fingerprint = %fingerprint,
            consecutive = entry.consecutive,
            response = self.response,
            "tool loop detector recorded a repeated classified failure"
        );
    }

    /// Decides what to do with a call about to be dispatched.
    pub(crate) fn before_dispatch(&mut self, fingerprint: &str) -> DispatchAction {
        let action = match self.mode {
            LoopDetectionMode::Off => DispatchAction::Allow,
            LoopDetectionMode::Observe => {
                if self.is_repeating(fingerprint, NUDGE_THRESHOLD) {
                    tracing::info!(
                        fingerprint = %fingerprint,
                        "tool loop detector: repeated identical failure (observe mode)"
                    );
                }
                DispatchAction::Allow
            }
            LoopDetectionMode::Enforce => {
                if self.is_repeating(fingerprint, BLOCK_THRESHOLD) {
                    DispatchAction::Block
                } else if self.is_repeating(fingerprint, NUDGE_THRESHOLD) {
                    DispatchAction::Nudge
                } else {
                    DispatchAction::Allow
                }
            }
        };
        match action {
            DispatchAction::Block => self.blocked_this_response += 1,
            DispatchAction::Nudge => {
                self.dispatched_this_response += 1;
                self.nudged_this_response += 1;
            }
            DispatchAction::Allow => self.dispatched_this_response += 1,
        }
        action
    }

    fn is_repeating(&self, fingerprint: &str, threshold: u32) -> bool {
        self.entries.get(fingerprint).is_some_and(|entry| {
            // `consecutive` counts *previous* failures, so the next attempt is the
            // `consecutive + 1`-th one.
            entry.last_response + 1 == self.response && entry.consecutive + 1 >= threshold
        })
    }

    /// True when this response ran nothing because every call was blocked.
    pub(crate) fn blocked_everything(&self) -> bool {
        self.blocked_this_response > 0 && self.dispatched_this_response == 0
    }
}

/// A stable hash of "the same call in the same place".
///
/// Canonical arguments: JSON objects are re-serialized with sorted keys so key order
/// from the model cannot split one loop into two; arrays and strings are kept as-is.
pub(crate) fn fingerprint(tool_name: &str, payload: &ToolPayload, cwd: &str) -> String {
    let arguments = match payload {
        ToolPayload::Function { arguments } => canonical_json(arguments),
        ToolPayload::ToolSearch { arguments } => serde_json::to_string(arguments)
            .map(|raw| canonical_json(&raw))
            .unwrap_or_else(|_| arguments.query.clone()),
        ToolPayload::Custom { input } => input.clone(),
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in [tool_name, &arguments, cwd] {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        // Length-prefix every part so "ab"+"c" cannot hash like "a"+"bc".
        for byte in (part.len() as u64).to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

/// Fingerprint of a built tool call; the dispatch and result sides both use this so
/// they always agree on what "the same call" means.
pub(crate) fn fingerprint_for_parts(
    tool_name: &codex_tools::ToolName,
    payload: &ToolPayload,
    cwd: &str,
) -> String {
    fingerprint(&tool_name.to_string(), payload, cwd)
}

/// Fingerprint of a tool call as it appears in the model's response.
///
/// Used both when a call is about to be dispatched and when its classified failure is
/// recorded, so the two sides always agree on what "the same call" means.
pub(crate) fn fingerprint_from_item(
    item: &codex_protocol::models::ResponseItem,
    cwd: &str,
) -> Option<String> {
    use codex_protocol::models::ResponseItem;
    match item {
        ResponseItem::FunctionCall {
            name,
            namespace,
            arguments,
            ..
        } => Some(fingerprint(
            &tool_identity(name, namespace.as_deref()),
            &ToolPayload::Function {
                arguments: arguments.clone(),
            },
            cwd,
        )),
        ResponseItem::CustomToolCall {
            name,
            namespace,
            input,
            ..
        } => Some(fingerprint(
            &tool_identity(name, namespace.as_deref()),
            &ToolPayload::Custom {
                input: input.clone(),
            },
            cwd,
        )),
        _ => None,
    }
}

fn tool_identity(name: &str, namespace: Option<&str>) -> String {
    // Same rendering the dispatch side gets from `ToolName::Display`, so a build-time
    // failure and a run-time failure of one call share a fingerprint.
    codex_tools::ToolName::new(namespace.map(str::to_string), name).to_string()
}

/// Sorts JSON object keys recursively; anything that is not JSON is used verbatim.
fn canonical_json(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(value) => {
            let canonical = sort_keys(value);
            serde_json::to_string(&canonical).unwrap_or_else(|_| raw.to_string())
        }
        Err(_) => raw.to_string(),
    }
}

fn sort_keys(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut sorted = serde_json::Map::with_capacity(map.len());
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();
            for key in keys {
                if let Some(inner) = map.get(&key) {
                    sorted.insert(key, sort_keys(inner.clone()));
                }
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(sort_keys).collect())
        }
        other => other,
    }
}

/// Process-wide registry: one detector per live turn.
///
/// Deliberately not threaded through `Session`/`StepContext`: those are constructed in
/// many places (including tests), and the detector is turn-local state that nothing
/// else reads. Entries are dropped when the turn ends or is observed as stuck.
fn registry() -> &'static Mutex<HashMap<String, ToolLoopDetector>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, ToolLoopDetector>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_detector<T>(
    turn_id: &str,
    mode: LoopDetectionMode,
    f: impl FnOnce(&mut ToolLoopDetector) -> T,
) -> Option<T> {
    if mode == LoopDetectionMode::Off {
        // Nothing to count: not creating an entry keeps the registry empty for the
        // default configuration.
        return None;
    }
    let mut guard = registry().lock().ok()?;
    if !guard.contains_key(turn_id) && guard.len() >= MAX_TRACKED_TURNS {
        // Bounded, but never at the cost of the turn being served right now: evict the
        // least recently used *other* turn so a busy process cannot forget a live one.
        if let Some(stalest) = guard
            .iter()
            .filter(|(key, _)| key.as_str() != turn_id)
            .min_by_key(|(_, detector)| detector.last_touched)
            .map(|(key, _)| key.clone())
        {
            guard.remove(&stalest);
        }
    }
    let detector = guard
        .entry(turn_id.to_string())
        .or_insert_with(|| ToolLoopDetector::new(mode));
    detector.last_touched = std::time::Instant::now();
    Some(f(detector))
}

/// Starts a new model response for this turn.
pub(crate) fn begin_response(turn_id: &str, mode: LoopDetectionMode) {
    with_detector(turn_id, mode, ToolLoopDetector::begin_response);
}

/// Records one classified failure observed in the last response.
pub(crate) fn record_error(turn_id: &str, mode: LoopDetectionMode, fingerprint: &str) {
    with_detector(turn_id, mode, |detector| detector.record_error(fingerprint));
}

/// Decides whether a call may run.
pub(crate) fn before_dispatch(
    turn_id: &str,
    mode: LoopDetectionMode,
    fingerprint: &str,
) -> DispatchAction {
    with_detector(turn_id, mode, |detector| {
        detector.before_dispatch(fingerprint)
    })
    .unwrap_or(DispatchAction::Allow)
}

/// True when the last response dispatched nothing because everything was blocked.
pub(crate) fn blocked_everything(turn_id: &str, mode: LoopDetectionMode) -> bool {
    let blocked =
        with_detector(turn_id, mode, |detector| detector.blocked_everything()).unwrap_or(false);
    if blocked {
        end_turn(turn_id);
    }
    blocked
}

/// Drops the detector for a finished turn.
pub(crate) fn end_turn(turn_id: &str) {
    if let Ok(mut guard) = registry().lock() {
        guard.remove(turn_id);
    }
}

#[cfg(test)]
#[path = "loop_detection_tests.rs"]
mod tests;
