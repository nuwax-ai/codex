//! Tool declaration and history names must use the same flattening rules.

use std::collections::HashMap;
use std::collections::HashSet;

use codex_api::ResponsesApiRequest;
use codex_protocol::models::ResponseItem;
use codex_tools::ToolName;
use codex_tools::code_mode_name_for_tool_name;
use rig_core::completion::request::ToolDefinition;
use serde_json::Value;
use serde_json::json;

pub(crate) struct RequestTools {
    pub(crate) definitions: Vec<ToolDefinition>,
    pub(crate) meta: ToolMeta,
}

/// Request-scoped tool metadata the stream layer needs after the
/// definitions have been moved into the `CompletionRequest`: names of custom
/// tools (for `CustomToolCall` restoration) and per-tool `strict` flags (for
/// wire injection). Returned alongside the definitions so callers never have
/// to re-parse the tool list.
pub(crate) struct ToolMeta {
    pub(crate) custom_names: HashSet<String>,
    pub(crate) strict: HashMap<String, bool>,
    pub(crate) result_errors: HashMap<String, bool>,
    /// Raw hosted (server-side) tool declarations from the Responses request.
    /// Protocol-specific translation happens in `hosted_tools` (Anthropic
    /// server tools; Chat has no hosted-tool concept and drops them).
    pub(crate) hosted_tools: Vec<Value>,
    /// Persisted web-search wire pairs to replay into the serialized body:
    /// (index of the assistant rig message, raw blocks in order). Populated
    /// by history conversion on the Anthropic wire.
    pub(crate) websearch_replay: Vec<crate::hosted_replay::ReplayGroup>,
}

pub(crate) fn flat_name(name: &str, namespace: Option<&str>) -> String {
    match namespace {
        Some(namespace) => code_mode_name_for_tool_name(&ToolName::namespaced(namespace, name)),
        None => name.to_string(),
    }
}

pub(crate) fn request_tools(
    request: &ResponsesApiRequest,
) -> Result<RequestTools, codex_api::ApiError> {
    let mut tools: Vec<Value> = match request.tools.as_ref() {
        None => Vec::new(),
        Some(tools) => {
            // Core produces RawValue directly from typed schemas. Valid JSON
            // can exceed Value's depth or exact integer range; never replace
            // the entire tool list with empty tools or rounded constraints.
            let raw = serde_json::to_string(tools).map_err(tool_definition_error)?;
            if has_out_of_range_integer(&raw) {
                return Err(codex_api::ApiError::InvalidRequest {
                    message: "Tool definitions contain an integer outside the exact range supported by the Rig bridge".into(),
                });
            }
            serde_json::from_str(&raw).map_err(tool_definition_error)?
        }
    };
    for item in &request.input {
        if let ResponseItem::AdditionalTools { tools: extra, .. } = item {
            tools.extend(extra.iter().cloned());
        }
    }
    let mut selection = parse_tools(&tools)?;
    for item in &request.input {
        let (call_id, output) = match item {
            ResponseItem::FunctionCallOutput {
                call_id: Some(call_id),
                output,
                ..
            }
            | ResponseItem::CustomToolCallOutput {
                call_id, output, ..
            } => (call_id, output),
            _ => continue,
        };
        if let Some(success) = output.success {
            selection
                .meta
                .result_errors
                .insert(call_id.clone(), !success);
        }
    }
    Ok(selection)
}

fn tool_definition_error(error: serde_json::Error) -> codex_api::ApiError {
    // Displaying a serde data error may include a rejected string value.
    // Keep the diagnostic category and position without copying tool content.
    codex_api::ApiError::InvalidRequest {
        message: format!(
            "Cannot decode tool definitions for the Rig bridge ({:?} error at line {} column {})",
            error.classify(),
            error.line(),
            error.column()
        ),
    }
}

/// Inspect valid raw JSON before Value can round an integer into an f64.
/// Decimal/exponent numbers already select floating-point semantics; only
/// integer tokens outside both i64 and u64 need rejection. Quoted strings,
/// including escaped quotes and backslashes, are never interpreted as numbers.
fn has_out_of_range_integer(json: &str) -> bool {
    let bytes = json.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                index += 1;
                while index < bytes.len() {
                    match bytes[index] {
                        b'\\' => index += 2,
                        b'"' => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && matches!(bytes[index], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    index += 1;
                }
                let token = &json[start..index];
                if !token.contains(['.', 'e', 'E'])
                    && token.parse::<i64>().is_err()
                    && token.parse::<u64>().is_err()
                {
                    return true;
                }
            }
            _ => index += 1,
        }
    }
    false
}

pub(crate) fn parse_tools(tools: &[Value]) -> Result<RequestTools, codex_api::ApiError> {
    let mut definitions = Vec::new();
    let mut custom = HashSet::new();
    let mut strict = HashMap::new();
    let mut hosted_tools = Vec::new();
    for tool in tools {
        if tool["type"] == "namespace" {
            let (Some(namespace), Some(children)) = (
                tool["name"].as_str().filter(|name| !name.trim().is_empty()),
                tool["tools"].as_array(),
            ) else {
                return Err(codex_api::ApiError::InvalidRequest {
                    message: "Namespace tool declaration requires a name and a tools array; the name must not be blank"
                        .into(),
                });
            };
            // The namespace description documents the group's shared calling
            // conventions. Flattening discards the grouping, so it rides each
            // child tool's description instead of vanishing with the wrapper.
            let namespace_description = tool["description"]
                .as_str()
                .filter(|description| !description.is_empty());
            for child in children {
                append_tool(
                    child,
                    Some(namespace),
                    namespace_description,
                    &mut definitions,
                    &mut custom,
                    &mut strict,
                    &mut hosted_tools,
                )?;
            }
        } else {
            append_tool(
                tool,
                None,
                None,
                &mut definitions,
                &mut custom,
                &mut strict,
                &mut hosted_tools,
            )?;
        }
    }
    Ok(RequestTools {
        definitions,
        meta: ToolMeta {
            custom_names: custom,
            strict,
            result_errors: HashMap::new(),
            hosted_tools,
            websearch_replay: Vec::new(),
        },
    })
}

fn append_tool(
    tool: &Value,
    namespace: Option<&str>,
    namespace_description: Option<&str>,
    definitions: &mut Vec<ToolDefinition>,
    custom: &mut HashSet<String>,
    strict: &mut HashMap<String, bool>,
    hosted_tools: &mut Vec<Value>,
) -> Result<(), codex_api::ApiError> {
    // `tool_search` 是 hosted tool，但它的 execution 是 "client"：语义上就是
    // 「客户端提供的一个普通工具」。chat 协议没有 hosted 通道，原样发送会被
    // 丢弃，导致开启后延迟工具既不可见也无法发现（工具静默消失）。
    // 这里把它降级成普通 function：模型看到的是标准函数定义，调用后由客户端
    // 的 handler 执行搜索。responses 协议不走本函数，仍按 hosted 原样发送。
    if tool["type"].as_str() == Some("tool_search") {
        let mut normalized = tool.clone();
        if let Some(object) = normalized.as_object_mut() {
            object.insert("type".to_string(), json!("function"));
            object
                .entry("name".to_string())
                .or_insert_with(|| json!("tool_search"));
            // hosted 声明里的 execution 字段不属于 function 定义。
            object.remove("execution");
        }
        return append_tool(
            &normalized,
            namespace,
            namespace_description,
            definitions,
            custom,
            strict,
            hosted_tools,
        );
    }
    // Hosted (server-side) tools carry no function schema and no `name`;
    // they never become function definitions. Keep the raw declaration for
    // per-protocol translation by `hosted_tools`.
    if !matches!(tool["type"].as_str(), Some("function") | Some("custom")) {
        hosted_tools.push(tool.clone());
        return Ok(());
    }
    let Some(name) = tool["name"].as_str().filter(|name| !name.trim().is_empty()) else {
        let kind = tool["type"].as_str().unwrap_or("tool");
        return Err(codex_api::ApiError::InvalidRequest {
            message: format!(
                "Tool declaration of type {kind:?} has no name (or a blank name); the Rig bridge cannot advertise it"
            ),
        });
    };
    let is_custom = tool["type"].as_str() == Some("custom");
    let name = flat_name(name, namespace);
    let parameters = match tool["type"].as_str() {
        Some("custom") => {
            custom.insert(name.clone());
            custom_input_schema()
        }
        Some("function") => tool
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type":"object", "properties":{}})),
        // Unreachable: hosted tool types returned above.
        _ => return Ok(()),
    };
    if let Some(value) = tool["strict"].as_bool() {
        strict.insert(name.clone(), value);
    }
    // Custom tools carry their contract in the wrapper schema; a missing
    // description still needs to tell the model how to use the input field.
    let fallback_description = if is_custom {
        "Custom tool; pass the complete tool input text in the `input` field."
    } else {
        ""
    };
    let mut description = tool["description"]
        .as_str()
        .filter(|description| !description.is_empty())
        .unwrap_or(fallback_description)
        .to_owned();
    if let Some(group) = namespace_description
        && let Some(namespace) = namespace
    {
        if !description.is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(&format!("Part of the `{namespace}` tool group: {group}"));
    }
    if is_custom && let Some(grammar) = custom_grammar_note(tool)? {
        if !description.is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(&grammar);
    }
    let tool_name = rig_core::completion::message::ToolName::new(name.clone()).map_err(|_| {
        codex_api::ApiError::InvalidRequest {
            message: format!("Tool name {name:?} must not be empty"),
        }
    })?;
    definitions.push(ToolDefinition {
        name: tool_name,
        description,
        parameters,
        // Host-policy metadata (never sent to the model). The wire tool JSON
        // carries no annotations today; keep them empty until a source exists.
        annotations: rig_core::completion::ToolAnnotations::default(),
    });
    Ok(())
}

/// The wrapper schema a custom (freeform) tool gets on a wire with no grammar
/// channel: the whole tool input rides a single JSON string field.
pub(crate) fn custom_input_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"input": {"type": "string", "description": "The complete tool input text"}},
        "required": ["input"],
        "additionalProperties": false
    })
}

/// Rewrites one `type: "custom"` declaration into the function wrapper the
/// Chat/Anthropic wires already send — same `input` schema, grammar note
/// appended to the description. `None` means the declaration is not custom and
/// the caller must pass it through untouched.
///
/// Used by the Responses wire when a gateway implements only the function half
/// of the tool model (see `responses::freeform_tools_enabled`).
pub(crate) fn custom_tool_as_function(tool: &Value) -> Result<Option<Value>, codex_api::ApiError> {
    if tool["type"].as_str() != Some("custom") {
        return Ok(None);
    }
    let Some(name) = tool["name"].as_str().filter(|name| !name.trim().is_empty()) else {
        return Err(codex_api::ApiError::InvalidRequest {
            message: "Custom tool declaration has no name (or a blank name); the Responses bridge cannot rewrite it as a function"
                .into(),
        });
    };
    let mut description = tool["description"]
        .as_str()
        .filter(|description| !description.is_empty())
        .unwrap_or("Custom tool; pass the complete tool input text in the `input` field.")
        .to_owned();
    if let Some(note) = custom_grammar_note(tool)? {
        if !description.is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(&note);
    }
    Ok(Some(json!({
        "type": "function",
        "name": name,
        "description": description,
        "parameters": custom_input_schema(),
    })))
}

/// The Chat/Anthropic wires have no channel for a custom tool's grammar: the
/// wrapper schema can only say the input is text, so the format contract
/// would vanish. Ride the declaration's grammar in the description instead.
///
/// Only the documented `grammar` format is injected. A different format type
/// degrades to a warning (forward compatibility), while a `grammar` format
/// missing its syntax or definition strings is malformed and fails fast —
/// the declaration promises a contract the request could no longer honor.
fn custom_grammar_note(tool: &Value) -> Result<Option<String>, codex_api::ApiError> {
    let Some(format) = tool.get("format").filter(|format| !format.is_null()) else {
        return Ok(None);
    };
    if format["type"].as_str() != Some("grammar") {
        tracing::warn!(
            r#type = ?format["type"].as_str(),
            "Custom tool format has no Rig wire equivalent; the description keeps only the text-input contract"
        );
        return Ok(None);
    }
    let (Some(syntax), Some(definition)) =
        (format["syntax"].as_str(), format["definition"].as_str())
    else {
        return Err(codex_api::ApiError::InvalidRequest {
            message: "Custom tool declares a grammar format without syntax or definition strings"
                .into(),
        });
    };
    if syntax.is_empty() || definition.is_empty() {
        return Err(codex_api::ApiError::InvalidRequest {
            message: "Custom tool declares a grammar format with an empty syntax or definition"
                .into(),
        });
    }
    Ok(Some(format!(
        "The outer tool arguments are JSON with a single `input` string. Put the raw tool input text in that string without adding another JSON-encoded wrapper. The raw text must satisfy this {syntax} grammar:\n\n{definition}"
    )))
}

/// A history tool call's flat wire name as a `ToolName`.
pub(crate) fn flat_tool_name(
    name: &str,
    namespace: Option<&str>,
) -> Result<rig_core::completion::message::ToolName, codex_api::ApiError> {
    rig_core::completion::message::ToolName::new(flat_name(name, namespace)).map_err(|_| {
        codex_api::ApiError::InvalidRequest {
            message: format!("Historical tool {name:?} flattened name must not be empty"),
        }
    })
}
