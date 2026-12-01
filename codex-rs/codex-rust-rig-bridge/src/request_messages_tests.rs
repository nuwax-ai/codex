use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

fn legacy_group(
    index: usize,
    blocks: Vec<Value>,
    item_index: usize,
    anchor: usize,
) -> crate::hosted_replay::ReplayGroup {
    crate::hosted_replay::ReplayGroup {
        index,
        block_sites: Some(vec![
            crate::hosted_replay::BlockSite {
                layout: 0,
                wire: crate::hosted_replay::UNKNOWN_WIRE_INDEX
            };
            blocks.len()
        ]),
        blocks,
        layouts: vec![Vec::new()],
        responses: vec![crate::hosted_replay::ResponseSite {
            id: format!("legacyhistory{item_index}"),
            anchor,
            segments: Vec::new(),
        }],
        cited_text: Vec::new(),
    }
}

fn envelope(payload: serde_json::Value) -> serde_json::Value {
    // Same-source v1 envelope for these conversion tests; the gate itself is
    // covered by hosted_replay_tests.
    json!({"version": 1, "source": "source", "blocks": payload})
}

#[test]
fn hosted_replay_tracks_each_assistant_across_user_turns() {
    let assistant_items = [
        json!({"type":"function_call", "name":"lookup", "call_id":"call-1", "arguments":"{}"}),
        json!({"type":"custom_tool_call", "name":"custom", "call_id":"call-2", "input":"raw"}),
        json!({"type":"agent_message", "author":"worker", "recipient":"main", "content":[{"type":"input_text", "text":"result"}]}),
        json!({"type":"message", "role":"assistant", "content":[{"type":"output_text", "text":"answer"}]}),
    ];
    let expected_blocks = json!([
        {"type": "server_tool_use", "id": "search-2", "name": "web_search",
         "input": {"query": "new turn"}}
    ])
    .as_array()
    .expect("blocks")
    .clone();
    let blocks = envelope(json!(expected_blocks));
    for first in &assistant_items {
        // A search-only second turn must still get its own assistant message.
        for second in std::iter::once(None).chain(assistant_items.iter().map(Some)) {
            let mut input = vec![
                first.clone(),
                json!({"type":"message", "role":"user", "content":[{"type":"input_text", "text":"follow up"}]}),
            ];
            input.extend(second.cloned().map(|mut item| {
                if item.get("call_id").is_some() {
                    item["call_id"] = json!("second-call");
                }
                item
            }));
            input.push(json!({"type":"web_search_call", "wire_blocks":blocks}));
            let items: Vec<ResponseItem> = input
                .into_iter()
                .map(|item| serde_json::from_value(item).expect("history item"))
                .collect();
            let mut replay = Vec::new();
            let messages =
                convert_response_items(&items, RigProtocol::Anthropic, "source", &mut replay)
                    .expect("convert history");
            assert_eq!(
                messages
                    .iter()
                    .filter(|message| matches!(message, Message::Assistant { .. }))
                    .count(),
                2
            );
            assert_eq!(
                replay,
                vec![legacy_group(
                    1,
                    expected_blocks.clone(),
                    items.len() - 1,
                    usize::from(second.is_some())
                )]
            );
            assert!(matches!(messages.last(), Some(Message::Assistant { .. })));
        }
    }
}

#[test]
fn hosted_replay_after_tool_result_does_not_attach_to_the_tool_call_turn() {
    let expected_blocks = json!([
        {"type": "server_tool_use", "id": "search-2", "name": "web_search",
         "input": {"query": "after tool"}}
    ])
    .as_array()
    .expect("blocks")
    .clone();
    let blocks = envelope(json!(expected_blocks));
    let items = serde_json::from_value::<Vec<ResponseItem>>(json!([
        {"type":"function_call", "name":"lookup", "call_id":"call-1", "arguments":"{}"},
        {"type":"function_call_output", "call_id":"call-1", "output":"result"},
        {"type":"web_search_call", "wire_blocks":blocks}
    ]))
    .expect("history");
    let mut replay = Vec::new();
    let messages = convert_response_items(&items, RigProtocol::Anthropic, "source", &mut replay)
        .expect("convert history");
    assert_eq!(messages.len(), 3);
    assert_eq!(replay, vec![legacy_group(1, expected_blocks, 2, 0)]);
    let Some(Message::Assistant(assistant)) = messages.last() else {
        panic!("search assistant");
    };
    assert_eq!(assistant.content.len(), 1);
    let AssistantContent::Text(anchor) = &assistant.content[0] else {
        panic!("SDK raw-content anchor");
    };
    // 0.44 Text carries no side channel: the anchor is the marker constant
    // the transport strips before splicing the raw group; the replayed
    // blocks themselves are asserted via the replay groups above.
    assert_eq!(anchor.text, crate::hosted_replay::SDK_ANCHOR_TEXT);
}

#[test]
fn late_result_only_projection_uses_the_validated_original_call_as_its_sdk_anchor() {
    let call = json!({"type":"server_tool_use", "id":"late", "name":"web_search", "input":{}, "vendor":"preserve"});
    let result = json!({"type":"tool_result", "tool_use_id":"late", "content":"GLM result", "vendor":"preserve"});
    let items = serde_json::from_value::<Vec<ResponseItem>>(json!([
        {"type":"web_search_call", "wire_blocks":envelope(json!([call]))},
        {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"next"}]},
        {"type":"web_search_call", "wire_blocks":envelope(json!([call, result]))},
    ]))
    .expect("history");
    let mut replay = Vec::new();
    let messages = convert_response_items(&items, RigProtocol::Anthropic, "source", &mut replay)
        .expect("convert late result");
    assert_eq!(
        replay,
        vec![
            legacy_group(0, vec![call], 0, 0),
            legacy_group(1, vec![result], 2, 0),
        ]
    );
    let Some(Message::Assistant(assistant)) = messages.last() else {
        panic!("late assistant");
    };
    let AssistantContent::Text(anchor) = &assistant.content[0] else {
        panic!("raw call anchor");
    };
    // Position marker only; the kept blocks are asserted via the replay
    // groups (the call stays at its original history position there).
    assert_eq!(anchor.text, crate::hosted_replay::SDK_ANCHOR_TEXT);
}

#[test]
fn legacy_and_foreign_payloads_do_not_replay_and_create_no_assistant() {
    for (label, payload) in [
        (
            "legacy bare array",
            json!([
                {"type": "server_tool_use", "id": "old", "name": "web_search", "input": {}}
            ]),
        ),
        (
            "foreign source",
            json!({"version": 1, "source": "Anthropic:other", "blocks": [
                {"type": "server_tool_use", "id": "x", "name": "web_search", "input": {}}
            ]}),
        ),
        ("unrecognized shape", json!({"unexpected": true})),
        (
            "malformed call input",
            envelope(json!([
                {"type":"server_tool_use", "id":"x", "name":"web_search", "input":[]}
            ])),
        ),
        (
            "missing call name",
            envelope(json!([
                {"type":"server_tool_use", "id":"x", "input":{}}
            ])),
        ),
        (
            "oversized loaded call",
            envelope(json!([
                {"type":"server_tool_use", "id":"x", "name":"web_search", "input":{"query":"x".repeat(crate::hosted_replay::MAX_PAIR_BYTES)}}
            ])),
        ),
    ] {
        let items = serde_json::from_value::<Vec<ResponseItem>>(json!([
            {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"q"}]},
            {"type":"web_search_call", "wire_blocks":payload}
        ]))
        .expect("history");
        let mut replay = Vec::new();
        let messages =
            convert_response_items(&items, RigProtocol::Anthropic, "source", &mut replay)
                .expect("convert history");
        assert!(replay.is_empty(), "{label} must not replay");
        assert!(
            !messages
                .iter()
                .any(|message| matches!(message, Message::Assistant { .. })),
            "{label} must not synthesize an assistant message"
        );
    }
}

/// Chat 线没有顶层 instructions/system 字段，system 只能占 messages 里的角色。
/// 严格模板（Qwen 的 chat_template）要求 system 只出现在 messages[0]，否则整轮 400
/// `System message must be at the beginning.`。回归用例来自 2026-12-01 的真实请求：
/// `[基础指令][会话人设][user]` 被发成两条 system。
#[test]
fn chat_merges_the_instruction_prefix_into_one_leading_system() {
    let base =
        "You are the Qwen3.6-35B-A3B-NVFP4 model, running as a coding agent in nuwax-harness";
    let persona = "## Role\n\nYou are a professional personal assistant **equipped with a powerful computer**";
    let items = serde_json::from_value::<Vec<ResponseItem>>(json!([
        {"type":"message", "role":"developer", "content":[{"type":"input_text", "text": base}]},
        {"type":"message", "role":"developer", "content":[{"type":"input_text", "text": persona}]},
        {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"你给test4群里发一个你好的消息"}]}
    ]))
    .expect("history");
    let mut replay = Vec::new();
    let messages = convert_response_items(&items, RigProtocol::Chat, "source", &mut replay)
        .expect("convert history");

    let systems: Vec<&str> = messages
        .iter()
        .filter_map(|message| match message {
            Message::System { content } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(systems, vec![format!("{base}\n\n{persona}")]);
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(matches!(messages[0], Message::System { .. }));
    assert!(matches!(messages[1], Message::User { .. }));

    // 出网形状：role=system 只出现一次且位于首位。
    let wire = serde_json::to_value(&messages).expect("serialize");
    let roles: Vec<&str> = wire
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|message| message.get("role").and_then(Value::as_str))
        .collect();
    assert_eq!(roles, vec!["system", "user"]);
}

/// 运行期通知（如命令授权通过）会作为 developer 项插进对话中间；Chat 线同样收拢到
/// 领先 system，否则严格模板一样拒绝。
#[test]
fn chat_hoists_mid_conversation_system_into_the_leading_one() {
    let items = serde_json::from_value::<Vec<ResponseItem>>(json!([
        {"type":"message", "role":"developer", "content":[{"type":"input_text", "text":"base"}]},
        {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"q1"}]},
        {"type":"message", "role":"developer", "content":[{"type":"input_text", "text":"Approved command prefix saved"}]},
        {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"q2"}]}
    ]))
    .expect("history");
    let mut replay = Vec::new();
    let messages = convert_response_items(&items, RigProtocol::Chat, "source", &mut replay)
        .expect("convert history");
    assert_eq!(messages.len(), 3, "{messages:?}");
    let Some(Message::System { content }) = messages.first() else {
        panic!("leading system");
    };
    assert_eq!(content, "base\n\nApproved command prefix saved");
    assert_eq!(
        messages
            .iter()
            .filter(|message| matches!(message, Message::System { .. }))
            .count(),
        1
    );
}

/// Anthropic 线不变：system 保持历史位置，由 SDK 提升为顶层 system 字段。
#[test]
fn anthropic_keeps_system_at_its_history_position() {
    let items = serde_json::from_value::<Vec<ResponseItem>>(json!([
        {"type":"message", "role":"developer", "content":[{"type":"input_text", "text":"base"}]},
        {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"q1"}]},
        {"type":"message", "role":"developer", "content":[{"type":"input_text", "text":"notice"}]},
        {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"q2"}]}
    ]))
    .expect("history");
    let mut replay = Vec::new();
    let messages = convert_response_items(&items, RigProtocol::Anthropic, "source", &mut replay)
        .expect("convert history");
    assert_eq!(messages.len(), 4, "{messages:?}");
    let systems: Vec<&str> = messages
        .iter()
        .filter_map(|message| match message {
            Message::System { content } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(systems, vec!["base", "notice"]);
    assert!(matches!(messages[0], Message::System { .. }));
    assert!(matches!(messages[2], Message::System { .. }));
}

/// 空 system 片段不产生空消息，也不污染合并结果。
#[test]
fn chat_drops_empty_system_fragments() {
    let items = serde_json::from_value::<Vec<ResponseItem>>(json!([
        {"type":"message", "role":"developer", "content":[{"type":"input_text", "text":""}]},
        {"type":"message", "role":"user", "content":[{"type":"input_text", "text":"q"}]}
    ]))
    .expect("history");
    let mut replay = Vec::new();
    let messages = convert_response_items(&items, RigProtocol::Chat, "source", &mut replay)
        .expect("convert history");
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(matches!(messages[0], Message::User { .. }));
}
