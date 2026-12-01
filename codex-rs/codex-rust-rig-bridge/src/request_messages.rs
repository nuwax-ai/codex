//! History conversion shared by the two Rig wire protocols.
use crate::client::RigProtocol;
use crate::request_content::append_tool_result;
use crate::request_content::convert_assistant_content;
use crate::request_content::convert_user_content;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use rig_core::completion::message::AssistantContent;
use rig_core::completion::message::Message;
use serde_json::Value;

pub(crate) fn convert_response_items(
    items: &[ResponseItem],
    protocol: RigProtocol,
    source: &str,
    websearch_replay: &mut Vec<crate::hosted_replay::ReplayGroup>,
) -> Result<Vec<Message>, codex_api::ApiError> {
    let mut messages: Vec<Message> = Vec::new();
    // Chat 线的 system 正文（见下方 system/developer 分支）先收集，最后收拢成唯一一条领先
    // system 消息再插入；Anthropic 线仍按历史位置逐条发出，由 SDK 提升到顶层 system。
    let mut leading_system: Vec<String> = Vec::new();
    // How many assistant rig messages have been emitted so far; persisted
    // web-search pairs attach to the message their call followed (count-1).
    let mut assistant_messages = 0usize;
    let mut owned_segments =
        std::collections::HashMap::<usize, Vec<crate::hosted_replay::SegmentSite>>::new();

    // rig's ToolResult requires the executed tool's *name*, which codex only
    // carries on the FunctionCall item — index call_id → name up front.
    let mut tool_names: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for item in items {
        if let ResponseItem::FunctionCall {
            name,
            call_id,
            namespace,
            ..
        }
        | ResponseItem::CustomToolCall {
            name,
            call_id,
            namespace,
            ..
        } = item
        {
            tool_names.insert(
                call_id.clone(),
                crate::request_tools::flat_name(name, namespace.as_deref()),
            );
        }
    }

    // R3: a mixed server/client turn closes its pending search with a NEW
    // appended completed item; the earlier in_progress item (and any later
    // duplicate) for the same server call must not replay twice. Select the
    // first valid completed ITEM, not an ID set that also removes the winner.
    let mut replay_envelopes: Vec<_> = items
        .iter()
        .map(|item| match (protocol, item) {
            (
                RigProtocol::Anthropic,
                ResponseItem::WebSearchCall {
                    wire_blocks: Some(payload),
                    ..
                },
            ) => crate::hosted_replay::validated_envelope(payload, source),
            _ => None,
        })
        .collect();
    let mut response_coverage =
        std::collections::HashMap::<String, std::collections::HashMap<u64, Value>>::new();
    let mut corrupt_responses = std::collections::HashSet::new();
    for envelope in replay_envelopes.iter().flatten() {
        if let (Some(response), Some(indices)) = (&envelope.response_id, &envelope.block_indices) {
            let coverage = response_coverage.entry(response.clone()).or_default();
            for (index, block) in indices.iter().zip(&envelope.blocks) {
                if *index != crate::hosted_replay::UNKNOWN_WIRE_INDEX
                    && let Some(previous) = coverage.insert(*index, block.clone())
                    && previous != *block
                {
                    corrupt_responses.insert(response.clone());
                }
            }
        }
    }
    let mut first_completed_search = std::collections::HashMap::<String, usize>::new();
    for (index, envelope) in replay_envelopes.iter().enumerate() {
        let Some(envelope) = envelope else { continue };
        for call in envelope
            .blocks
            .iter()
            .filter(|block| block["type"] == "server_tool_use")
        {
            let Some(id) = call.get("id").and_then(Value::as_str) else {
                continue;
            };
            if envelope
                .blocks
                .iter()
                .any(|block| block.get("tool_use_id").and_then(Value::as_str) == Some(id))
            {
                first_completed_search
                    .entry(id.to_string())
                    .or_insert(index);
            }
        }
    }
    // Calls whose server_tool_use block is already projected at its ORIGINAL
    // history position (a superseded in_progress item): the winning completed
    // item then contributes only its result block at the new response
    // position, so the request prefix never moves a call.
    let mut projected_calls = std::collections::HashSet::<String>::new();

    for (item_index, item) in items.iter().enumerate() {
        let before = match messages.last() {
            Some(Message::Assistant(assistant)) => serialized_assistant_len(&assistant.content),
            _ => 0,
        };
        match item {
            ResponseItem::FunctionCall { call_id, .. }
            | ResponseItem::CustomToolCall { call_id, .. }
            | ResponseItem::FunctionCallOutput {
                call_id: Some(call_id),
                ..
            }
            | ResponseItem::CustomToolCallOutput { call_id, .. }
                if call_id.is_empty() =>
            {
                // Rig mints a fresh ID for each empty string, which would
                // disconnect saved calls from their outputs on every replay.
                return Err(codex_api::ApiError::InvalidRequest {
                    message: "Historical tool call IDs must not be empty".into(),
                });
            }
            ResponseItem::Message { role, content, .. } => {
                let role = role.as_str();
                if role == "assistant" {
                    let mut parts = convert_assistant_content(content, protocol)?;
                    // Match the SDK's blank filtering before numbering turns
                    // and segments, so hosted replay uses the wire's positions.
                    parts.retain(|part| !part.is_blank());
                    if !parts.is_empty() {
                        // Consecutive assistant items belong to the same
                        // model turn (history order: Reasoning → Message →
                        // FunctionCall) and MUST merge into one assistant
                        // message — a reasoning-only message ahead of the
                        // text is dropped by the OpenAI wire, losing the
                        // DeepSeek-required reasoning replay.
                        match messages.last_mut() {
                            Some(Message::Assistant(assistant)) => {
                                assistant.content.extend(parts);
                            }
                            _ => {
                                messages.push(Message::Assistant(
                                    rig_core::completion::message::AssistantMessage::new(parts),
                                ));
                                assistant_messages += 1;
                            }
                        }
                    }
                } else if matches!(role, "system" | "developer") {
                    let mut text = Vec::new();
                    for part in content {
                        match part {
                            ContentItem::InputText { text: part } | ContentItem::OutputText { text: part,
 annotations: None,
 logprobs: None,
} => text.push(part.as_str()),
                            _ => return Err(codex_api::ApiError::InvalidRequest { message: "Non-text system/developer content cannot be sent through the Rig bridge".into() }),
                        }
                    }
                    let joined = text.join("\n");
                    if protocol == RigProtocol::Chat {
                        // Chat 线没有顶层 instructions/system 字段，指令只能占用 messages 里的
                        // system 角色，于是每条 system/developer 历史项都会变成一条 role=system
                        // 消息。codex 的 `[基础指令][会话人设]` 前缀因此是两条，运行期插入的
                        // 通知（如 "Approved command prefix saved"）还会落在对话中间。
                        // 严格模板的模型对此不容忍：Qwen 的 chat_template 只要 system 不在
                        // messages[0] 就 raise "System message must be at the beginning."，
                        // 整轮 400 且一个 token 都不生成。这里收拢成唯一一条领先 system，与
                        // Anthropic 侧 SDK 把中途 system 提升到顶层 system 的行为对齐
                        // （见 my-docs/rig-protocol-audit-2026-09-27.md §3.3）。
                        if !joined.is_empty() {
                            leading_system.push(joined);
                        }
                    } else {
                        messages.push(Message::System { content: joined });
                    }
                } else if role == "user" {
                    let parts = convert_user_content(content, protocol)?;
                    if !parts.is_empty() {
                        messages.push(Message::User { content: parts });
                    }
                } else {
                    return Err(codex_api::ApiError::InvalidRequest {
                        message: format!("Unsupported message role: {role}"),
                    });
                }
            }
            ResponseItem::Reasoning { .. } => {
                for reasoning in crate::reasoning::replay_reasoning(item, source, protocol) {
                    // Projected and legacy Chat reasoning has no native field
                    // name. Preserve it on compatible endpoints whose model
                    // alias is absent from the SDK's reasoning catalog. An
                    // existing native item keeps its original fingerprint, so
                    // editing the canonical block cannot revive a stale item.
                    let part = if protocol == RigProtocol::Chat && reasoning.native.is_none() {
                        let item = serde_json::json!({"reasoning_content":reasoning.text});
                        AssistantContent::Reasoning(reasoning).with_native(item)
                    } else {
                        AssistantContent::Reasoning(reasoning)
                    };
                    if part.is_blank() {
                        continue;
                    }
                    match messages.last_mut() {
                        Some(Message::Assistant(assistant)) => {
                            assistant.content.push(part);
                        }
                        _ => {
                            messages.push(Message::Assistant(
                                rig_core::completion::message::AssistantMessage::new(vec![part]),
                            ));
                            assistant_messages += 1;
                        }
                    }
                }
            }
            ResponseItem::WebSearchCall { .. } => {
                // Fork (nuwax-codex): persisted raw wire pairs replay into
                // the assistant message they followed — Anthropic wire only,
                // and only when the payload was captured by the same source
                // identity sending this request (legacy bare arrays and
                // cross-endpoint ciphertext are conservatively dropped).
                match replay_envelopes[item_index].take() {
                    Some(envelope) => {
                        // Result-only projections still need a block Rig can
                        // serialize. Keep the original validated call for the
                        // SDK anchor; transport removes it before raw replay.
                        let mut kept: Vec<(Value, usize)> = Vec::new();
                        for (position, block) in envelope.blocks.into_iter().enumerate() {
                            let keep = match block["type"].as_str() {
                                Some("server_tool_use") => {
                                    // The use stays at its original position —
                                    // including superseded pending items — so the
                                    // request prefix is stable; a winning item
                                    // contributes its call only when no earlier
                                    // item already projected it.
                                    let keep =
                                        block.get("id").and_then(Value::as_str).is_some_and(|id| {
                                            !projected_calls.contains(id)
                                                && first_completed_search
                                                    .get(id)
                                                    .is_none_or(|winner| *winner >= item_index)
                                        });
                                    if keep
                                        && let Some(id) = block.get("id").and_then(Value::as_str)
                                    {
                                        projected_calls.insert(id.to_string());
                                    }
                                    keep
                                }
                                Some("web_search_tool_result" | "tool_result") => {
                                    // Results replay only from the winning item.
                                    block
                                        .get("tool_use_id")
                                        .and_then(Value::as_str)
                                        .is_some_and(|id| {
                                            first_completed_search
                                                .get(id)
                                                .is_some_and(|winner| *winner == item_index)
                                        })
                                }
                                _ => true,
                            };
                            if keep {
                                kept.push((block, position));
                            }
                        }
                        if kept.is_empty() && envelope.layout.is_none() {
                            continue;
                        }
                        if !matches!(messages.last(), Some(Message::Assistant(_))) {
                            if kept.is_empty() {
                                continue;
                            }
                            // The SDK anchor is a marker text block: rig 0.44's
                            // `adapt` drops a turn whose blocks it cannot
                            // replay (an empty-text anchor vanished there,
                            // merging the surrounding user turns), while a
                            // non-blank text block survives every adapt path.
                            // The transport rewrite strips the marker and
                            // splices the full raw group, so it never reaches
                            // the provider and does not contribute to segment
                            // offsets or response boundaries.
                            messages.push(Message::Assistant(
                                rig_core::completion::message::AssistantMessage::new(vec![
                                    AssistantContent::text(
                                        crate::hosted_replay::SDK_ANCHOR_TEXT.to_owned(),
                                    ),
                                ]),
                            ));
                            assistant_messages += 1;
                        }
                        let target = assistant_messages - 1;
                        if websearch_replay
                            .last()
                            .is_none_or(|group| group.index != target)
                        {
                            websearch_replay.push(crate::hosted_replay::ReplayGroup {
                                index: target,
                                blocks: Vec::new(),
                                block_sites: None,
                                layouts: Vec::new(),
                                responses: Vec::new(),
                                cited_text: Vec::new(),
                            });
                        }
                        let Some(group) = websearch_replay.last_mut() else {
                            continue;
                        };
                        let ordinal = match envelope.response_id {
                            Some(response) => {
                                if group.block_sites.is_none() {
                                    group.block_sites = Some(vec![
                                        crate::hosted_replay::BlockSite {
                                            layout: u32::MAX,
                                            wire: crate::hosted_replay::UNKNOWN_WIRE_INDEX,
                                        };
                                        group.blocks.len()
                                    ]);
                                }
                                let ordinal = match group
                                    .responses
                                    .iter()
                                    .position(|site| site.id == response)
                                {
                                    Some(ordinal) => ordinal,
                                    None => {
                                        let ordinal = group.responses.len();
                                        group.responses.push(crate::hosted_replay::ResponseSite {
                                            id: response,
                                            anchor: before,
                                            segments: Vec::new(),
                                        });
                                        group.layouts.push(Vec::new());
                                        ordinal
                                    }
                                };
                                if let Some(layout) = envelope.layout {
                                    if group.layouts[ordinal].is_empty() {
                                        group.layouts[ordinal] = layout;
                                    } else if group.layouts[ordinal] != layout {
                                        // Conflicting full carriers for one response cannot
                                        // establish ownership. Pairs remain response-scoped.
                                        corrupt_responses
                                            .insert(group.responses[ordinal].id.clone());
                                        group.layouts[ordinal].clear();
                                    }
                                }
                                u32::try_from(ordinal).unwrap_or(u32::MAX)
                            }
                            None => {
                                // Old envelopes have only their explicit history
                                // boundary; it cannot own any text or citations.
                                if group.block_sites.is_none() {
                                    group.block_sites = Some(Vec::new());
                                }
                                let ordinal = group.responses.len();
                                group.responses.push(crate::hosted_replay::ResponseSite {
                                    id: format!("legacyhistory{item_index}"),
                                    anchor: before,
                                    segments: Vec::new(),
                                });
                                group.layouts.push(Vec::new());
                                u32::try_from(ordinal).unwrap_or(u32::MAX)
                            }
                        };
                        for (block, position) in kept {
                            if let Some(sites) = &mut group.block_sites {
                                sites.push(crate::hosted_replay::BlockSite {
                                    layout: ordinal,
                                    wire: envelope
                                        .block_indices
                                        .as_ref()
                                        .and_then(|indices| indices.get(position))
                                        .copied()
                                        .unwrap_or(crate::hosted_replay::UNKNOWN_WIRE_INDEX),
                                });
                            }
                            group.blocks.push(block);
                        }
                        group.cited_text.extend(envelope.cited_text);
                    }
                    None => {
                        tracing::debug!(
                            "web-search history lacks a valid same-source replay payload; dropping"
                        );
                    }
                }
            }
            ResponseItem::FunctionCall {
                name,
                arguments,
                call_id,
                namespace,
                ..
            } => {
                // Preserve history: invalid calls must be diagnosed rather than
                // silently removed together with their results or coerced by Rig.
                let args = if arguments.trim().is_empty() {
                    Value::Object(Default::default())
                } else {
                    match serde_json::from_str::<Value>(arguments) {
                        Ok(args @ Value::Object(_)) => args,
                        Ok(_) => {
                            return Err(codex_api::ApiError::InvalidRequest {
                                message: format!(
                                    "Historical tool {name} ({call_id}) arguments must be a JSON object"
                                ),
                            });
                        }
                        Err(error) => {
                            return Err(codex_api::ApiError::InvalidRequest {
                                message: format!(
                                    "Invalid historical arguments for tool {name} ({call_id}): {error}"
                                ),
                            });
                        }
                    }
                };
                let part = AssistantContent::tool_call(
                    call_id.clone(),
                    crate::request_tools::flat_tool_name(name, namespace.as_deref())?,
                    args,
                );
                match messages.last_mut() {
                    Some(Message::Assistant(assistant)) => assistant.content.push(part),
                    _ => {
                        messages.push(Message::Assistant(
                            rig_core::completion::message::AssistantMessage::new(vec![part]),
                        ));
                        assistant_messages += 1;
                    }
                }
            }
            ResponseItem::FunctionCallOutput {
                call_id,
                output,
                name,
                namespace,
                ..
            } => {
                let Some(call_id) = call_id else {
                    crate::request_content::append_external_output(
                        &mut messages,
                        name.as_deref(),
                        namespace.as_deref(),
                        output,
                    )?;
                    continue;
                };
                append_tool_result(&mut messages, call_id, output, &tool_names, protocol)?;
            }
            ResponseItem::CustomToolCall {
                name,
                input,
                call_id,
                namespace,
                ..
            } => {
                // Custom tools are declared with an {"input": string}
                // wrapper schema, so history replays use the same shape the
                // model was told to produce.
                let args = serde_json::json!({ "input": input });
                let part = AssistantContent::tool_call(
                    call_id.clone(),
                    crate::request_tools::flat_tool_name(name, namespace.as_deref())?,
                    args,
                );
                match messages.last_mut() {
                    Some(Message::Assistant(assistant)) => assistant.content.push(part),
                    _ => {
                        messages.push(Message::Assistant(
                            rig_core::completion::message::AssistantMessage::new(vec![part]),
                        ));
                        assistant_messages += 1;
                    }
                }
            }
            ResponseItem::CustomToolCallOutput {
                call_id, output, ..
            } => {
                append_tool_result(&mut messages, call_id, output, &tool_names, protocol)?;
            }
            // Internal/local events — not sent to the model.
            ResponseItem::AdditionalTools { .. }
            | ResponseItem::LocalShellCall { .. }
            | ResponseItem::ToolSearchCall { .. }
            | ResponseItem::ToolSearchOutput { .. }
            | ResponseItem::ImageGenerationCall { .. }
            | ResponseItem::Compaction { .. }
            | ResponseItem::ContextCompaction { .. }
            | ResponseItem::CompactionTrigger { .. }
            | ResponseItem::ConfigurationUpdate { .. } => {
                // Skip — these items are internal to Codex.
            }
            ResponseItem::AgentMessage { content, .. } => {
                // Multi-agent task/results traffic (NEW_TASK, MESSAGE,
                // FINAL_ANSWER) is model-visible history: forward the
                // plaintext parts as assistant text (merging with a
                // preceding assistant turn), skip provider-encrypted parts.
                let mut text = String::new();
                for part in content {
                    match part {
                        codex_protocol::models::AgentMessageInputContent::InputText { text: t } => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                        codex_protocol::models::AgentMessageInputContent::EncryptedContent {
                            ..
                        } => {
                            tracing::debug!(
                                "Skipping encrypted agent-message part (not replayable cross-provider)"
                            );
                        }
                    }
                }
                if !text.is_empty() {
                    match messages.last_mut() {
                        Some(Message::Assistant(assistant)) => {
                            assistant.content.push(AssistantContent::text(text));
                        }
                        _ => {
                            messages.push(Message::Assistant(
                                rig_core::completion::message::AssistantMessage::new(vec![
                                    AssistantContent::text(text),
                                ]),
                            ));
                            assistant_messages += 1;
                        }
                    }
                }
            }
            ResponseItem::Other => {
                tracing::warn!("Skipping unknown ResponseItem::Other in request conversion");
            }
        }
        let id = match item {
            ResponseItem::Message { id, role, .. } if role == "assistant" => id.as_ref(),
            ResponseItem::Reasoning { id, .. }
            | ResponseItem::FunctionCall { id, .. }
            | ResponseItem::CustomToolCall { id, .. } => id.as_ref(),
            _ => None,
        };
        if let Some(id) =
            id.filter(|id| crate::hosted_replay::segment_response(id.as_str()).is_some())
            && let Some(Message::Assistant(assistant)) = messages.last()
        {
            let after = serialized_assistant_len(&assistant.content);
            if after > before {
                owned_segments
                    .entry(assistant_messages - 1)
                    .or_default()
                    .push(crate::hosted_replay::SegmentSite {
                        id: id.to_string(),
                        start: before,
                        len: after - before,
                    });
            }
        }
    }
    // Chat 线：把收集到的 system 正文合并成唯一一条领先 system。顺序按历史出现次序，
    // 保证同一段历史每次转换得到相同前缀（重复请求、重试、恢复都稳定）。
    // 代价：中途插入的 system 会被提到前缀，既改变其生效位置，也会让该轮的缓存前缀失效；
    // 严格模板下原样发出必然整轮 400，所以这里取可用性。
    if !leading_system.is_empty() {
        messages.insert(
            0,
            Message::System {
                content: leading_system.join("\n\n"),
            },
        );
    }
    for group in websearch_replay {
        for (ordinal, response) in group.responses.iter_mut().enumerate() {
            let coverage: std::collections::HashSet<_> = response_coverage
                .get(&response.id)
                .into_iter()
                .flat_map(std::collections::HashMap::keys)
                .copied()
                .collect();
            let referenced: std::collections::HashSet<_> = group.layouts[ordinal]
                .iter()
                .filter(|entry| entry["kind"] == "pair")
                .filter_map(|entry| entry.get("index").and_then(Value::as_u64))
                .collect();
            if corrupt_responses.contains(&response.id)
                || (!group.layouts[ordinal].is_empty() && referenced != coverage)
            {
                group.layouts[ordinal].clear();
            }
            response.segments = owned_segments
                .get(&group.index)
                .into_iter()
                .flatten()
                .filter(|site| {
                    crate::hosted_replay::segment_response(&site.id) == Some(response.id.as_str())
                })
                .cloned()
                .collect();
            if let Some(first) = response.segments.first() {
                response.anchor = first.start;
            }
        }
    }
    Ok(messages)
}

/// Block cardinality of the serialized assistant content. Raw server-tool
/// anchors are stripped by transport before these offsets are used.
fn serialized_assistant_len(content: &[AssistantContent]) -> usize {
    content
        .iter()
        .filter(|part| !part.is_blank())
        .map(|part| match part {
            // The SDK anchor marker is stripped before the wire, so it holds
            // no block position. A reasoning block is one wire block whatever
            // its text length: the count indexes the content array, which the
            // identity splice slices directly.
            AssistantContent::Text(text) => {
                usize::from(text.text != crate::hosted_replay::SDK_ANCHOR_TEXT)
            }
            AssistantContent::Reasoning(_) => 1,
            AssistantContent::ToolCall(_) => 1,
            // `AssistantContent` is non-exhaustive upstream; unmodeled
            // blocks contribute no Anthropic wire block.
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
#[path = "request_messages_tests.rs"]
mod tests;
