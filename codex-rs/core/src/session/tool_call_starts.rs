//! Turn-scoped registry of tool call start signals (NW-566, 2026-12-14).
//!
//! The bridge (rig wires) emits `ResponseEvent::ToolCallStarted` the moment a
//! tool call is named, long before its arguments exist. Core turns that into
//! `EventMsg::ToolCallStart` and guarantees every start reaches exactly one
//! terminal resolution:
//!
//! | resolution | when |
//! |---|---|
//! | handed over (no further event) | an item with the linked `call_id` starts |
//! | `unconfirmed` | the sampling ended before the call was confirmed |
//! | `not_executed` | the sampling returned normally, no item took the call |
//! | `interrupted` | the sampling ended with an error/abort, no item took it |
//!
//! Nothing here is persisted; the events are transient (see rollout policy).
//! The lock is a std mutex and is never held across an `await`.

use codex_protocol::ThreadId;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::ToolCallStartEvent;
use codex_protocol::protocol::ToolCallStartResolution;
use std::sync::Arc;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// Signal received, no confirmed item linked yet.
    Open,
    /// A confirmed item linked; waiting for an item to take it over.
    Linked,
}

#[derive(Debug)]
struct Entry {
    start_id: String,
    tool: String,
    call_id: Option<String>,
    stage: Stage,
    confirmed: bool,
}

/// How a confirmed item related to the existing starts.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Link {
    /// The item id was a start's `start_id` (bridge signal preceded it).
    Matched,
    /// No start matched; one was synthesized with `start_id = call_id`.
    Created,
}

#[derive(Debug, Default)]
pub(crate) struct ToolCallStarts {
    entries: Mutex<Vec<Entry>>,
}

impl ToolCallStarts {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Registers a bridge signal. `None` when the `start_id` is already known.
    pub(crate) fn register(
        &self,
        thread_id: &ThreadId,
        turn_id: &str,
        start_id: String,
        tool: String,
    ) -> Option<ToolCallStartEvent> {
        let mut entries = self.lock();
        if entries.iter().any(|entry| entry.start_id == start_id) {
            return None;
        }
        entries.push(Entry {
            start_id: start_id.clone(),
            tool: tool.clone(),
            call_id: None,
            stage: Stage::Open,
            confirmed: false,
        });
        Some(ToolCallStartEvent {
            thread_id: thread_id.clone(),
            turn_id: turn_id.to_string(),
            start_id,
            tool,
            call_id: None,
            resolution: ToolCallStartResolution::Started,
        })
    }

    /// Links a stream-confirmed tool call item to a start. Returns the events
    /// to emit, in order: a `Linked` for a match, or `Started` + `Linked` when
    /// the start had to be synthesized (wires without a bridge signal).
    pub(crate) fn link(
        &self,
        thread_id: &ThreadId,
        turn_id: &str,
        item_id: Option<&str>,
        call_id: &str,
        tool: &str,
    ) -> (Link, Vec<ToolCallStartEvent>) {
        let mut entries = self.lock();
        let matched_index = item_id.and_then(|id| {
            entries
                .iter()
                .position(|entry| entry.stage == Stage::Open && entry.start_id == id)
        });
        let (start_id, tool_name, link) = match matched_index {
            Some(index) => {
                let entry = &mut entries[index];
                entry.call_id = Some(call_id.to_string());
                entry.stage = Stage::Linked;
                (entry.start_id.clone(), entry.tool.clone(), Link::Matched)
            }
            None => {
                entries.push(Entry {
                    start_id: call_id.to_string(),
                    tool: tool.to_string(),
                    call_id: Some(call_id.to_string()),
                    stage: Stage::Linked,
                    confirmed: false,
                });
                (call_id.to_string(), tool.to_string(), Link::Created)
            }
        };
        let base = ToolCallStartEvent {
            thread_id: thread_id.clone(),
            turn_id: turn_id.to_string(),
            start_id,
            tool: tool_name,
            call_id: Some(call_id.to_string()),
            resolution: ToolCallStartResolution::Linked,
        };
        let events = match link {
            Link::Matched => vec![base],
            Link::Created => {
                let started = ToolCallStartEvent {
                    resolution: ToolCallStartResolution::Started,
                    call_id: None,
                    ..base.clone()
                };
                vec![started, base]
            }
        };
        (link, events)
    }

    /// The stream confirmed a call item (its `Done` reached the tool layer).
    pub(crate) fn confirm(&self, call_id: &str) {
        for entry in self.lock().iter_mut() {
            if entry.call_id.as_deref() == Some(call_id) {
                entry.confirmed = true;
            }
        }
    }

    /// An item took the call over: its own lifecycle owns the card from here.
    pub(crate) fn hand_over(&self, item_id: &str) {
        self.lock()
            .retain(|entry| entry.call_id.as_deref() != Some(item_id));
    }

    /// Ends the sampling: every start still open gets its terminal resolution
    /// and is forgotten. `interrupted` picks between the two confirmed outcomes.
    pub(crate) fn finish(
        &self,
        thread_id: &ThreadId,
        turn_id: &str,
        interrupted: bool,
    ) -> Vec<ToolCallStartEvent> {
        let entries = std::mem::take(&mut *self.lock());
        entries
            .into_iter()
            .map(|entry| ToolCallStartEvent {
                thread_id: thread_id.clone(),
                turn_id: turn_id.to_string(),
                start_id: entry.start_id,
                tool: entry.tool,
                call_id: entry.call_id,
                resolution: if !entry.confirmed {
                    ToolCallStartResolution::Unconfirmed
                } else if interrupted {
                    ToolCallStartResolution::Interrupted
                } else {
                    ToolCallStartResolution::NotExecuted
                },
            })
            .collect()
    }
}

/// The `(call_id, tool name)` of a tool call item, if it is one.
pub(crate) fn tool_call_identity(item: &ResponseItem) -> Option<(String, String)> {
    match item {
        ResponseItem::FunctionCall { call_id, name, .. } => Some((call_id.clone(), name.clone())),
        ResponseItem::CustomToolCall { call_id, name, .. } => Some((call_id.clone(), name.clone())),
        _ => None,
    }
}

pub(crate) type SharedToolCallStarts = Arc<ToolCallStarts>;

#[cfg(test)]
mod tests {
    use super::*;
    use codex_protocol::ThreadId;
    use pretty_assertions::assert_eq;

    fn thread() -> ThreadId {
        ThreadId::new()
    }

    fn resolutions(events: &[ToolCallStartEvent]) -> Vec<ToolCallStartResolution> {
        events.iter().map(|event| event.resolution).collect()
    }

    #[test]
    fn bridge_signal_links_by_segment_id_and_hands_over_by_call_id() {
        let starts = ToolCallStarts::default();
        let thread_id = thread();
        let started = starts
            .register(&thread_id, "turn", "seg-0".into(), "exec_command".into())
            .expect("first signal registers");
        assert_eq!(started.resolution, ToolCallStartResolution::Started);
        assert_eq!(started.call_id, None);
        assert!(
            starts
                .register(&thread_id, "turn", "seg-0".into(), "exec_command".into())
                .is_none()
        );

        let (link, events) = starts.link(
            &thread_id,
            "turn",
            Some("seg-0"),
            "call_abc",
            "exec_command",
        );
        assert_eq!(link, Link::Matched);
        assert_eq!(resolutions(&events), [ToolCallStartResolution::Linked]);
        assert_eq!(events[0].start_id, "seg-0");
        assert_eq!(events[0].call_id.as_deref(), Some("call_abc"));

        starts.confirm("call_abc");
        starts.hand_over("call_abc");
        assert!(
            starts
                .finish(&thread_id, "turn", /*interrupted*/ false)
                .is_empty(),
            "a handed-over start is never resolved again"
        );
    }

    #[test]
    fn item_without_a_signal_synthesizes_a_start_keyed_by_call_id() {
        let starts = ToolCallStarts::default();
        let thread_id = thread();
        let (link, events) = starts.link(&thread_id, "turn", None, "call_1", "shell");
        assert_eq!(link, Link::Created);
        assert_eq!(
            resolutions(&events),
            [
                ToolCallStartResolution::Started,
                ToolCallStartResolution::Linked
            ]
        );
        assert!(events.iter().all(|event| event.start_id == "call_1"));
        assert_eq!(events[1].call_id.as_deref(), Some("call_1"));
    }

    #[test]
    fn sampling_exit_resolves_unconfirmed_then_confirmed_by_outcome() {
        for interrupted in [false, true] {
            let starts = ToolCallStarts::default();
            let thread_id = thread();
            starts.register(&thread_id, "turn", "seg-cut".into(), "write".into());
            starts.register(&thread_id, "turn", "seg-ok".into(), "update_plan".into());
            starts.link(&thread_id, "turn", Some("seg-ok"), "call_ok", "update_plan");
            starts.confirm("call_ok");
            let events = starts.finish(&thread_id, "turn", interrupted);
            assert_eq!(
                resolutions(&events),
                [
                    ToolCallStartResolution::Unconfirmed,
                    if interrupted {
                        ToolCallStartResolution::Interrupted
                    } else {
                        ToolCallStartResolution::NotExecuted
                    },
                ]
            );
            assert_eq!(events[0].call_id, None);
            assert_eq!(events[1].call_id.as_deref(), Some("call_ok"));
            assert!(starts.finish(&thread_id, "turn", interrupted).is_empty());
        }
    }
}
