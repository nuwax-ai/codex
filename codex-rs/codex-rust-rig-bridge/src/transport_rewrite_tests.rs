//! Wire-shape tests for the Chat/Anthropic body rewrite, asserting the exact
//! serialized body the transport sends — no HTTP stack needed.

use crate::RigProtocol;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::collections::HashMap;

fn rewrite<'a>(
    protocol: RigProtocol,
    tool_strict: &'a HashMap<String, bool>,
    tool_result_errors: &'a HashMap<String, bool>,
    anthropic_server_tools: &'a [Value],
    anthropic_tool_choice: Option<&'a Value>,
) -> super::ChatFamilyRewrite<'a> {
    super::ChatFamilyRewrite {
        anthropic_pause_raw_content: None,
        protocol,
        websearch_replay: &[],
        disable_anthropic_parallel: false,
        tool_strict,
        tool_result_errors,
        anthropic_server_tools,
        anthropic_tool_choice,
        anthropic_service_tier: None,
        chat_drop_orphan_tool_choice: false,
    }
}

#[test]
fn strict_false_is_omitted_on_chat_and_anthropic_but_true_is_kept() {
    let strict = HashMap::from([("shell".to_string(), true), ("lookup".to_string(), false)]);
    let errors = HashMap::new();

    let mut chat = json!({
        "model": "m",
        "messages": [],
        "tools": [
            {"type": "function", "function": {"name": "shell", "description": "", "parameters": {}}},
            {"type": "function", "function": {"name": "lookup", "description": "", "parameters": {}, "strict": false}},
        ],
    });
    rewrite(RigProtocol::Chat, &strict, &errors, &[], None).apply(&mut chat);
    assert_eq!(
        chat["tools"][0]["function"]["strict"],
        json!(true),
        "strict:true still reaches the wire"
    );
    assert!(
        chat["tools"][1]["function"].get("strict").is_none(),
        "strict:false is removed from Chat tools: {chat}"
    );

    let mut anthropic = json!({
        "model": "m",
        "messages": [],
        "tools": [
            {"name": "shell", "input_schema": {}},
            {"name": "lookup", "input_schema": {}, "strict": false},
        ],
    });
    rewrite(RigProtocol::Anthropic, &strict, &errors, &[], None).apply(&mut anthropic);
    assert_eq!(
        anthropic["tools"][0]["strict"],
        json!(true),
        "strict:true still reaches the wire"
    );
    assert!(
        anthropic["tools"][1].get("strict").is_none(),
        "strict:false is removed from Anthropic tools: {anthropic}"
    );
}

#[test]
fn hosted_only_anthropic_restores_tool_choice_with_parallel_flag() {
    let server_tool = json!({
        "type": "web_search_20250305",
        "name": "web_search",
        "allowed_domains": ["docs.rs"],
    });
    let server_tools = vec![server_tool.clone()];
    let choice = json!({"type": "auto"});
    let strict = HashMap::new();
    let result_errors = HashMap::new();
    let mut rewrite = rewrite(
        RigProtocol::Anthropic,
        &strict,
        &result_errors,
        &server_tools,
        Some(&choice),
    );
    rewrite.disable_anthropic_parallel = true;
    // 0.44 serializes raw server tools itself (additional_params); the
    // rewrite restores only the `tool_choice` rig dropped with no typed
    // tools, and the serialized body carries the raw tools already.
    let mut body = json!({"model": "m", "messages": [], "tools": [server_tool]});
    assert!(rewrite.needed());
    rewrite.apply(&mut body);
    assert_eq!(
        body,
        json!({
            "model": "m",
            "messages": [],
            "tools": [server_tool],
            "tool_choice": {"type": "auto", "disable_parallel_tool_use": true},
        })
    );
}

#[test]
fn restored_none_choice_is_never_parallel_disabled() {
    let server_tools = vec![json!({"type": "web_search_20250305", "name": "web_search"})];
    let choice = json!({"type": "none"});
    let strict = HashMap::new();
    let result_errors = HashMap::new();
    let mut rewrite = rewrite(
        RigProtocol::Anthropic,
        &strict,
        &result_errors,
        &server_tools,
        Some(&choice),
    );
    rewrite.disable_anthropic_parallel = true;
    let mut body = json!({"model": "m", "messages": []});
    rewrite.apply(&mut body);
    assert_eq!(
        body["tool_choice"],
        json!({"type": "none"}),
        "a restored `none` choice must not gain disable_parallel_tool_use"
    );
}

#[test]
fn serialized_rig_choice_is_not_overwritten_by_the_restore() {
    let server_tools = vec![json!({"type": "web_search_20250305", "name": "web_search"})];
    let choice = json!({"type": "auto"});
    let strict = HashMap::new();
    let result_errors = HashMap::new();
    let rewrite = rewrite(
        RigProtocol::Anthropic,
        &strict,
        &result_errors,
        &server_tools,
        Some(&choice),
    );
    // Mixed tools: rig serialized the function and raw server tools plus
    // its own tool_choice.
    let mut body = json!({
        "model": "m",
        "messages": [],
        "tools": [{"name": "shell", "input_schema": {}}, server_tools[0].clone()],
        "tool_choice": {"type": "any"},
    });
    rewrite.apply(&mut body);
    assert_eq!(body["tool_choice"], json!({"type": "any"}));
    assert_eq!(body["tools"].as_array().map(Vec::len), Some(2));
}

#[test]
fn chat_dangling_tool_choice_is_dropped_when_no_tools_are_advertised() {
    let strict = HashMap::new();
    let result_errors = HashMap::new();
    let mut rewrite = rewrite(RigProtocol::Chat, &strict, &result_errors, &[], None);
    rewrite.chat_drop_orphan_tool_choice = true;
    assert!(rewrite.needed());
    let mut body = json!({
        "model": "m",
        "messages": [],
        "tool_choice": "auto",
        "parallel_tool_calls": false,
    });
    rewrite.apply(&mut body);
    assert!(
        body.get("tool_choice").is_none(),
        "a dangling Chat tool_choice must be removed: {body}"
    );
}

#[test]
fn strict_flags_and_service_tier_survive_the_extraction() {
    let strict = HashMap::from([("shell".to_string(), true)]);
    let result_errors = HashMap::new();
    let mut rewrite = rewrite(RigProtocol::Anthropic, &strict, &result_errors, &[], None);
    let tier = "standard_only".to_string();
    rewrite.anthropic_service_tier = Some(&tier);
    let mut body = json!({
        "model": "m",
        "messages": [],
        "tools": [{"name": "shell", "input_schema": {}}],
        "output_config": {"format": {"type": "json_schema", "schema": {}}},
    });
    rewrite.apply(&mut body);
    assert_eq!(body["tools"][0]["strict"], json!(true));
    // Effort no longer lands here: it rides rig's typed channel
    // (`reasoning_effort`), which refuses a tier the model does not take
    // before the body is serialized. What is left must not disturb rig's own
    // `output_config`.
    assert!(
        body["output_config"].get("effort").is_none(),
        "the body rewrite must not carry effort any more: {}",
        body["output_config"]
    );
    assert_eq!(
        body["output_config"]["format"]["type"],
        json!("json_schema"),
        "the rewrite must keep rig's serialized output_config.format"
    );
    assert_eq!(body["service_tier"], json!("standard_only"));
}

#[test]
fn responses_passthrough_is_never_rewritten() {
    let strict = HashMap::new();
    let result_errors = HashMap::new();
    let mut rewrite = rewrite(RigProtocol::Responses, &strict, &result_errors, &[], None);
    rewrite.disable_anthropic_parallel = true;
    rewrite.chat_drop_orphan_tool_choice = true;
    assert!(!rewrite.needed());
}

#[tokio::test]
async fn wire_tee_caps_its_buffer_and_passes_every_chunk_through() {
    use bytes::Bytes;
    use futures::StreamExt;
    use std::sync::Arc;
    use std::sync::Mutex;

    let cap = super::WIRE_TEE_CAP_BYTES;
    let recorder = Arc::new(Mutex::new(Vec::<u8>::new()));
    // 12 MiB in 1 MiB chunks: well past the cap, all chunks must still flow.
    let chunk = Bytes::from(vec![b'x'; 1024 * 1024]);
    let source = futures::stream::iter((0..12).map(move |_| Ok(chunk.clone())));
    let body = Box::pin(source) as rig_core::http_client::BoxedStream;
    let tee = super::tee_wire_bytes(body, Some(recorder.clone()));
    let passed: Vec<_> = tee.collect().await;
    assert_eq!(passed.len(), 12, "the cap must never drop stream chunks");
    assert!(
        passed
            .iter()
            .all(|chunk| chunk.as_ref().is_ok_and(|bytes| bytes.len() == 1024 * 1024)),
        "chunks pass through unchanged"
    );
    let captured = recorder.lock().unwrap().len();
    assert!(captured <= cap, "captured {captured} > cap {cap}");
    assert!(
        captured >= cap - 1024 * 1024,
        "capture should reach the cap"
    );
}

#[test]
fn pause_raw_content_appends_without_rewriting_earlier_assistants() {
    let strict = HashMap::new();
    let errors = HashMap::new();
    let raw = vec![vec![
        json!({"type":"thinking","thinking":"t","signature":"s"}),
    ]];

    // Preserve earlier assistant content and append the raw paused response.
    let mut with_assistant = json!({"messages": [
        {"role":"user","content":[{"type":"text","text":"q"}]},
        {"role":"assistant","content":[{"type":"text","text":"partial"}]},
    ]});
    super::ChatFamilyRewrite {
        anthropic_pause_raw_content: Some(&raw),
        protocol: RigProtocol::Anthropic,
        websearch_replay: &[crate::hosted_replay::ReplayGroup {
            index: 1,
            blocks: vec![json!({"type":"server_tool_use","id":"x","name":"web_search","input":{}})],
            cited_text: Vec::new(),
            block_sites: None,
            layouts: Vec::new(),
            responses: Vec::new(),
        }],
        ..rewrite(RigProtocol::Anthropic, &strict, &errors, &[], None)
    }
    .apply(&mut with_assistant);
    assert_eq!(
        with_assistant["messages"],
        json!([
            {"role":"user","content":[{"type":"text","text":"q"}]},
            {"role":"assistant","content":[{"type":"text","text":"partial"}]},
            {"role":"assistant","content":raw[0]},
        ]),
        "paused output appends to existing history"
    );

    // Without any assistant (thinking-only pause), the assistant enters the
    // wire whole at the end.
    let mut without_assistant = json!({"messages": [
        {"role":"user","content":[{"type":"text","text":"q"}]},
    ]});
    super::ChatFamilyRewrite {
        anthropic_pause_raw_content: Some(&raw),
        protocol: RigProtocol::Anthropic,
        websearch_replay: &[],
        ..rewrite(RigProtocol::Anthropic, &strict, &errors, &[], None)
    }
    .apply(&mut without_assistant);
    assert_eq!(
        without_assistant["messages"],
        json!([
            {"role":"user","content":[{"type":"text","text":"q"}]},
            {"role":"assistant","content":raw[0]},
        ])
    );
}
