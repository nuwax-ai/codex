use super::*;
use rig_core::completion::request::FinishReason;
use rig_core::completion::request::Usage;
use rig_core::streaming::Item;
use rig_core::streaming::Part;
use rig_core::streaming::PartKind;
use rig_core::streaming::StreamEvent;

/// Legacy-shaped test inputs; `drive` allocates 0.44 parts per id.
enum TestEvent {
    Text(String),
    ReasoningDelta {
        id: String,
        text: String,
    },
    ToolName {
        id: String,
        name: String,
    },
    ToolArgs {
        id: String,
        args: String,
    },
    ToolEnd {
        id: String,
        call: rig_core::completion::message::ToolCall,
    },
    Terminal(StreamTerminal),
}

fn part_of(index: u32) -> Part {
    serde_json::from_value(serde_json::Value::from(index)).expect("Part is transparent")
}

#[cfg(test)]
mod mapping {
    use super::*;
    use pretty_assertions::assert_eq;
    fn rig_event_to_response_events(
        event: Item<StreamEvent>,
        pending: &mut PendingRigMessage,
    ) -> Vec<ResponseEvent> {
        super::rig_event_to_response_events(event, pending).expect("valid events")
    }
    use rig_core::completion::request::FinishReason;
    use rig_core::completion::request::Usage;

    fn text_delta(text: &str) -> TestEvent {
        TestEvent::Text(text.to_string())
    }

    fn reasoning_delta(text: &str, id: &str) -> TestEvent {
        TestEvent::ReasoningDelta {
            id: id.into(),
            text: text.into(),
        }
    }

    fn tool_name(id: &str, name: &str) -> TestEvent {
        TestEvent::ToolName {
            id: id.into(),
            name: name.into(),
        }
    }

    fn tool_args(id: &str, args: &str) -> TestEvent {
        TestEvent::ToolArgs {
            id: id.into(),
            args: args.into(),
        }
    }

    fn complete_tool(id: &str, wire_call_id: &str, name: &str, arguments: &str) -> TestEvent {
        TestEvent::ToolEnd {
            id: id.into(),
            call: rig_core::completion::message::ToolCall::from_wire(
                wire_call_id,
                rig_core::completion::message::ToolFunction {
                    name: rig_core::completion::message::ToolName::new(name)
                        .expect("non-empty tool name"),
                    arguments: serde_json::from_str(arguments).unwrap_or_default(),
                    invalid_arguments: None,
                },
            ),
        }
    }

    fn final_record(finish: Option<FinishReason>) -> TestEvent {
        TestEvent::Terminal(StreamTerminal {
            finish_reason: finish,
            response_id: None,
            model: None,
            usage: Usage::new(),
        })
    }

    fn drive(events: Vec<TestEvent>) -> Vec<ResponseEvent> {
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into());
        let mut next_part = 0u32;
        let mut parts: std::collections::HashMap<String, Part> = std::collections::HashMap::new();
        fn part_for(
            key: Option<&str>,
            parts: &mut std::collections::HashMap<String, Part>,
            next_part: &mut u32,
        ) -> Part {
            match key {
                Some(key) => *parts.entry(key.to_string()).or_insert_with(|| {
                    *next_part += 1;
                    part_of(*next_part)
                }),
                None => {
                    *next_part += 1;
                    part_of(*next_part)
                }
            }
        }
        let mut out = Vec::new();
        for event in events {
            let item = match event {
                TestEvent::Text(text) => Item::Event(StreamEvent::Text {
                    // One text stream per drive: a fixed part keeps deltas
                    // joining the same part.
                    part: part_of(0),
                    text,
                }),
                TestEvent::ReasoningDelta { id, text } => {
                    let part = part_for(Some(&id), &mut parts, &mut next_part);
                    Item::Event(StreamEvent::Reasoning { part, text })
                }
                TestEvent::ToolName { id, name } => {
                    let part = part_for(Some(&id), &mut parts, &mut next_part);
                    Item::Event(StreamEvent::Start {
                        part,
                        kind: PartKind::ToolCall,
                        name: Some(
                            rig_core::completion::message::ToolName::new(name)
                                .expect("non-empty tool name"),
                        ),
                    })
                }
                TestEvent::ToolArgs { id, args } => {
                    let part = part_for(Some(&id), &mut parts, &mut next_part);
                    Item::Event(StreamEvent::Arguments { part, json: args })
                }
                TestEvent::ToolEnd { id, call } => {
                    let part = part_for(Some(&id), &mut parts, &mut next_part);
                    Item::Event(StreamEvent::End {
                        part,
                        content: rig_core::completion::message::AssistantContent::ToolCall(call),
                    })
                }
                TestEvent::Terminal(terminal) => {
                    out.extend(
                        super::super::handle_stream_terminal(terminal, &mut pending)
                            .expect("terminal"),
                    );
                    continue;
                }
            };
            out.extend(rig_event_to_response_events(item, &mut pending));
        }
        out
    }

    /// Regression (caught live on MiMo, 2026-09-24): the final
    /// `FunctionCall.arguments` must be byte-identical to the concatenation
    /// of the streamed `ToolCallInputDelta`s — no re-serialization that would
    /// normalize whitespace.
    #[test]
    fn final_arguments_match_streamed_deltas_byte_for_byte() {
        let events = drive(vec![
            tool_name("t1", "get_weather"),
            tool_args("t1", r#"{"city": "#),
            tool_args("t1", r#""北京"}"#),
            complete_tool("t1", "call_1", "get_weather", r#"{"city": "北京"}"#),
            final_record(Some(FinishReason::ToolCalls)),
        ]);
        let reassembled: String = events
            .iter()
            .filter_map(|e| match e {
                ResponseEvent::ToolCallInputDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        let final_args = events
            .iter()
            .find_map(|e| match e {
                ResponseEvent::OutputItemDone(ResponseItem::FunctionCall { arguments, .. }) => {
                    Some(arguments.clone())
                }
                _ => None,
            })
            .expect("function call done");
        assert_eq!(
            reassembled, final_args,
            "final arguments must equal the raw delta concatenation"
        );
        assert!(
            final_args.contains(": "),
            "raw spacing preserved: {final_args}"
        );
    }

    /// When no deltas arrived, the complete ToolCall's serialized arguments
    /// are used instead.
    #[test]
    fn no_deltas_falls_back_to_serialized_arguments() {
        let events = drive(vec![
            complete_tool("t1", "call_1", "f", r#"{"a":1}"#),
            final_record(Some(FinishReason::ToolCalls)),
        ]);
        assert!(events.iter().any(|e| matches!(
            e,
            ResponseEvent::OutputItemDone(ResponseItem::FunctionCall { arguments, .. })
                if arguments == r#"{"a":1}"#
        )));
    }

    #[test]
    fn item_added_precedes_first_delta() {
        let events = drive(vec![text_delta("h"), text_delta("i")]);
        let added = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    ResponseEvent::OutputItemAdded(ResponseItem::Message { .. })
                )
            })
            .expect("item added");
        let delta = events
            .iter()
            .position(|e| matches!(e, ResponseEvent::OutputTextDelta(_)))
            .expect("text delta");
        assert!(added < delta);
    }

    #[test]
    fn final_emits_reasoning_done_before_message_done() {
        let events = drive(vec![
            reasoning_delta("think", "r1"),
            text_delta("answer"),
            final_record(Some(FinishReason::Stop)),
        ]);
        let reasoning_done = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    ResponseEvent::OutputItemDone(ResponseItem::Reasoning { .. })
                )
            })
            .expect("reasoning done");
        let message_done = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    ResponseEvent::OutputItemDone(ResponseItem::Message { .. })
                )
            })
            .expect("message done");
        assert!(reasoning_done < message_done);
    }

    #[test]
    fn end_turn_reflects_finish_reason() {
        let tool_turn = drive(vec![final_record(Some(FinishReason::ToolCalls))]);
        assert_eq!(end_turn(&tool_turn), Some(false));
        let plain = drive(vec![final_record(Some(FinishReason::Stop))]);
        assert_eq!(end_turn(&plain), Some(true));
        let unknown = drive(vec![final_record(None)]);
        assert_eq!(end_turn(&unknown), None);
    }

    #[test]
    fn usage_maps_all_counters() {
        let mut usage = Usage::new();
        // 0.44 semantics: input_tokens already includes cache read+write.
        usage.input_tokens = Some(16);
        usage.cached_input_tokens = Some(4);
        usage.cache_creation_input_tokens = Some(2);
        usage.output_tokens = Some(6);
        usage.reasoning_tokens = Some(3);
        usage.total_tokens = Some(22);
        let events = drive(vec![TestEvent::Terminal(StreamTerminal {
            finish_reason: Some(FinishReason::Stop),
            response_id: None,
            model: None,
            usage,
        })]);
        let completed = events.iter().find_map(|e| match e {
            ResponseEvent::Completed { token_usage, .. } => token_usage.clone(),
            _ => None,
        });
        let usage = completed.expect("completed with usage");
        assert_eq!(usage.input_tokens, 16);
        assert_eq!(usage.cached_input_tokens, 4);
        assert_eq!(usage.cache_write_input_tokens, 2);
        assert_eq!(usage.output_tokens, 6);
        assert_eq!(usage.reasoning_output_tokens, 3);
        assert_eq!(usage.total_tokens, 22);
    }

    /// rig's contract: ending without a terminal record is truncation — the
    /// pump surfaces that, and `completed_emitted` stays false so callers can
    /// detect it.
    #[test]
    fn stream_without_final_never_completes() {
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into());
        let events = rig_event_to_response_events(
            Item::Event(StreamEvent::Text {
                part: part_of(0),
                text: "hi".into(),
            }),
            &mut pending,
        );
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, ResponseEvent::Completed { .. }))
        );
        assert!(!pending.completed_emitted());
    }

    fn end_turn(events: &[ResponseEvent]) -> Option<bool> {
        events.iter().find_map(|e| match e {
            ResponseEvent::Completed { end_turn, .. } => *end_turn,
            _ => None,
        })
    }
}

#[cfg(test)]
mod custom_tool_response_tests {
    use super::*;
    use pretty_assertions::assert_eq;
    fn rig_event_to_response_events(
        event: Item<StreamEvent>,
        pending: &mut PendingRigMessage,
    ) -> Vec<ResponseEvent> {
        super::rig_event_to_response_events(event, pending).expect("valid events")
    }

    /// A completed call for a declared custom tool restores CustomToolCall
    /// with the unwrapped input string (codex dispatch expects Custom
    /// payloads for apply_patch-style handlers); function tools keep the
    /// FunctionCall item.
    #[test]
    fn custom_tool_done_restores_custom_tool_call() {
        let custom: std::collections::HashSet<String> =
            ["apply_patch".to_string()].into_iter().collect();
        let mut pending = PendingRigMessage::new(std::sync::Arc::new(custom), "test".into());

        let tool_event = Item::Event(StreamEvent::End {
            part: part_of(1),
            content: rig_core::completion::message::AssistantContent::ToolCall(
                rig_core::completion::message::ToolCall::from_wire(
                    "call_1",
                    rig_core::completion::message::ToolFunction {
                        name: rig_core::completion::message::ToolName::new("apply_patch")
                            .expect("non-empty tool name"),
                        arguments: serde_json::json!({"input": "*** Begin Patch\n+hello"})
                            .as_object()
                            .cloned()
                            .unwrap_or_default(),
                        invalid_arguments: None,
                    },
                ),
            ),
        });

        let mut all = Vec::new();
        all.extend(rig_event_to_response_events(tool_event, &mut pending));
        all.extend(
            super::super::handle_stream_terminal(
                StreamTerminal {
                    finish_reason: Some(FinishReason::Stop),
                    response_id: None,
                    model: None,
                    usage: Usage::new(),
                },
                &mut pending,
            )
            .expect("terminal"),
        );

        let done_item = all
            .iter()
            .find_map(|e| match e {
                ResponseEvent::OutputItemDone(item) => Some(item.clone()),
                _ => None,
            })
            .expect("one Done item");
        match done_item {
            ResponseItem::CustomToolCall { input, name, .. } => {
                assert_eq!(name, "apply_patch");
                assert!(input.contains("Begin Patch"), "input unwrapped: {input}");
            }
            other => panic!("expected CustomToolCall, got {other:?}"),
        }
    }

    /// Unconfirmed calls (deltas only, no complete ToolCall) must NOT be
    /// resurrected at Final — rig discarded them (e.g. truncated output).
    #[test]
    fn unconfirmed_tool_call_not_resurrected_at_final() {
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into());
        // name arrives → establishes item; deltas accumulate; NO complete event
        let name_event = Item::Event(StreamEvent::Start {
            part: part_of(1),
            kind: PartKind::ToolCall,
            name: Some(
                rig_core::completion::message::ToolName::new("get_weather")
                    .expect("non-empty tool name"),
            ),
        });
        let delta_event = Item::Event(StreamEvent::Arguments {
            part: part_of(1),
            json: r#"{"city":"#.into(),
        });
        assert!(rig_event_to_response_events(name_event, &mut pending).is_empty());
        assert!(rig_event_to_response_events(delta_event, &mut pending).is_empty());
        assert!(
            super::super::handle_stream_terminal(
                StreamTerminal {
                    finish_reason: Some(FinishReason::Stop),
                    response_id: None,
                    model: None,
                    usage: Usage::new(),
                },
                &mut pending
            )
            .is_err()
        );
        assert!(!pending.completed_emitted());
    }
}

#[cfg(test)]
mod inline_think {
    use super::*;
    use crate::convert_response::PendingRigMessage;
    use crate::inline_think::InlineThink;
    use rig_core::completion::request::FinishReason;
    use rig_core::streaming::{Item, Part, PartKind, StreamEvent};

    fn part_of(index: u32) -> Part {
        serde_json::from_value(serde_json::Value::from(index)).expect("Part is transparent")
    }

    fn drive(deltas: &[&str]) -> Vec<ResponseEvent> {
        drive_with(deltas, true)
    }

    fn drive_with(deltas: &[&str], prefilled: bool) -> Vec<ResponseEvent> {
        drive_mode(
            deltas,
            if prefilled {
                InlineThink::Split
            } else {
                InlineThink::Observe
            },
        )
    }

    fn drive_mode(deltas: &[&str], inline: InlineThink) -> Vec<ResponseEvent> {
        drive_pending(deltas, inline).0
    }

    /// Drives the stream to its natural end and returns the events and the
    /// state, so a test can read what the stream was evidence for.
    fn drive_pending(
        deltas: &[&str],
        inline: InlineThink,
    ) -> (Vec<ResponseEvent>, PendingRigMessage) {
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(inline, Some("test-key".to_owned()));
        let mut out = Vec::new();
        for text in deltas {
            out.extend(
                crate::convert_response::rig_event_to_response_events(
                    Item::Event(StreamEvent::Text {
                        part: part_of(0),
                        text: (*text).to_owned(),
                    }),
                    &mut pending,
                )
                .expect("events"),
            );
        }
        out.extend(
            crate::convert_response::handle_stream_terminal(
                StreamTerminal {
                    finish_reason: Some(FinishReason::Stop),
                    response_id: None,
                    model: None,
                    usage: rig_core::completion::Usage::default(),
                },
                &mut pending,
            )
            .expect("terminal"),
        );
        (out, pending)
    }

    fn joined<'a>(
        events: &'a [ResponseEvent],
        pick: fn(&'a ResponseEvent) -> Option<&'a str>,
    ) -> String {
        events.iter().filter_map(pick).collect()
    }

    fn reasoning_text(e: &ResponseEvent) -> Option<&str> {
        match e {
            ResponseEvent::ReasoningContentDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        }
    }

    fn answer_text(e: &ResponseEvent) -> Option<&str> {
        match e {
            ResponseEvent::OutputTextDelta(delta) => Some(delta.as_str()),
            _ => None,
        }
    }

    /// Fork (2026-12-11): a vLLM/Qwen template prefills the opening `<think>`
    /// and the model's content carries the thinking, then a closing `</think>`,
    /// then the answer. The thinking must surface as a Reasoning item, never
    /// as the message.
    #[test]
    fn a_template_prefilled_think_block_becomes_reasoning_not_the_answer() {
        let events = drive(&[" The user asks", " for a sum. ", "</think> 38, 84"]);
        assert_eq!(
            joined(&events, reasoning_text),
            " The user asks for a sum. "
        );
        assert_eq!(joined(&events, answer_text), "38, 84");
        let done_reasoning = events.iter().any(|e| {
            matches!(
                e,
                ResponseEvent::OutputItemDone(ResponseItem::Reasoning {
                    content: Some(_),
                    ..
                })
            )
        });
        assert!(done_reasoning, "the thinking is closed as a reasoning item");
    }

    #[test]
    fn a_closing_tag_split_across_deltas_is_recognised() {
        let events = drive(&[" thinking", " more </thi", "nk> the answer"]);
        assert_eq!(joined(&events, reasoning_text), " thinking more ");
        assert_eq!(joined(&events, answer_text), "the answer");
    }

    #[test]
    fn an_explicit_tag_splits_only_where_thinking_starts() {
        // At the very start of the stream (whitespace may precede it).
        let events = drive_with(&[" <think>reasoned</think>", "after"], false);
        assert_eq!(joined(&events, reasoning_text), "reasoned");
        assert_eq!(joined(&events, answer_text), " after");

        // Once answer text began, a `<think>` is the answer quoting the tag —
        // a coding agent is asked to write chat templates — and stays literal.
        let events = drive_with(&["before ", "<think>reasoned</think>", "after"], false);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(
            joined(&events, answer_text),
            "before <think>reasoned</think>after"
        );

        // One span per stream: a second block stays literal too.
        let events = drive_with(&["<think>first</think>x", "<think>second</think>y"], false);
        assert_eq!(joined(&events, reasoning_text), "first");
        assert_eq!(joined(&events, answer_text), "x<think>second</think>y");
    }

    #[test]
    fn a_stream_that_never_closes_the_span_stays_reasoning() {
        // Prefilled opening, no closing tag: everything is thinking, nothing is a message.
        let events = drive(&[" still thinking", " and more"]);
        assert_eq!(joined(&events, reasoning_text), " still thinking and more");
        assert_eq!(joined(&events, answer_text), "");
    }

    #[test]
    fn a_plain_answer_stream_is_untouched_even_when_the_declaration_is_on() {
        // A first delta that is not plain text (starts with '<' but not the tag) is a normal answer.
        let events = drive(&["<b>38</b>", " and 84"]);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(joined(&events, answer_text), "<b>38</b> and 84");
    }

    #[test]
    fn without_the_declaration_a_prefilled_stream_stays_plain_text() {
        // Opt-in: a deployment that did not declare `thinking_inline` keeps the
        // whole stream as the answer, whatever it looks like.
        let events = drive_with(&[" thinking", " more </think> the answer"], false);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(
            joined(&events, answer_text),
            " thinking more </think> the answer"
        );
    }

    #[test]
    fn an_explicit_tag_splits_without_the_declaration() {
        // An explicit `<think>` is unambiguous; it splits regardless of the declaration.
        let events = drive_with(&["<think>reasoned</think>", "after"], false);
        assert_eq!(joined(&events, reasoning_text), "reasoned");
        assert_eq!(joined(&events, answer_text), "after");
    }

    #[test]
    fn a_reasoning_content_stream_is_untouched() {
        // Native reasoning_content (rig Reasoning events) and the text after it: no inline split.
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into());
        let mut out = Vec::new();
        let reasoning = Item::Event(StreamEvent::Reasoning {
            part: part_of(1),
            text: "native".to_owned(),
        });
        out.extend(
            crate::convert_response::rig_event_to_response_events(reasoning, &mut pending)
                .expect("events"),
        );
        let text = Item::Event(StreamEvent::Text {
            part: part_of(0),
            text: "answer".to_owned(),
        });
        out.extend(
            crate::convert_response::rig_event_to_response_events(text, &mut pending)
                .expect("events"),
        );
        assert_eq!(joined(&out, reasoning_text), "native");
        assert_eq!(joined(&out, answer_text), "answer");
    }

    /// What the streams a test drove taught the registry under "test-key".
    fn learned_mode() -> InlineThink {
        let mode = crate::inline_think::resolve(None, Some("test-key"));
        crate::inline_think::reset_for_tests();
        mode
    }

    #[test]
    fn a_lone_closing_tag_is_evidence_even_when_split_across_deltas() {
        crate::inline_think::reset_for_tests();
        let (_, pending) = drive_pending(
            &[" thinking more </th", "ink> the answer"],
            InlineThink::Observe,
        );
        assert!(pending.saw_lone_close);
        assert!(!pending.saw_explicit_open);
        assert_eq!(learned_mode(), InlineThink::Split);
    }

    #[test]
    fn an_explicit_tag_is_not_evidence_about_the_template() {
        crate::inline_think::reset_for_tests();
        let (_, pending) = drive_pending(
            &["<think>reasoned</think> the answer"],
            InlineThink::Observe,
        );
        assert!(pending.saw_explicit_open);
        assert_eq!(learned_mode(), InlineThink::Observe);
    }

    #[test]
    fn native_reasoning_beside_a_closing_tag_is_not_evidence() {
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(InlineThink::Observe, Some("native-key".to_owned()));
        let native = Item::Event(StreamEvent::Reasoning {
            part: part_of(1),
            text: "native".to_owned(),
        });
        crate::convert_response::rig_event_to_response_events(native, &mut pending)
            .expect("events");
        let text = Item::Event(StreamEvent::Text {
            part: part_of(0),
            text: " with a stray </think>".to_owned(),
        });
        crate::convert_response::rig_event_to_response_events(text, &mut pending).expect("events");
        crate::convert_response::handle_stream_terminal(
            StreamTerminal {
                finish_reason: Some(FinishReason::Stop),
                response_id: None,
                model: None,
                usage: rig_core::completion::Usage::default(),
            },
            &mut pending,
        )
        .expect("terminal");
        assert!(pending.saw_native_reasoning);
        assert_eq!(
            crate::inline_think::resolve(None, Some("native-key")),
            InlineThink::Observe
        );
        crate::inline_think::reset_for_tests();
    }

    #[test]
    fn a_split_stream_that_never_closes_is_a_miss_and_a_closed_one_is_not() {
        crate::inline_think::reset_for_tests();
        crate::inline_think::record("test-key", crate::inline_think::Evidence::LoneClose);
        assert_eq!(
            crate::inline_think::resolve(None, Some("test-key")),
            InlineThink::Split
        );
        let (_, pending) = drive_pending(&[" still thinking"], InlineThink::Split);
        assert!(pending.inline_emitted && !pending.inline_closed);
        assert_eq!(
            crate::inline_think::resolve(None, Some("test-key")),
            InlineThink::Observe,
            "a miss drops the key"
        );
        crate::inline_think::record("test-key", crate::inline_think::Evidence::LoneClose);
        assert_eq!(
            crate::inline_think::resolve(None, Some("test-key")),
            InlineThink::Observe,
            "and it is not relearned"
        );
        crate::inline_think::reset_for_tests();

        let (_, pending) = drive_pending(&[" thinking</think> answer"], InlineThink::Split);
        assert!(pending.inline_emitted && pending.inline_closed);
        assert_eq!(
            crate::inline_think::resolve(None, Some("test-key")),
            InlineThink::Observe,
            "a closed split is no miss"
        );
        crate::inline_think::reset_for_tests();
    }

    #[test]
    fn a_short_thinking_that_ends_inside_the_first_delta_still_splits() {
        crate::inline_think::reset_for_tests();
        let events = drive(&["</think> 38, 84"]);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(joined(&events, answer_text), "38, 84");
        let (_, pending) = drive_pending(&["</think> 38, 84"], InlineThink::Split);
        assert!(pending.inline_closed, "not a miss");
    }

    #[test]
    fn a_stray_bracket_in_the_thinking_holds_only_a_possible_tag() {
        // '<' followed by something that is not the tag is streamed on at once;
        // only a real beginning of `</think>` is held back.
        let events = drive(&[" compare a <b ", "with 12<", "/think> the answer"]);
        assert_eq!(joined(&events, reasoning_text), " compare a <b with 12");
        assert_eq!(joined(&events, answer_text), "the answer");
    }

    #[test]
    fn markup_at_the_start_is_the_answer_even_under_split() {
        // A first delta that is complete, unrelated markup cannot open a span.
        let events = drive(&["<b>38</b>", " and 84"]);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(joined(&events, answer_text), "<b>38</b> and 84");
    }

    #[test]
    fn an_answer_that_shares_its_delta_with_the_closing_tag_is_streamed() {
        for mode in [InlineThink::Observe, InlineThink::Split] {
            let events = drive_mode(&["<think>real tag</think> plain answer"], mode);
            assert_eq!(joined(&events, reasoning_text), "real tag", "{mode:?}");
            // The whitespace between the tag and the answer is not part of the answer.
            assert_eq!(joined(&events, answer_text), "plain answer", "{mode:?}");
            let messages = events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        ResponseEvent::OutputItemDone(ResponseItem::Message { .. })
                    )
                })
                .count();
            assert_eq!(
                messages, 1,
                "{mode:?}: no empty message item before the thinking"
            );
        }
    }

    #[test]
    fn a_declared_off_provider_is_back_to_the_behaviour_before_the_split() {
        crate::inline_think::reset_for_tests();
        // Neither the prefilled span nor an explicit tag is split, and nothing is observed.
        for deltas in [
            &[" thinking</think> answer"][..],
            &["<think>reasoned</think> answer"][..],
        ] {
            let (events, pending) = drive_pending(deltas, InlineThink::Off);
            assert_eq!(joined(&events, reasoning_text), "");
            assert_eq!(joined(&events, answer_text), deltas[0]);
            assert!(
                !pending.saw_lone_close && !pending.saw_explicit_open,
                "not observed"
            );
        }
        assert_eq!(
            crate::inline_think::resolve(None, Some("test-key")),
            InlineThink::Observe
        );
    }

    #[test]
    fn a_closing_tag_shown_as_inline_code_is_not_evidence() {
        crate::inline_think::reset_for_tests();
        // `` `</think>` `` in an answer is the answer showing the tag.
        let (_, pending) = drive_pending(&["add `</think>` here"], InlineThink::Observe);
        assert!(!pending.saw_lone_close);
        assert_eq!(learned_mode(), InlineThink::Observe);
        // A tag the template closed is not set as code, even with a backtick earlier on the line.
        let (_, pending) =
            drive_pending(&["use `x` then\n</think>\n\nanswer"], InlineThink::Observe);
        assert!(pending.saw_lone_close);
        assert_eq!(learned_mode(), InlineThink::Split);
    }
}
