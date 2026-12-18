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
        // NW-566: naming the tool emits only the advisory start signal; the
        // call itself still has no confirmable Done and must not be
        // resurrected at the benign final.
        let early = rig_event_to_response_events(name_event, &mut pending);
        assert!(
            early
                .iter()
                .all(|event| matches!(event, ResponseEvent::ToolCallStarted { .. })),
            "a name only announces the start: {early:?}"
        );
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
                .with_inline_think(inline, Some(test_key()));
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
        assert_well_ordered(&out);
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
        // At the very start of the stream; whitespace before it is not the answer.
        let events = drive_with(&[" <think>reasoned</think>", "after"], false);
        assert_eq!(joined(&events, reasoning_text), "reasoned");
        assert_eq!(joined(&events, answer_text), "after");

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
    fn under_split_the_head_reads_the_same_however_the_server_chunks_it() {
        // Everything up to the first closing tag is thinking, markup
        // included, and the split does not depend on the deltas: the same
        // bytes in one delta or in three give the same reasoning and answer.
        let one = ["<b>reason</b></think>answer"];
        let three = ["<b>", "reason</b></think>ans", "wer"];
        let whole = ["<b>", "reason</b>", "</think>", "answer"];
        for deltas in [&one[..], &three[..], &whole[..]] {
            let events = drive(deltas);
            assert_eq!(
                joined(&events, reasoning_text),
                "<b>reason</b>",
                "{deltas:?}"
            );
            assert_eq!(joined(&events, answer_text), "answer", "{deltas:?}");
        }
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

    fn test_key() -> crate::inline_think::Key {
        crate::inline_think::key("https://test.invalid/v1", "test-model", None)
    }

    fn record(evidence: crate::inline_think::Evidence) {
        crate::inline_think::record(&test_key(), evidence);
    }

    /// What the streams a test drove taught the registry under the test key.
    fn learned_mode() -> InlineThink {
        let mode = crate::inline_think::resolve(None, Some(&test_key()));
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
        assert!(pending.answer_text.shows_a_lone_closing_tag());
        assert_eq!(learned_mode(), InlineThink::Split);
    }

    #[test]
    fn an_explicit_tag_at_the_start_is_not_evidence_about_the_template() {
        crate::inline_think::reset_for_tests();
        let (_, pending) = drive_pending(
            &["<think>reasoned</think> the answer"],
            InlineThink::Observe,
        );
        assert!(
            pending.explicit_span_closed(),
            "the routing opened the span"
        );
        assert!(
            !pending.answer_text.shows_a_lone_closing_tag(),
            "the tag never reached the answer text"
        );
        assert_eq!(learned_mode(), InlineThink::Observe);
    }

    #[test]
    fn a_tag_the_answer_quotes_reads_the_same_however_the_server_chunks_it() {
        crate::inline_think::reset_for_tests();
        // In one delta and in two: the sentence is the answer, tags included.
        let one = ["Example: <think>literal</think> complete"];
        let two = ["Example: ", "<think>literal</think> complete"];
        for deltas in [&one[..], &two[..]] {
            let (events, pending) = drive_pending(deltas, InlineThink::Observe);
            assert_eq!(joined(&events, reasoning_text), "", "{deltas:?}");
            assert_eq!(
                joined(&events, answer_text),
                "Example: <think>literal</think> complete",
                "{deltas:?}"
            );
            assert!(!pending.explicit_span_closed(), "{deltas:?}");
        }
        assert_eq!(learned_mode(), InlineThink::Observe);
    }

    #[test]
    fn an_opening_tag_split_across_deltas_at_the_stream_start_is_recognised() {
        crate::inline_think::reset_for_tests();
        for mode in [InlineThink::Observe, InlineThink::Split] {
            let events = drive_mode(&["<thi", "nk>real</think> the answer"], mode);
            assert_eq!(joined(&events, reasoning_text), "real", "{mode:?}");
            assert_eq!(joined(&events, answer_text), "the answer", "{mode:?}");
        }
        // Leading whitespace is held with the candidate and dropped with the tag.
        let events = drive_mode(&["\n", "<thi", "nk> a </think> b"], InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), " a ");
        assert_eq!(joined(&events, answer_text), "b");
        // A candidate that turns out not to be the tag is answer text, intact.
        let events = drive_mode(&["<thi", "s is an answer"], InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(joined(&events, answer_text), "<this is an answer");
        // So is markup that opens the answer, however finely it is split.
        let events = drive_mode(&["<", "div>hel", "lo"], InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(joined(&events, answer_text), "<div>hello");
    }

    #[test]
    fn native_reasoning_beside_a_closing_tag_is_not_evidence() {
        crate::inline_think::reset_for_tests();
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(InlineThink::Observe, Some(test_key()));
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
        assert!(pending.answer_text.shows_a_lone_closing_tag());
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Observe
        );
        crate::inline_think::reset_for_tests();
    }

    #[test]
    fn a_split_stream_that_never_closes_is_a_miss_and_a_closed_one_is_not() {
        crate::inline_think::reset_for_tests();
        record(crate::inline_think::Evidence::LoneClose);
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Split
        );
        let (_, pending) = drive_pending(&[" still thinking"], InlineThink::Split);
        assert!(pending.thinking_left_open(), "emitted, never closed");
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Observe,
            "a miss drops the key"
        );
        record(crate::inline_think::Evidence::LoneClose);
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Observe,
            "and it is not relearned"
        );
        crate::inline_think::reset_for_tests();

        let (_, pending) = drive_pending(&[" thinking</think> answer"], InlineThink::Split);
        assert!(
            matches!(
                pending.inline_state,
                Inline::AfterTag {
                    explicit: false,
                    ..
                }
            ),
            "closed by the tag, not a miss"
        );
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Observe,
            "a closed split is no miss"
        );
        crate::inline_think::reset_for_tests();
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
                !pending.answer_text.shows_a_lone_closing_tag() && !pending.explicit_span_closed(),
                "not observed"
            );
        }
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Observe
        );
    }

    #[test]
    fn a_closing_tag_the_answer_shows_as_code_is_not_evidence() {
        crate::inline_think::reset_for_tests();
        // Inline code, with the closing backtick in a later delta.
        let (_, pending) = drive_pending(&["run `x </think>", "` then stop"], InlineThink::Observe);
        assert!(!pending.answer_text.shows_a_lone_closing_tag());
        assert_eq!(learned_mode(), InlineThink::Observe);
        // A fenced block whose opening fence came in an earlier delta.
        let (_, pending) = drive_pending(
            &["example:\n```\n", "</think>\n", "```\ndone"],
            InlineThink::Observe,
        );
        assert!(!pending.answer_text.shows_a_lone_closing_tag());
        assert_eq!(learned_mode(), InlineThink::Observe);
        // A tag the template closed, with a backtick earlier on the line.
        let (_, pending) =
            drive_pending(&["use `x` then\n</think>\n\nanswer"], InlineThink::Observe);
        assert!(pending.answer_text.shows_a_lone_closing_tag());
        assert_eq!(learned_mode(), InlineThink::Split);
    }
    #[test]
    fn a_short_thinking_that_ends_inside_the_first_delta_still_splits() {
        crate::inline_think::reset_for_tests();
        let events = drive(&["</think> 38, 84"]);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(joined(&events, answer_text), "38, 84");
        let (_, pending) = drive_pending(&["</think> 38, 84"], InlineThink::Split);
        assert!(
            matches!(pending.inline_state, Inline::AfterTag { .. }),
            "closed by the tag, not a miss"
        );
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
    fn a_long_leading_whitespace_prefix_reads_the_same_however_the_server_chunks_it() {
        let spaces = "\n".repeat(70);
        // …then the tag: the whitespace is not the answer, in one delta or in seventy.
        let one = [format!("{spaces}<think>x</think>y")];
        let two = [spaces.clone(), "<think>x</think>y".to_owned()];
        let many: Vec<String> = std::iter::repeat_n("\n".to_owned(), 70)
            .chain(["<think>x</think>y".to_owned()])
            .collect();
        for deltas in [&one[..], &two[..], &many[..]] {
            let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
            let events = drive_mode(&refs, InlineThink::Observe);
            assert_eq!(
                joined(&events, reasoning_text),
                "x",
                "{} deltas",
                deltas.len()
            );
            assert_eq!(joined(&events, answer_text), "y", "{} deltas", deltas.len());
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
                messages,
                1,
                "{} deltas: no whitespace-only message",
                deltas.len()
            );
        }
        // …then answer text: the whitespace is the answer's own layout, kept whole.
        let one = [format!("{spaces}Hello")];
        let two = [spaces.clone(), "Hello".to_owned()];
        for deltas in [&one[..], &two[..]] {
            let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
            let events = drive_mode(&refs, InlineThink::Observe);
            assert_eq!(joined(&events, answer_text), format!("{spaces}Hello"));
        }
    }

    #[test]
    fn the_answer_keeps_its_layout_after_the_tag_however_the_server_chunks_it() {
        // An indented code block right after the tag: the separator newline
        // goes, the indentation stays, in one delta or in three.
        let same = [" thinking</think>\n    code"];
        let split = [" thinking</think>", "\n", "    code"];
        for deltas in [&same[..], &split[..]] {
            let events = drive(deltas);
            assert_eq!(joined(&events, reasoning_text), " thinking", "{deltas:?}");
            assert_eq!(joined(&events, answer_text), "    code", "{deltas:?}");
        }
        // The template's blank line after the tag is not part of the answer.
        let one = [" thinking</think>\n\nanswer"];
        let two = [" thinking</think>\n", "\nanswer"];
        for deltas in [&one[..], &two[..]] {
            let events = drive(deltas);
            assert_eq!(joined(&events, answer_text), "answer", "{deltas:?}");
        }
        // Spacing on the tag's own line is a separator too.
        let events = drive(&[" thinking</think> answer"]);
        assert_eq!(joined(&events, answer_text), "answer");
        // Indentation after that blank line is the answer's.
        let events = drive(&[" thinking</think>\n\n    indented"]);
        assert_eq!(joined(&events, answer_text), "    indented");
        // Whitespace and nothing else after the tag is no answer, however it arrives.
        let one = [" thinking</think>\n\n"];
        let two = [" thinking</think>", "\n", "\n"];
        for deltas in [&one[..], &two[..]] {
            let events = drive(deltas);
            assert_eq!(joined(&events, reasoning_text), " thinking", "{deltas:?}");
            assert_eq!(joined(&events, answer_text), "", "{deltas:?}");
        }
    }
    fn pieces(text: &str) -> Vec<String> {
        text.as_bytes()
            .chunks(16)
            .map(|chunk| String::from_utf8(chunk.to_vec()).expect("ascii"))
            .collect()
    }

    #[test]
    fn a_whitespace_prefix_arriving_in_small_pieces_is_resolved_from_the_new_bytes_only() {
        // 40,000 spaces sixteen bytes at a time, then the tag.
        let prefix = " ".repeat(40_000);
        let mut deltas = pieces(&prefix);
        deltas.push("<think>x</think>y".to_owned());
        let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
        let events = drive_mode(&refs, InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), "x");
        assert_eq!(joined(&events, answer_text), "y");

        // …then answer text: the whitespace is the answer's own, kept whole.
        let mut deltas = pieces(&prefix);
        deltas.push("Hello".to_owned());
        let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
        let events = drive_mode(&refs, InlineThink::Observe);
        assert_eq!(joined(&events, answer_text), format!("{prefix}Hello"));

        // After a closing tag the same: a newline and then four thousand
        // spaces sixteen bytes at a time, then more indentation: the newline is
        // the separator, every space after it is the answer's.
        let mut deltas = vec![" a</think>".to_owned()];
        deltas.extend(pieces(&format!("\n{}", " ".repeat(4_000))));
        deltas.push("    code".to_owned());
        let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
        let events = drive_mode(&refs, InlineThink::Split);
        assert_eq!(joined(&events, reasoning_text), " a");
        assert_eq!(
            joined(&events, answer_text),
            format!("{}code", " ".repeat(4_004))
        );
    }
    /// The items a stream opened, in order: `R` reasoning, `M` message.
    fn shape(events: &[ResponseEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                ResponseEvent::OutputItemAdded(ResponseItem::Reasoning { .. }) => Some('R'),
                ResponseEvent::OutputItemAdded(ResponseItem::Message { .. }) => Some('M'),
                _ => None,
            })
            .collect()
    }

    /// Every delta arrives for an item that is open: nothing may follow an
    /// item's `Done`. (Core treats a delta without its item as a protocol
    /// fault.)
    fn assert_well_ordered(events: &[ResponseEvent]) {
        let (mut reasoning, mut message) = (0usize, 0usize);
        for event in events {
            match event {
                ResponseEvent::OutputItemAdded(ResponseItem::Reasoning { .. }) => reasoning += 1,
                ResponseEvent::OutputItemAdded(ResponseItem::Message { role, .. })
                    if role == "assistant" =>
                {
                    message += 1
                }
                ResponseEvent::OutputItemDone(ResponseItem::Reasoning { .. }) => {
                    assert!(
                        reasoning > 0,
                        "a reasoning Done with no reasoning item open"
                    );
                    reasoning -= 1;
                }
                ResponseEvent::OutputItemDone(ResponseItem::Message { role, .. })
                    if role == "assistant" =>
                {
                    assert!(message > 0, "a message Done with no message item open");
                    message -= 1;
                }
                ResponseEvent::ReasoningContentDelta { .. } => {
                    assert!(reasoning > 0, "a reasoning delta after its item's Done")
                }
                ResponseEvent::OutputTextDelta(_) => {
                    assert!(message > 0, "a text delta after its item's Done")
                }
                _ => {}
            }
        }
    }

    /// Everything a test compares about one run of a stream.
    #[derive(Debug, PartialEq, Eq)]
    struct Outcome {
        reasoning: String,
        answer: String,
        items: String,
        explicit_open: bool,
        lone_close: bool,
    }

    fn outcome(deltas: &[&str], mode: InlineThink) -> Outcome {
        let (events, pending) = drive_pending(deltas, mode);
        assert_well_ordered(&events);
        Outcome {
            reasoning: joined(&events, reasoning_text),
            answer: joined(&events, answer_text),
            items: shape(&events),
            explicit_open: pending.explicit_span_closed(),
            lone_close: pending.answer_text.shows_a_lone_closing_tag(),
        }
    }

    /// The property behind every rule in this module: the same bytes read the
    /// same — the same reasoning, the same answer, the same items, the same
    /// evidence — however the server chunks them. Checked for every way of
    /// splitting each stream into two, and for one byte per delta.
    /// The stream's end is an item boundary like any other: what a rule still
    /// holds is settled there the same way.
    #[test]
    fn the_stream_end_settles_held_text_like_an_item_boundary() {
        // A held beginning of `<think>` that nothing completed was answer
        // text under `Observe`…
        let events = drive_mode(&["<thi"], InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), "");
        assert_eq!(joined(&events, answer_text), "<thi");
        // …and thinking under `Split`, where the stream starts inside it.
        let events = drive_mode(&["<thi"], InlineThink::Split);
        assert_eq!(joined(&events, reasoning_text), "<thi");
        assert_eq!(joined(&events, answer_text), "");
        let events = drive_mode(&["  <", "thi"], InlineThink::Split);
        assert_eq!(joined(&events, reasoning_text), "  <thi");
        assert_eq!(joined(&events, answer_text), "");
        // Whitespace alone is the whole answer when nothing else ever came.
        for mode in [InlineThink::Observe, InlineThink::Split] {
            let events = drive_mode(&["  ", " "], mode);
            assert_eq!(joined(&events, reasoning_text), "", "{mode:?}");
            assert_eq!(joined(&events, answer_text), "   ", "{mode:?}");
        }
    }

    #[test]
    fn the_same_bytes_read_the_same_however_they_are_chunked() {
        let streams: [(&str, InlineThink); 23] = [
            (" thinking more </think> the answer", InlineThink::Split),
            ("<think>reasoned</think> the answer", InlineThink::Observe),
            (
                " \n<think>reasoned</think>\n\n    indented answer",
                InlineThink::Observe,
            ),
            (
                "Example: <think>literal</think> complete",
                InlineThink::Observe,
            ),
            ("</think> the answer", InlineThink::Split),
            ("<b>reason</b></think>answer", InlineThink::Split),
            (
                " thinking</think>\n\n    code\n    more",
                InlineThink::Split,
            ),
            (" thinking</think>\n    \n", InlineThink::Split),
            (" still thinking, never closed", InlineThink::Split),
            (
                " plain answer with a stray < and a `tick",
                InlineThink::Observe,
            ),
            ("<think>a</think>x<think>b</think>y", InlineThink::Observe),
            (
                "thinking <tag attr=\"1\"> text </think> answer",
                InlineThink::Split,
            ),
            ("<thi", InlineThink::Observe),
            ("   ", InlineThink::Observe),
            ("<thi", InlineThink::Split),
            ("<", InlineThink::Split),
            ("  <thi", InlineThink::Split),
            (
                " think\n\n    code\n</think>\n\n    indented answer",
                InlineThink::Split,
            ),
            (
                " think\n\n```\ncode\n```\n</think>\n\n    answer",
                InlineThink::Split,
            ),
            ("</think>", InlineThink::Split),
            ("<think></think>", InlineThink::Observe),
            ("\t<think>x</think>\t answer", InlineThink::Observe),
            (" x</th", InlineThink::Split),
        ];
        for (bytes, mode) in streams {
            let expected = outcome(&[bytes], mode);
            for cut in 1..bytes.len() {
                if !bytes.is_char_boundary(cut) {
                    continue;
                }
                let got = outcome(&[&bytes[..cut], &bytes[cut..]], mode);
                assert_eq!(got, expected, "{mode:?} {bytes:?} cut at {cut}");
            }
            let single: Vec<&str> = bytes
                .char_indices()
                .map(|(at, c)| &bytes[at..at + c.len_utf8()])
                .collect();
            assert_eq!(
                outcome(&single, mode),
                expected,
                "{mode:?} {bytes:?} one byte per delta"
            );
        }
    }
    /// A paused attempt is flushed without a terminal and the turn continues
    /// in another attempt: what the flush settled must not decide the start
    /// of what follows.
    #[test]
    fn a_pause_on_whitespace_does_not_settle_the_stream_start() {
        crate::inline_think::reset_for_tests();
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(InlineThink::Observe, Some(test_key()));
        let text = |delta: &str| {
            Item::Event(StreamEvent::Text {
                part: part_of(0),
                text: delta.to_owned(),
            })
        };
        let mut events = Vec::new();
        crate::convert_response::rig_event_to_response_events(text("  "), &mut pending)
            .expect("events");
        events.extend(
            crate::convert_response::paused_final_events(
                StreamTerminal {
                    finish_reason: None,
                    response_id: None,
                    model: None,
                    usage: rig_core::completion::Usage::default(),
                },
                &mut pending,
            )
            .expect("paused flush"),
        );
        assert_eq!(
            joined(&events, answer_text),
            "  ",
            "the pause flushes the whitespace"
        );
        events.extend(
            crate::convert_response::rig_event_to_response_events(
                text("<think>x</think> answer"),
                &mut pending,
            )
            .expect("events"),
        );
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
        assert_eq!(joined(&events, reasoning_text), "x");
        assert_eq!(joined(&events, answer_text), "  answer");
        assert!(pending.explicit_span_closed());
    }
    /// A stream that fails its final checks is no evidence, though it showed
    /// a closing tag. The tool call below is never confirmed, so the terminal
    /// fails inside the final checks — after the text was already shown.
    #[test]
    fn a_stream_failing_its_final_checks_is_no_evidence() {
        crate::inline_think::reset_for_tests();
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(InlineThink::Observe, Some(test_key()));
        let text = |delta: &str| {
            Item::Event(StreamEvent::Text {
                part: part_of(0),
                text: delta.to_owned(),
            })
        };
        crate::convert_response::rig_event_to_response_events(
            text("thinking </think> answer"),
            &mut pending,
        )
        .expect("events");
        assert!(
            pending.answer_text.shows_a_lone_closing_tag(),
            "the text shows the tag"
        );
        crate::convert_response::rig_event_to_response_events(
            Item::Event(StreamEvent::Start {
                part: part_of(1),
                kind: PartKind::ToolCall,
                name: Some(
                    rig_core::completion::message::ToolName::new("lookup")
                        .expect("non-empty tool name"),
                ),
            }),
            &mut pending,
        )
        .expect("events");
        crate::convert_response::rig_event_to_response_events(
            Item::Event(StreamEvent::Arguments {
                part: part_of(1),
                json: "{\"q\":".to_owned(),
            }),
            &mut pending,
        )
        .expect("events");
        let terminal = crate::convert_response::handle_stream_terminal(
            StreamTerminal {
                finish_reason: Some(FinishReason::ToolCalls),
                response_id: None,
                model: None,
                usage: rig_core::completion::Usage::default(),
            },
            &mut pending,
        );
        assert!(
            terminal.is_err(),
            "the unconfirmed tool call fails the stream"
        );
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Observe,
            "a failed stream taught nothing"
        );
        crate::inline_think::reset_for_tests();
    }
    /// Drives `deltas` with a confirmed tool call between `before` and `after`:
    /// text, a whole tool call, text. Returns the events and the state.
    fn drive_across_tool(
        before: &str,
        after: &str,
        mode: InlineThink,
    ) -> (Vec<ResponseEvent>, PendingRigMessage) {
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(mode, Some(test_key()));
        let text = |delta: &str, part: u32| {
            Item::Event(StreamEvent::Text {
                part: part_of(part),
                text: delta.to_owned(),
            })
        };
        let mut out = Vec::new();
        let name = rig_core::completion::message::ToolName::new("lookup").expect("name");
        let call = rig_core::completion::message::ToolCall::from_wire(
            "call-1",
            rig_core::completion::message::ToolFunction {
                name: name.clone(),
                arguments: serde_json::Map::new(),
                invalid_arguments: None,
            },
        );
        for event in [
            text(before, 0),
            Item::Event(StreamEvent::Start {
                part: part_of(1),
                kind: PartKind::ToolCall,
                name: Some(name),
            }),
            Item::Event(StreamEvent::Arguments {
                part: part_of(1),
                json: "{}".to_owned(),
            }),
            Item::Event(StreamEvent::End {
                part: part_of(1),
                content: rig_core::completion::message::AssistantContent::ToolCall(call),
            }),
            text(after, 2),
        ] {
            out.extend(
                crate::convert_response::rig_event_to_response_events(event, &mut pending)
                    .expect("events"),
            );
        }
        out.extend(
            crate::convert_response::handle_stream_terminal(
                StreamTerminal {
                    finish_reason: Some(FinishReason::ToolCalls),
                    response_id: None,
                    model: None,
                    usage: rig_core::completion::Usage::default(),
                },
                &mut pending,
            )
            .expect("terminal"),
        );
        assert_well_ordered(&out);
        (out, pending)
    }

    /// Text before a tool call and text after it are two message items. What
    /// the stream's start still holds when the call comes belongs before the
    /// call: it cannot be the first half of a tag that the next item closes.
    #[test]
    fn a_tag_stitched_across_a_tool_call_opens_no_span() {
        for mode in [InlineThink::Observe, InlineThink::Split] {
            let (events, _) = drive_across_tool("<thi", "nk> tail", mode);
            // Under `Split` the stream starts inside the thinking, so both
            // halves are thinking; under `Observe` both are answer text.
            // Neither opens a span from halves that never met.
            let items = shape(&events);
            match mode {
                InlineThink::Observe => {
                    assert_eq!(joined(&events, reasoning_text), "");
                    assert_eq!(joined(&events, answer_text), "<think> tail");
                    assert_eq!(items, "MM", "two message items, no reasoning");
                }
                InlineThink::Split => {
                    assert_eq!(joined(&events, reasoning_text), "<think> tail");
                    assert_eq!(joined(&events, answer_text), "");
                    assert_eq!(items, "RR", "a reasoning item on each side of the call");
                }
                InlineThink::Off => {}
            }
        }
        // Whitespace held at the call carries nothing and opens nothing.
        let (events, _) = drive_across_tool("  ", "answer", InlineThink::Observe);
        assert_eq!(joined(&events, answer_text), "answer");
        // A real tag after the call, with nothing but whitespace before it, is
        // still the stream's start.
        let (events, pending) =
            drive_across_tool("  ", "<think>x</think> answer", InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), "x");
        assert_eq!(joined(&events, answer_text), "answer");
        assert!(pending.explicit_span_closed());
    }
    /// The same at the other item boundary: a native reasoning part. Text
    /// before it and text after it are two message items.
    #[test]
    fn a_tag_stitched_across_a_reasoning_item_opens_no_span() {
        crate::inline_think::reset_for_tests();
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(InlineThink::Observe, Some(test_key()));
        let mut events = Vec::new();
        for event in [
            Item::Event(StreamEvent::Text {
                part: part_of(0),
                text: "<thi".to_owned(),
            }),
            Item::Event(StreamEvent::Reasoning {
                part: part_of(1),
                text: "native".to_owned(),
            }),
            Item::Event(StreamEvent::Text {
                part: part_of(2),
                text: "nk> tail".to_owned(),
            }),
        ] {
            events.extend(
                crate::convert_response::rig_event_to_response_events(event, &mut pending)
                    .expect("events"),
            );
        }
        events.extend(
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
        assert_eq!(joined(&events, reasoning_text), "native");
        assert_eq!(joined(&events, answer_text), "<think> tail");
        assert_eq!(shape(&events), "MRM", "text, reasoning, text: three items");
        assert!(
            !pending.explicit_span_closed(),
            "no span from stitched halves"
        );
        assert_eq!(learned_mode(), InlineThink::Observe, "and nothing learned");
    }
    /// Drives `before`, a native reasoning part, `after`, to the stream's end.
    fn drive_across_reasoning(
        before: &str,
        after: &str,
        mode: InlineThink,
    ) -> (Vec<ResponseEvent>, PendingRigMessage) {
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(mode, Some(test_key()));
        let text = |delta: &str, part: u32| {
            Item::Event(StreamEvent::Text {
                part: part_of(part),
                text: delta.to_owned(),
            })
        };
        let mut out = Vec::new();
        for event in [
            text(before, 0),
            Item::Event(StreamEvent::Reasoning {
                part: part_of(1),
                text: "native".to_owned(),
            }),
            text(after, 2),
        ] {
            out.extend(
                crate::convert_response::rig_event_to_response_events(event, &mut pending)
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
        assert_well_ordered(&out);
        (out, pending)
    }

    /// What a rule holds when an item ends belongs to that item — in every
    /// state, not only at the stream's start. A half closing tag held inside
    /// the span is thinking text; it is not completed by the next item, which
    /// would close the span early and swallow that item's text.
    #[test]
    fn a_half_closing_tag_inside_the_span_is_not_stitched_across_an_item() {
        let check = |events: &[ResponseEvent], pending: &PendingRigMessage, stitched: &str| {
            assert_eq!(joined(events, reasoning_text), stitched);
            assert_eq!(joined(events, answer_text), "", "the span never closed");
            assert!(!pending.explicit_span_closed());
        };
        let (events, pending) =
            drive_across_tool("<think>plan </thi", "nk> ordinary", InlineThink::Observe);
        check(&events, &pending, "plan </think> ordinary");
        let (events, pending) =
            drive_across_reasoning("<think>plan </thi", "nk> ordinary", InlineThink::Observe);
        // The native part's text arrives between the two halves.
        let between = format!("plan </thi{}nk> ordinary", "native");
        check(&events, &pending, &between);
    }

    /// A span that straddles a tool call closes its reasoning item at the
    /// call and continues in a new one; nothing arrives for an item after its
    /// `Done`.
    #[test]
    fn a_span_straddling_a_tool_call_is_two_reasoning_items() {
        let (events, pending) = drive_across_tool(
            "<think>ahead ",
            "behind</think> the answer",
            InlineThink::Observe,
        );
        assert_eq!(joined(&events, reasoning_text), "ahead behind");
        assert_eq!(joined(&events, answer_text), "the answer");
        assert_eq!(
            shape(&events),
            "RRM",
            "reasoning, reasoning, answer: a call between (not in the shape)"
        );
        assert!(pending.explicit_span_closed());
    }

    /// Whitespace held after a closing tag is the answer's separator or
    /// indentation — of the item it came in. It does not travel to the next.
    #[test]
    fn whitespace_held_after_the_tag_does_not_move_to_the_next_item() {
        let (events, _) =
            drive_across_tool("<think>x</think>\n    ", "answer", InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), "x");
        assert_eq!(joined(&events, answer_text), "answer");
        let (events, _) =
            drive_across_reasoning("<think>x</think>\n    ", "answer", InlineThink::Observe);
        assert_eq!(joined(&events, reasoning_text), "xnative");
        assert_eq!(joined(&events, answer_text), "answer");
    }

    /// A stream that handed the tool layer arguments nothing can parse is no
    /// evidence: the request that continues the turn can fail on them.
    #[test]
    fn a_stream_with_arguments_nothing_parses_is_no_evidence() {
        crate::inline_think::reset_for_tests();
        let mut pending =
            PendingRigMessage::new(std::sync::Arc::new(Default::default()), "test".into())
                .with_inline_think(InlineThink::Observe, Some(test_key()));
        let mut events = Vec::new();
        let name = rig_core::completion::message::ToolName::new("lookup").expect("name");
        let mut call = rig_core::completion::message::ToolCall::from_wire(
            "call-1",
            rig_core::completion::message::ToolFunction {
                name: name.clone(),
                arguments: serde_json::Map::new(),
                invalid_arguments: Some("{".to_owned()),
            },
        );
        // As from the wire: the call keeps the provider's item, so its
        // arguments are handed to the tool layer, not treated as cut.
        call.native = Some(rig_core::completion::message::Native {
            item: serde_json::json!({"arguments": "{"}),
            fingerprint: rig_core::completion::message::Fingerprint::of(&serde_json::json!({
                "arguments": "{"
            })),
            baseline: None,
            edited: false,
            blob_slot: None,
        });
        for event in [
            Item::Event(StreamEvent::Text {
                part: part_of(0),
                text: "thinking </think> answer".to_owned(),
            }),
            Item::Event(StreamEvent::Start {
                part: part_of(1),
                kind: PartKind::ToolCall,
                name: Some(name),
            }),
            Item::Event(StreamEvent::Arguments {
                part: part_of(1),
                json: "{".to_owned(),
            }),
            Item::Event(StreamEvent::End {
                part: part_of(1),
                content: rig_core::completion::message::AssistantContent::ToolCall(call),
            }),
        ] {
            events.extend(
                crate::convert_response::rig_event_to_response_events(event, &mut pending)
                    .expect("events"),
            );
        }
        events.extend(
            crate::convert_response::handle_stream_terminal(
                StreamTerminal {
                    finish_reason: Some(FinishReason::Stop),
                    response_id: None,
                    model: None,
                    usage: rig_core::completion::Usage::default(),
                },
                &mut pending,
            )
            .expect("the stream itself completes: the tool layer answers the model"),
        );
        assert!(pending.answer_text.shows_a_lone_closing_tag());
        assert_eq!(
            crate::inline_think::resolve(None, Some(&test_key())),
            InlineThink::Observe,
            "nothing learned from a stream whose tool call nothing can parse"
        );
        crate::inline_think::reset_for_tests();
    }
    /// A split stream that is nothing but a partial closing tag: the stream's
    /// end flushes the held text to reasoning, so the answer is empty. That
    /// contradicts what was learned and must drop the key — the evidence has
    /// to be read after the end-of-stream flush, not before it.
    #[test]
    fn a_split_stream_of_only_a_partial_tag_drops_the_key_at_its_end() {
        for deltas in [&["</thi"][..], &["<"][..], &["<", "/thi"][..]] {
            crate::inline_think::reset_for_tests();
            record(crate::inline_think::Evidence::LoneClose);
            assert_eq!(
                crate::inline_think::resolve(None, Some(&test_key())),
                InlineThink::Split,
                "learned"
            );
            let (events, _) = drive_pending(deltas, InlineThink::Split);
            assert_eq!(
                joined(&events, answer_text),
                "",
                "{deltas:?}: nothing but reasoning came out"
            );
            assert!(
                joined(&events, reasoning_text).starts_with('<'),
                "{deltas:?}"
            );
            assert_eq!(
                crate::inline_think::resolve(None, Some(&test_key())),
                InlineThink::Observe,
                "{deltas:?}: the deployment contradicted what was learned"
            );
        }
        crate::inline_think::reset_for_tests();
    }
}
