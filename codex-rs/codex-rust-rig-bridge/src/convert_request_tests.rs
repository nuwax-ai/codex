use super::*;
use rig_core::completion::message::Message;
#[cfg(test)]
mod mapping {
    use super::*;

    use crate::request_tools::parse_tools;
    use codex_protocol::models::ContentItem;
    use codex_protocol::models::FunctionCallOutputBody;
    use codex_protocol::models::ResponseItem;
    use codex_protocol::openai_models::ReasoningEffort;
    use pretty_assertions::assert_eq;
    use rig_core::completion::message::AssistantContent;
    use rig_core::completion::message::ToolResultContent;
    use rig_core::completion::message::UserContent;
    fn responses_request_to_completion_request(
        request: &ResponsesApiRequest,
    ) -> Option<(CompletionRequest, std::collections::HashSet<String>)> {
        super::responses_request_to_completion_request(request, RigProtocol::Chat, "test")
            .ok()
            .map(|(request, meta)| (request, meta.custom_names))
    }

    fn base_instructions_item() -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "developer".into(),
            content: vec![ContentItem::InputText {
                text: "be helpful".into(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn base_request(input: Vec<ResponseItem>) -> ResponsesApiRequest {
        ResponsesApiRequest {
            model: "test-model".into(),
            input: std::iter::once(base_instructions_item())
                .chain(input)
                .collect(),
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: true,
            max_output_tokens: None,
            reasoning: None,
            store: false,
            stream: true,
            stream_options: None,
            include: vec![],
            service_tier: None,
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        }
    }

    fn user_text(text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![ContentItem::InputText {
                text: text.to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn assistant_text(text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "assistant".into(),
            content: vec![ContentItem::OutputText {
                text: text.to_string(),
                annotations: None,
                logprobs: None,
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn reasoning_item(content: &str) -> ResponseItem {
        ResponseItem::Reasoning {
            id: None,
            summary: vec![],
            content: Some(vec![
                codex_protocol::models::ReasoningItemContent::ReasoningText {
                    text: content.to_string(),
                },
            ]),
            encrypted_content: Some(content.to_string()),
            internal_chat_message_metadata_passthrough: None,
        }
    }

    fn function_call(call_id: &str, name: &str, arguments: &str) -> ResponseItem {
        ResponseItem::FunctionCall {
            id: None,
            name: name.into(),
            namespace: None,
            arguments: arguments.into(),
            encrypted_function_args: None,
            call_id: call_id.into(),
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn tool_output(call_id: &str, output: &str) -> ResponseItem {
        ResponseItem::FunctionCallOutput {
            id: None,
            call_id: Some(call_id.into()),
            name: None,
            namespace: None,
            output: codex_protocol::models::FunctionCallOutputPayload {
                body: FunctionCallOutputBody::Text(output.into()),
                success: Some(true),
            },
            internal_chat_message_metadata_passthrough: None,
        }
    }

    #[test]
    fn empty_input_yields_none() {
        let mut request = base_request(vec![]);
        request.input.clear();
        assert!(responses_request_to_completion_request(&request).is_none());
    }

    #[test]
    fn raw_tool_schema_conversion_failure_returns_error_without_dropping_tools() {
        let mut schema = serde_json::json!({"type": "string"});
        for _ in 0..130 {
            schema = serde_json::json!({"type": "array", "items": schema});
        }
        let tools = serde_json::json!([{
            "type": "function", "name": "private_schema_canary", "parameters": schema
        }]);
        // Core serializes typed schemas directly into RawValue, which accepts
        // this valid JSON; converting it back into Value has a depth limit.
        let raw = serde_json::value::to_raw_value(&tools).expect("valid raw schema");
        let mut request = base_request(vec![user_text("hi")]);
        request.tools = Some(std::sync::Arc::<serde_json::value::RawValue>::from(raw).into());
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            let result = super::responses_request_to_completion_request(&request, protocol, "test");
            let Err(ApiError::InvalidRequest { message }) = result else {
                panic!("unrepresentable tools must fail the entire request");
            };
            assert!(message.contains("tool definitions"));
            assert!(!message.contains("private_schema_canary"));
        }
    }

    #[test]
    fn raw_tool_shape_failure_does_not_expose_the_raw_value() {
        let raw = serde_json::value::to_raw_value("private_schema_canary")
            .expect("valid JSON, invalid tool list");
        let mut request = base_request(vec![user_text("hi")]);
        request.tools = Some(std::sync::Arc::<serde_json::value::RawValue>::from(raw).into());
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            let result = super::responses_request_to_completion_request(&request, protocol, "test");
            let Err(ApiError::InvalidRequest { message }) = result else {
                panic!("invalid tool list must fail the entire request");
            };
            assert!(message.contains("tool definitions"));
            assert!(!message.contains("private_schema_canary"));
        }
    }

    #[test]
    fn raw_tool_schema_keeps_normal_names_and_parameters() {
        let tools = serde_json::json!([{
            "type": "function", "name": "lookup", "description": "Read a record",
            "strict": true, "parameters": {
                "type": "object", "properties": {"key": {"type": "string"}},
                "required": ["key"], "additionalProperties": false
            }
        }]);
        let raw = serde_json::value::to_raw_value(&tools).expect("valid tools");
        let mut request = base_request(vec![user_text("hi")]);
        request.tools = Some(std::sync::Arc::<serde_json::value::RawValue>::from(raw).into());
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            let (converted, meta) =
                super::responses_request_to_completion_request(&request, protocol, "test")
                    .expect("convertible tools");
            assert_eq!(converted.tools.len(), 1);
            assert_eq!(converted.tools[0].name.as_str(), "lookup");
            assert_eq!(converted.tools[0].description, "Read a record");
            assert_eq!(converted.tools[0].parameters, tools[0]["parameters"]);
            assert_eq!(meta.strict.get("lookup"), Some(&true));
        }
    }

    #[test]
    fn raw_tool_integer_outside_exact_range_is_rejected_without_disclosing_it() {
        for integer in ["18446744073709551617", "-9223372036854775809"] {
            let raw = serde_json::value::RawValue::from_string(format!(
                r#"[{{"type":"function","name":"lookup","parameters":{{"enum":[{integer}]}}}}]"#
            ))
            .expect("valid raw JSON");
            let mut request = base_request(vec![user_text("hi")]);
            request.tools = Some(std::sync::Arc::<serde_json::value::RawValue>::from(raw).into());
            for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
                let result =
                    super::responses_request_to_completion_request(&request, protocol, "test");
                let Err(ApiError::InvalidRequest { message }) = result else {
                    panic!("schema integer must not be rounded to a different value");
                };
                assert!(message.contains("integer"));
                assert!(!message.contains(integer));
            }
        }
    }

    #[test]
    fn raw_tool_integer_boundaries_and_numbers_in_strings_stay_exact() {
        let expected = serde_json::json!({"enum": [
            i64::MIN, u64::MAX, "18446744073709551617", "-9223372036854775809",
            "quote\" then 18446744073709551617 and slash\\"
        ]});
        let raw = serde_json::value::to_raw_value(&serde_json::json!([{
            "type":"function", "name":"lookup", "parameters":expected
        }]))
        .expect("valid tools");
        let mut request = base_request(vec![user_text("hi")]);
        request.tools = Some(std::sync::Arc::<serde_json::value::RawValue>::from(raw).into());
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            let (converted, _) =
                super::responses_request_to_completion_request(&request, protocol, "test")
                    .expect("exactly representable tools");
            assert_eq!(converted.tools[0].parameters, expected);
        }
    }

    #[test]
    fn structured_mcp_image_survives_both_rig_conversion_paths() {
        let structured = serde_json::json!({"width":640,"height":480});
        let structured_json = structured.to_string();
        let output = codex_protocol::mcp::CallToolResult {
            content: vec![
                serde_json::json!({"type":"text", "text":"fallback must not duplicate JSON"}),
                serde_json::json!({"type":"image", "data":"aGVsbG8=", "mimeType":"image/png"}),
            ],
            structured_content: Some(structured),
            is_error: Some(false),
            meta: None,
        }
        .as_function_call_output_payload();
        let request = base_request(vec![
            function_call("screenshot-call", "screenshot", "{}"),
            ResponseItem::FunctionCallOutput {
                id: None,
                call_id: Some("screenshot-call".into()),
                name: None,
                namespace: None,
                output,
                internal_chat_message_metadata_passthrough: None,
            },
        ]);
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            let (converted, _) =
                super::responses_request_to_completion_request(&request, protocol, "test")
                    .expect("structured screenshot is convertible");
            let mut text_count = 0;
            let mut image_count = 0;
            for message in &converted.chat_history {
                let Message::User { content } = message.as_ref() else {
                    continue;
                };
                for part in content {
                    match part {
                        UserContent::ToolResult(result) => {
                            assert!(!result.is_error);
                            for part in &result.content {
                                match part {
                                    ToolResultContent::Text(text) => {
                                        if text.text == structured_json {
                                            text_count += 1;
                                        }
                                        assert!(!text.text.contains("fallback must not duplicate"));
                                    }
                                    ToolResultContent::Image(image) => {
                                        assert_eq!(
                                            image.data,
                                            rig_core::completion::message::DocumentSourceKind::Base64(
                                                "aGVsbG8=".into()
                                            )
                                        );
                                        image_count += 1;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        UserContent::Image(image) => {
                            assert_eq!(
                                image.data,
                                rig_core::completion::message::DocumentSourceKind::Base64(
                                    "aGVsbG8=".into()
                                )
                            );
                            image_count += 1;
                        }
                        _ => {}
                    }
                }
            }
            assert_eq!((text_count, image_count), (1, 1), "{protocol:?}");
        }
    }

    #[test]
    fn system_prompt_becomes_leading_system_message() {
        let (req, _) =
            responses_request_to_completion_request(&base_request(vec![user_text("hi")]))
                .expect("convertible");
        assert_eq!(req.chat_history.len(), 2);
        assert!(matches!(
            req.chat_history.first(),
            Some(msg) if matches!(msg.as_ref(), Message::System { content } if content == "be helpful")
        ));
    }

    #[test]
    fn reasoning_echoes_into_previous_assistant_message() {
        let (req, _) = responses_request_to_completion_request(&base_request(vec![
            assistant_text("answer"),
            reasoning_item("thinking..."),
        ]))
        .expect("convertible");
        // system + one assistant message carrying text AND reasoning
        assert_eq!(req.chat_history.len(), 2);
        let Message::Assistant(assistant) = req.chat_history.last().expect("assistant").as_ref()
        else {
            panic!("expected assistant message");
        };
        let content = &assistant.content;
        assert_eq!(content.len(), 2);
        assert!(matches!(content[0], AssistantContent::Text(_)));
        assert!(matches!(content[1], AssistantContent::Reasoning(_)));
    }

    #[test]
    fn function_call_merges_into_last_assistant_message() {
        let (req, _) = responses_request_to_completion_request(&base_request(vec![
            user_text("weather?"),
            assistant_text("let me check"),
            function_call("call_1", "get_weather", r#"{"city":"北京"}"#),
        ]))
        .expect("convertible");
        let Message::Assistant(assistant) = req.chat_history.last().expect("assistant").as_ref()
        else {
            panic!("expected assistant message");
        };
        let content = &assistant.content;
        // text + tool call in one assistant message (Chat Completions shape)
        assert_eq!(content.len(), 2);
        assert!(matches!(content[1], AssistantContent::ToolCall(_)));
    }

    #[test]
    fn tool_result_resolves_name_from_call_id_and_lands_in_user_message() {
        let (req, _) = responses_request_to_completion_request(&base_request(vec![
            function_call("call_1", "get_weather", r#"{"city":"北京"}"#),
            tool_output("call_1", "sunny"),
        ]))
        .expect("convertible");
        let Message::User { content } = req.chat_history.last().expect("user").as_ref() else {
            panic!("expected user message");
        };
        let UserContent::ToolResult(result) = content.last().expect("tool result") else {
            panic!("expected tool result");
        };
        assert_eq!(result.name, "get_weather");
        assert!(matches!(
            result.content.first(),
            Some(ToolResultContent::Text(_))
        ));
    }

    #[test]
    fn namespace_tools_flatten_to_mcp_names() {
        let tools_json = r#"[{
            "type": "namespace",
            "name": "mcp__memory",
            "tools": [
                {"type": "function", "name": "create_entities", "description": "d",
                 "parameters": {"type": "object"}}
            ]
        }]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let selection = parse_tools(&tools).unwrap();
        let (parsed, custom) = (selection.definitions, selection.meta.custom_names);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "mcp__memory__create_entities");
        assert!(custom.is_empty());
    }

    #[test]
    fn hosted_tools_are_dropped() {
        let tools_json = r#"[
            {"type": "web_search"},
            {"type": "function", "name": "f", "description": "", "parameters": {}}
        ]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let selection = parse_tools(&tools).unwrap();
        assert_eq!(selection.definitions.len(), 1);
        assert_eq!(selection.definitions[0].name, "f");
        // Hosted declarations stay available for per-protocol translation
        // (Anthropic server tools) instead of vanishing entirely.
        assert_eq!(
            selection.meta.hosted_tools,
            vec![json!({"type": "web_search"})]
        );
    }

    #[test]
    fn custom_tool_without_description_gets_fallback() {
        let tools_json = r#"[{"type": "custom", "name": "apply_patch"}, {"type": "custom", "name": "rich", "description": "Real description"}]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let parsed = parse_tools(&tools).unwrap().definitions;
        assert_eq!(parsed.len(), 2);
        assert!(
            parsed[0].description.contains("`input` field"),
            "missing custom description should fall back to input guidance, got {:?}",
            parsed[0].description
        );
        assert_eq!(parsed[1].description, "Real description");
    }

    #[test]
    fn blank_namespace_declarations_fail_before_flattening() {
        for name in ["", " \t"] {
            let tool = json!({"type":"namespace", "name":name, "tools":[]});
            assert!(
                matches!(
                    parse_tools(&[tool]),
                    Err(codex_api::ApiError::InvalidRequest { .. })
                ),
                "blank namespace must not be accepted"
            );
        }
    }

    #[test]
    fn blank_tool_names_cannot_be_hidden_by_namespace_flattening() {
        for kind in ["function", "custom"] {
            for name in ["", " \t"] {
                let child = json!({"type":kind, "name":name});
                for tool in [
                    child.clone(),
                    json!({"type":"namespace", "name":"group", "tools":[child]}),
                ] {
                    assert!(
                        matches!(
                            parse_tools(std::slice::from_ref(&tool)),
                            Err(codex_api::ApiError::InvalidRequest { .. })
                        ),
                        "blank local tool name must be rejected: {tool}"
                    );
                }
            }
        }
    }

    #[test]
    fn typed_custom_json_grammar_keeps_the_outer_wrapper_distinct() {
        let definition = r#"\{"ok":true\}"#;
        let spec = codex_tools::ToolSpec::Namespace(codex_tools::ResponsesApiNamespace {
            name: "documents".into(),
            description: "Emit JSON documents.".into(),
            tools: vec![codex_tools::ResponsesApiNamespaceTool::Custom(
                codex_tools::FreeformTool {
                    name: "emit".into(),
                    description: "Generate JSON text.".into(),
                    defer_loading: None,
                    format: codex_tools::FreeformToolFormat {
                        r#type: "grammar".into(),
                        syntax: "regex".into(),
                        definition: definition.into(),
                    },
                },
            )],
        });
        let tool = serde_json::to_value(spec).expect("serialize real ToolSpec");
        assert_eq!(tool["tools"][0]["type"], "custom");
        assert_eq!(tool["tools"][0]["format"]["definition"], definition);
        let parsed = parse_tools(&[tool]).expect("valid typed custom tool");
        assert!(parsed.meta.custom_names.contains("documents__emit"));
        let tool = &parsed.definitions[0];
        assert_eq!(tool.parameters["properties"]["input"]["type"], "string");
        assert!(tool.description.contains("Emit JSON documents."));
        assert!(tool.description.contains(definition));
        assert!(
            !tool.description.contains("NOT JSON"),
            "a JSON-text grammar must not receive a contradictory ban: {}",
            tool.description
        );
        assert!(tool.description.contains("outer tool arguments are JSON"));
    }

    #[test]
    fn custom_tool_grammar_rides_the_description() {
        let tools_json = r#"[{"type": "custom", "name": "apply_patch", "description": "Edit files.",
            "format": {"type": "grammar", "syntax": "lark", "definition": "start: WORD"}}]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let parsed = parse_tools(&tools).unwrap().definitions;
        assert_eq!(parsed.len(), 1);
        let description = &parsed[0].description;
        assert!(description.starts_with("Edit files."), "{description}");
        assert!(
            description.contains("outer tool arguments are JSON"),
            "{description}"
        );
        assert!(description.contains("this lark grammar"), "{description}");
        assert!(description.contains("start: WORD"), "{description}");
        // The wrapper schema still declares the single text input.
        assert_eq!(
            parsed[0].parameters["properties"]["input"]["type"],
            "string"
        );
    }

    #[test]
    fn custom_tool_grammar_without_description_combines_fallback() {
        let tools_json = r#"[{"type": "custom", "name": "apply_patch",
            "format": {"type": "grammar", "syntax": "lark", "definition": "start: WORD"}}]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let parsed = parse_tools(&tools).unwrap().definitions;
        let description = &parsed[0].description;
        assert!(
            description.starts_with("Custom tool; pass the complete tool input text"),
            "{description}"
        );
        assert!(description.contains("start: WORD"), "{description}");
    }

    #[test]
    fn custom_tool_with_malformed_grammar_fails_fast() {
        let tools_json =
            r#"[{"type": "custom", "name": "t", "format": {"type": "grammar", "syntax": "lark"}}]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let error = match parse_tools(&tools) {
            Err(error) => error,
            Ok(selection) => panic!("expected an error, got tools: {:?}", selection.definitions),
        };
        assert!(
            format!("{error}").contains("grammar format without syntax or definition"),
            "{error}"
        );
    }

    #[test]
    fn nameless_tool_declaration_fails_fast() {
        let tools_json = r#"[{"type": "function", "description": "d", "parameters": {}}]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let error = match parse_tools(&tools) {
            Err(error) => error,
            Ok(selection) => panic!("expected an error, got tools: {:?}", selection.definitions),
        };
        assert!(format!("{error}").contains("has no name"), "{error}");
    }

    #[test]
    fn malformed_namespace_declaration_fails_fast() {
        let tools_json = r#"[{"type": "namespace", "tools": []}]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let error = match parse_tools(&tools) {
            Err(error) => error,
            Ok(selection) => panic!("expected an error, got tools: {:?}", selection.definitions),
        };
        assert!(
            format!("{error}").contains("requires a name and a tools array"),
            "{error}"
        );
    }

    #[test]
    fn namespace_description_rides_child_tools() {
        let tools_json = r#"[{
            "type": "namespace",
            "name": "mcp__memory",
            "description": "Shared conventions for memory tools.",
            "tools": [
                {"type": "function", "name": "create_entities", "description": "d",
                 "parameters": {"type": "object"}},
                {"type": "function", "name": "delete_all", "description": "",
                 "parameters": {"type": "object"}}
            ]
        }]"#;
        let tools: Vec<Value> = serde_json::from_str(tools_json).expect("json");
        let parsed = parse_tools(&tools).unwrap().definitions;
        assert_eq!(parsed.len(), 2);
        let note = "Part of the `mcp__memory` tool group: Shared conventions for memory tools.";
        assert_eq!(parsed[0].description, format!("d\n\n{note}"));
        // A child without its own description gets only the group note.
        assert_eq!(parsed[1].description, note);
    }

    #[test]
    fn tool_choice_maps_known_values() {
        use rig_core::completion::message::ToolChoice;
        assert!(matches!(
            map_tool_choice("auto").unwrap(),
            Some(ToolChoice::Auto)
        ));
        assert!(matches!(
            map_tool_choice("none").unwrap(),
            Some(ToolChoice::None)
        ));
        assert!(matches!(
            map_tool_choice("required").unwrap(),
            Some(ToolChoice::Required)
        ));
        assert!(matches!(
            map_tool_choice("get_weather").unwrap(),
            Some(ToolChoice::Specific { .. })
        ));
    }

    #[test]
    fn anthropic_tool_choice_maps_the_wire_shapes() {
        assert_eq!(
            anthropic_tool_choice("auto", &[]).expect("auto maps"),
            serde_json::json!({"type": "auto"})
        );
        assert_eq!(
            anthropic_tool_choice("none", &[]).expect("none maps"),
            serde_json::json!({"type": "none"})
        );
        assert_eq!(
            anthropic_tool_choice("required", &["shell"]).expect("required maps"),
            serde_json::json!({"type": "any"})
        );
        assert_eq!(
            anthropic_tool_choice("shell", &["shell", "apply_patch"]).expect("specific maps"),
            serde_json::json!({"type": "tool", "name": "shell"})
        );
    }

    #[test]
    fn required_or_specific_choice_without_function_tools_is_rejected() {
        for choice in ["required", "shell", "web_search"] {
            let error = validate_tool_choice(choice, &[])
                .expect_err("a choice with no advertised function tool must fail");
            assert!(
                matches!(error, codex_api::ApiError::InvalidRequest { .. }),
                "expected InvalidRequest for {choice:?}"
            );
        }
        assert!(validate_tool_choice("auto", &[]).is_ok());
        assert!(validate_tool_choice("none", &[]).is_ok());
        assert!(validate_tool_choice("shell", &["shell"]).is_ok());
    }

    #[test]
    fn hosted_only_anthropic_request_translates_and_restores_choice() {
        // The public bridge entry contract for F06: a hosted-only request
        // carries no function tools, so the restored choice must still be
        // expressible, and the hosted tool must keep its constraints.
        let mut request = base_request(vec![user_text("search the web")]);
        let tools_json = r#"[{"type":"web_search","external_web_access":true,"filters":{"allowed_domains":["docs.rs"]}}]"#;
        let raw = serde_json::value::RawValue::from_string(tools_json.to_string()).expect("json");
        request.tools = Some(codex_api::ResponsesApiTools::from(std::sync::Arc::from(
            raw,
        )));
        let (completion, meta) = super::responses_request_to_completion_request(
            &request,
            RigProtocol::Anthropic,
            "test",
        )
        .expect("hosted-only anthropic request converts");
        assert!(
            completion.tools.is_empty(),
            "hosted tools never become function definitions"
        );
        assert_eq!(meta.hosted_tools.len(), 1);
        assert_eq!(
            crate::hosted_tools::anthropic_server_tool(&meta.hosted_tools[0]),
            Ok(Some(serde_json::json!({
                "type": "web_search_20250305",
                "name": "web_search",
                "allowed_domains": ["docs.rs"],
            })))
        );
        let advertised: Vec<&str> = completion
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(
            anthropic_tool_choice(&request.tool_choice, &advertised).expect("auto maps"),
            serde_json::json!({"type": "auto"})
        );
    }

    #[test]
    fn high_reasoning_efforts_pass_through_unclamped() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(ReasoningEffort::XHigh),
            summary: None,
            context: None,
        });
        // The Anthropic wire carries it on rig's typed channel, so a tier the
        // model does not take is refused before anything is sent.
        let (req, _) = super::responses_request_to_completion_request(
            &request,
            RigProtocol::Anthropic,
            "test",
        )
        .expect("convertible");
        assert_eq!(
            req.options.reasoning,
            Some(rig_core::completion::Reasoning::Effort(
                rig_core::completion::Effort::XHigh
            )),
            "the level must cross unclamped"
        );
        if let Some(params) = &req.additional_params {
            assert!(
                params.get("reasoning_effort").is_none(),
                "the Anthropic wire must not inject reasoning_effort: {params}"
            );
        }
        // Chat keeps its own raw spelling; the typed channel is not a drop-in
        // there (see the note in `convert_request.rs`).
        let (req, _) = responses_request_to_completion_request(&request).expect("convertible");
        let params = req.additional_params.expect("params present");
        assert_eq!(params["reasoning_effort"], "xhigh");
        assert!(req.options.reasoning.is_none());
    }

    /// Fork (2026-12-04): a route that declares
    /// `thinking_off = { "<model>" = "chat_template_kwargs" }` gets the
    /// template switch for an explicit off request, and no `reasoning_effort`.
    /// The motivating deployment validates that field twice — the request
    /// schema accepts `none` and rejects `off`, the model template the reverse
    /// — so no effort word expresses "off" there.
    #[test]
    fn a_declared_template_switch_replaces_the_effort_on_an_off_request() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(ReasoningEffort::None),
            summary: None,
            context: None,
        });
        let (req, _) = super::responses_request_to_completion_request_with_off_decision(
            &request,
            RigProtocol::Chat,
            "test",
            Some(crate::reasoning_effort::OffDecision::Mechanism(
                codex_client::ThinkingOff::ChatTemplateKwargs,
            )),
        )
        .expect("convertible");
        let params = req.additional_params.expect("params present");
        assert_eq!(
            params["chat_template_kwargs"],
            serde_json::json!({"enable_thinking": false})
        );
        assert!(
            params.get("reasoning_effort").is_none(),
            "the template switch replaces the effort, it does not join it: {params}"
        );
    }

    /// An off intent that reaches the encoder without a decision is refused
    /// (2026-12-14): the encoder never decides for itself, so no path sends an
    /// effort word for "off" that nobody declared. Before 2026-12-04 the shape
    /// below was what every gateway got — `reasoning_effort: "none"` — and the
    /// decision now sits between the two.
    #[test]
    fn an_off_request_without_a_decision_is_refused() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(ReasoningEffort::None),
            summary: None,
            context: None,
        });
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            let error = super::responses_request_to_completion_request_with_off_decision(
                &request, protocol, "test", None,
            )
            .err()
            .expect("no decision, no encoding");
            assert!(
                matches!(error, ApiError::InvalidRequest { .. }),
                "{protocol:?}: {error:?}"
            );
        }
    }

    /// An omitted off request carries nothing on either converting wire: no
    /// effort word and no template switch on Chat, no `Off` for rig on
    /// Anthropic — silently or with a notice, the body is the same.
    #[test]
    fn an_omitted_off_request_sends_nothing_on_either_wire() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(ReasoningEffort::None),
            summary: None,
            context: None,
        });
        use crate::reasoning_effort::OffDecision;
        for decision in [
            OffDecision::Omit { notice: None },
            OffDecision::Omit {
                notice: Some(
                    codex_protocol::protocol::ReasoningControlFallbackReason::OffEncodingUnknown,
                ),
            },
        ] {
            let (req, _) = super::responses_request_to_completion_request_with_off_decision(
                &request,
                RigProtocol::Chat,
                "test",
                Some(decision),
            )
            .expect("convertible");
            if let Some(params) = &req.additional_params {
                assert!(
                    params.get("reasoning_effort").is_none()
                        && params.get("chat_template_kwargs").is_none(),
                    "{decision:?}: {params}"
                );
            }
            assert!(req.options.reasoning.is_none(), "{decision:?}");

            let (req, _) = super::responses_request_to_completion_request_with_off_decision(
                &request,
                RigProtocol::Anthropic,
                "test",
                Some(decision),
            )
            .expect("convertible");
            assert!(
                req.options.reasoning.is_none(),
                "{decision:?}: rig is handed no `Off`"
            );
            if let Some(params) = &req.additional_params {
                assert!(params.get("thinking").is_none(), "{decision:?}: {params}");
            }
        }
    }

    /// The wire's standard spelling reaches rig only as `ProtocolDefault`,
    /// the operator's statement that it is accepted.
    #[test]
    fn a_declared_capability_reaches_rig_as_off() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(ReasoningEffort::None),
            summary: None,
            context: None,
        });
        let (req, _) = super::responses_request_to_completion_request_with_off_decision(
            &request,
            RigProtocol::Anthropic,
            "test",
            Some(crate::reasoning_effort::OffDecision::ProtocolDefault),
        )
        .expect("convertible");
        assert_eq!(
            req.options.reasoning,
            Some(rig_core::completion::Reasoning::Off)
        );
    }

    /// A positive tier is not the off intent: the template switch must not
    /// swallow it, and the effort still goes out as before.
    #[test]
    fn a_positive_tier_keeps_the_effort_beside_a_declared_mechanism() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: Some(ReasoningEffort::High),
            summary: None,
            context: None,
        });
        let (req, _) = super::responses_request_to_completion_request_with_off_decision(
            &request,
            RigProtocol::Chat,
            "test",
            Some(crate::reasoning_effort::OffDecision::Mechanism(
                codex_client::ThinkingOff::ChatTemplateKwargs,
            )),
        )
        .expect("convertible");
        let params = req.additional_params.expect("params present");
        assert_eq!(params["reasoning_effort"], "high");
        assert!(
            params.get("chat_template_kwargs").is_none(),
            "the mechanism is for the off intent only: {params}"
        );
    }

    /// Fork (2026-11-10): an unset effort must stay unset on BOTH wires. The
    /// adapter used to invent `medium` for the session identity, which the
    /// collaboration-mode apply then wrote into the thread settings; gateways
    /// whose catalog has no `medium` (GLM-5.3 takes low/high/max) rejected
    /// every request. These tests lock the engine half of the fix: omission is
    /// a first-class state, not a gap to fill.
    #[test]
    fn unset_reasoning_effort_is_omitted_on_both_wires() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: None,
            summary: None,
            context: None,
        });

        let (req, _) = responses_request_to_completion_request(&request).expect("convertible");
        if let Some(params) = &req.additional_params {
            assert!(
                params.get("reasoning_effort").is_none(),
                "the chat wire must omit the key when no effort is set: {params}"
            );
        }
        assert!(
            req.options.reasoning.is_none(),
            "the chat wire must not set a reasoning option when no effort is set"
        );

        let (req, _) = super::responses_request_to_completion_request(
            &request,
            RigProtocol::Anthropic,
            "test",
        )
        .expect("convertible");
        assert!(
            req.options.reasoning.is_none(),
            "the anthropic wire must omit the typed channel when no effort is set"
        );
        if let Some(params) = &req.additional_params {
            assert!(
                params.get("reasoning_effort").is_none(),
                "the anthropic wire must not inject reasoning_effort: {params}"
            );
        }
    }

    /// The same omission through the request builder's own entry point, so a
    /// regression in the shared projection cannot hide behind a direct call.
    #[test]
    fn unset_reasoning_effort_survives_the_anthropic_typed_channel() {
        let mut request = base_request(vec![user_text("hi")]);
        request.reasoning = Some(codex_api::Reasoning {
            effort: None,
            summary: None,
            context: None,
        });
        let (req, _) = super::responses_request_to_completion_request(
            &request,
            RigProtocol::Anthropic,
            "test",
        )
        .expect("convertible");
        assert_eq!(req.options.reasoning, None);
    }

    // ─── Robustness fixes (2026-09-25 review round 2) ────────────────

    fn convert_items(
        input: &[ResponseItem],
        protocol: RigProtocol,
    ) -> Result<Vec<rig_core::completion::message::Message>, codex_api::ApiError> {
        crate::request_messages::convert_response_items(input, protocol, "test", &mut Vec::new())
    }

    fn user_image_message(url: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![ContentItem::InputImage {
                image: codex_protocol::models::ImageReference::Inline {
                    image_url: url.to_string(),
                },
                detail: None,
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    #[test]
    fn invalid_history_arguments_fail_without_rewriting_history() {
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            for args in ["{not json", "null", "[]", "42", "\"string\""] {
                let input = vec![
                    user_text("hi"),
                    function_call("bad", "broken_tool", args),
                    tool_output("bad", "oops"),
                ];
                assert!(
                    convert_items(&input, protocol).is_err(),
                    "invalid arguments: {args}"
                );
            }
        }
    }

    #[test]
    fn empty_history_arguments_replay_as_empty_object() {
        let input = vec![
            user_text("hi"),
            function_call("c1", "no_arg_tool", ""),
            tool_output("c1", "\"done\""),
        ];
        let messages = convert_items(&input, RigProtocol::Chat).expect("convertible");
        assert!(messages.iter().any(|message| matches!(
            message,
            rig_core::completion::message::Message::Assistant(assistant)
                if assistant.content.iter().any(|part| matches!(
                    part,
                    AssistantContent::ToolCall(call)
                        if call.function.arguments == serde_json::Map::new()
                ))
        )));
    }

    #[test]
    fn empty_history_call_ids_fail_before_rig_can_mint_replacements() {
        for (call_type, output_type, payload) in [
            (
                "function_call",
                "function_call_output",
                serde_json::json!({"arguments":"{}"}),
            ),
            (
                "custom_tool_call",
                "custom_tool_call_output",
                serde_json::json!({"input":"command"}),
            ),
        ] {
            for (call_id, output_id) in [("", "valid-call"), ("valid-call", "")] {
                let mut call =
                    serde_json::json!({"type":call_type,"name":"lookup","call_id":call_id});
                call.as_object_mut()
                    .expect("call object")
                    .extend(payload.as_object().expect("payload object").clone());
                let input = vec![
                    user_text("hi"),
                    serde_json::from_value(call).expect("tool call"),
                    serde_json::from_value(
                        serde_json::json!({"type":output_type,"call_id":output_id,"output":"ok"}),
                    )
                    .expect("tool output"),
                ];
                for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
                    let Err(ApiError::InvalidRequest { message }) = convert_items(&input, protocol)
                    else {
                        panic!("empty {call_type} or {output_type} ID must fail locally");
                    };
                    assert_eq!(message, "Historical tool call IDs must not be empty");
                }
            }
        }
    }

    #[test]
    fn paired_tool_history_is_stable_and_absent_ids_remain_external_events() {
        for (call, output, arguments) in [
            (
                serde_json::json!({"type":"function_call","name":"lookup","call_id":"call-1","arguments":"{}"}),
                serde_json::json!({"type":"function_call_output","call_id":"call-1","output":"ok"}),
                serde_json::json!({}),
            ),
            (
                serde_json::json!({"type":"custom_tool_call","name":"lookup","call_id":"call-1","input":"command"}),
                serde_json::json!({"type":"custom_tool_call_output","call_id":"call-1","output":"ok"}),
                serde_json::json!({"input":"command"}),
            ),
        ] {
            let input = vec![
                user_text("hi"),
                serde_json::from_value(call).expect("tool call"),
                serde_json::from_value(output).expect("tool output"),
                serde_json::from_value(serde_json::json!({"type":"function_call_output","name":"notification","output":"external"})).expect("external event"),
            ];
            let expected = vec![
                Message::user("hi"),
                Message::Assistant(rig_core::completion::message::AssistantMessage::new(vec![
                    AssistantContent::tool_call(
                        "call-1",
                        rig_core::completion::message::ToolName::new("lookup")
                            .expect("non-empty tool name"),
                        arguments,
                    ),
                ])),
                Message::User {
                    content: vec![UserContent::ToolResult(
                        rig_core::completion::message::ToolResult {
                            call: rig_core::completion::message::CallId::from_wire("call-1"),
                            name: rig_core::completion::message::ToolName::new("lookup")
                                .expect("non-empty tool name"),
                            content: vec![ToolResultContent::text("ok")],
                            is_error: false,
                        },
                    )],
                },
                Message::User {
                    content: vec![
                        UserContent::text("External event from notification:"),
                        UserContent::text("external"),
                    ],
                },
            ];
            for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
                assert_eq!(
                    convert_items(&input, protocol).expect("paired history"),
                    expected
                );
                assert_eq!(
                    convert_items(&input, protocol).expect("repeated history"),
                    expected
                );
            }
        }
    }

    #[test]
    fn unsupported_image_sources_fail_without_discarding_content() {
        for protocol in [RigProtocol::Chat, RigProtocol::Anthropic] {
            for url in [
                "data:image/bmp;base64,QUJD",
                "data:image/svg+xml;base64,QUJD",
                "data:image/heic;base64,QUJD",
                "data:image/png,raw",
                "file:///tmp/private.png",
            ] {
                assert!(convert_items(&[user_image_message(url)], protocol).is_err());
            }
        }
    }

    #[test]
    fn multi_block_envelope_replays_all_thinking_blocks_on_anthropic() {
        use rig_core::completion::message::Reasoning;
        let mut state = crate::reasoning::ReasoningState::default();
        state.complete("a".into(), Reasoning::new("first block"));
        state.complete("b".into(), Reasoning::new("second block"));
        let (content, envelope) = state.finish("test").expect("envelope");
        let item = ResponseItem::Reasoning {
            id: None,
            summary: vec![],
            content: Some(content),
            encrypted_content: Some(envelope),
            internal_chat_message_metadata_passthrough: None,
        };
        let anthropic = convert_items(&[user_text("hi"), item.clone()], RigProtocol::Anthropic)
            .expect("convertible");
        let thinking_count: usize = anthropic
            .iter()
            .flat_map(|message| match message {
                rig_core::completion::message::Message::Assistant(assistant) => {
                    assistant.content.iter()
                }
                _ => [].iter(),
            })
            .filter(|part| matches!(part, AssistantContent::Reasoning(_)))
            .count();
        assert_eq!(
            thinking_count, 2,
            "Anthropic requires every original thinking block"
        );
        let chat = convert_items(&[user_text("hi"), item], RigProtocol::Chat).expect("convertible");
        let chat_count: usize = chat
            .iter()
            .flat_map(|message| match message {
                rig_core::completion::message::Message::Assistant(assistant) => {
                    assistant.content.iter()
                }
                _ => [].iter(),
            })
            .filter(|part| matches!(part, AssistantContent::Reasoning(_)))
            .count();
        assert_eq!(chat_count, 2, "chat wire replays every block");
    }
}

#[cfg(test)]
mod text_format_tests {
    use super::*;

    use codex_protocol::models::ContentItem;
    use codex_protocol::models::ResponseItem;

    use pretty_assertions::assert_eq;
    fn responses_request_to_completion_request(
        request: &ResponsesApiRequest,
    ) -> Option<(CompletionRequest, std::collections::HashSet<String>)> {
        super::responses_request_to_completion_request(request, RigProtocol::Chat, "test")
            .ok()
            .map(|(request, meta)| (request, meta.custom_names))
    }

    #[test]
    fn text_format_maps_to_output_schema() {
        let mut request = base_request(vec![user_text_fixture("hi")]);
        request.text = Some(codex_api::TextControls {
            verbosity: None,
            format: Some(codex_api::TextFormat {
                r#type: codex_api::TextFormatType::JsonSchema,
                strict: false,
                schema: serde_json::json!({"type": "object", "properties": {"answer": {"type": "string"}}}),
                name: "answer_shape".into(),
            }),
        });
        let (req, _) = responses_request_to_completion_request(&request).expect("convertible");
        let params = req.additional_params.expect("output format mapped");
        assert_eq!(
            params["response_format"]["json_schema"],
            serde_json::json!({
                "name": "answer_shape", "strict": false,
                "schema": {"type": "object", "properties": {"answer": {"type": "string"}}}
            })
        );
    }

    #[test]
    fn verbosity_maps_to_additional_params() {
        let mut request = base_request(vec![user_text_fixture("hi")]);
        request.text = Some(codex_api::TextControls {
            verbosity: Some(codex_api::OpenAiVerbosity::Low),
            format: None,
        });
        let (req, _) = responses_request_to_completion_request(&request).expect("convertible");
        assert_eq!(req.additional_params.expect("params")["verbosity"], "low");
    }

    fn base_request(input: Vec<ResponseItem>) -> ResponsesApiRequest {
        ResponsesApiRequest {
            model: "m".into(),
            input,
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: true,
            max_output_tokens: None,
            reasoning: None,
            store: false,
            stream: true,
            stream_options: None,
            include: vec![],
            service_tier: None,
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        }
    }

    fn user_text_fixture(text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![ContentItem::InputText {
                text: text.to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }
}

#[cfg(test)]
mod review_fix_tests {
    use super::*;

    use codex_protocol::models::ContentItem;
    use codex_protocol::models::FunctionCallOutputBody;
    use codex_protocol::models::ImageReference;
    use codex_protocol::models::ResponseItem;

    use pretty_assertions::assert_eq;
    use rig_core::completion::message::AssistantContent;
    use rig_core::completion::message::DocumentSourceKind;
    use rig_core::completion::message::UserContent;
    fn responses_request_to_completion_request(
        request: &ResponsesApiRequest,
    ) -> Option<(CompletionRequest, std::collections::HashSet<String>)> {
        super::responses_request_to_completion_request(request, RigProtocol::Chat, "test")
            .ok()
            .map(|(request, meta)| (request, meta.custom_names))
    }

    fn base_request(input: Vec<ResponseItem>) -> ResponsesApiRequest {
        ResponsesApiRequest {
            model: "m".into(),
            input,
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: true,
            max_output_tokens: None,
            reasoning: None,
            store: false,
            stream: true,
            stream_options: None,
            include: vec![],
            service_tier: None,
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        }
    }

    fn user_text(text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "user".into(),
            content: vec![ContentItem::InputText {
                text: text.to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn assistant_text(text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: "assistant".into(),
            content: vec![ContentItem::OutputText {
                text: text.to_string(),
                annotations: None,
                logprobs: None,
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    fn reasoning(content: &str) -> ResponseItem {
        ResponseItem::Reasoning {
            id: None,
            summary: vec![],
            content: Some(vec![
                codex_protocol::models::ReasoningItemContent::ReasoningText {
                    text: content.to_string(),
                },
            ]),
            encrypted_content: Some(content.to_string()),
            internal_chat_message_metadata_passthrough: None,
        }
    }

    fn function_call(call_id: &str, name: &str, arguments: &str) -> ResponseItem {
        ResponseItem::FunctionCall {
            id: None,
            name: name.into(),
            namespace: None,
            arguments: arguments.into(),
            encrypted_function_args: None,
            call_id: call_id.into(),
            internal_chat_message_metadata_passthrough: None,
            encrypted_content: None,
            status: None,
        }
    }

    /// Real history order is Reasoning → Message → FunctionCall; all three
    /// MUST merge into a single assistant message so the reasoning replay
    /// survives the OpenAI wire (a reasoning-only assistant message ahead
    /// of the text gets dropped).
    #[test]
    fn real_history_order_merges_into_one_assistant_message() {
        let (req, _) = responses_request_to_completion_request(&base_request(vec![
            user_text("weather?"),
            reasoning("thinking about it"),
            assistant_text("let me check"),
            function_call("c1", "get_weather", r#"{"city":"北京"}"#),
        ]))
        .expect("convertible");
        let assistant_count = req
            .chat_history
            .iter()
            .filter(|m| matches!(m.as_ref(), Message::Assistant { .. }))
            .count();
        assert_eq!(
            assistant_count, 1,
            "reasoning+text+tool call must be ONE assistant message"
        );
        let Message::Assistant(assistant) = req.chat_history.last().expect("assistant").as_ref()
        else {
            panic!()
        };
        let content = &assistant.content;
        // reasoning + text + tool call, in order
        assert!(matches!(content[0], AssistantContent::Reasoning(_)));
        assert!(matches!(content[1], AssistantContent::Text(_)));
        assert!(matches!(content[2], AssistantContent::ToolCall(_)));
    }

    /// AgentMessage plaintext reaches the model as assistant text.
    #[test]
    fn agent_message_forwards_plaintext() {
        let (req, _) = responses_request_to_completion_request(&base_request(vec![
            ResponseItem::AgentMessage {
                id: None,
                author: "agent".into(),
                recipient: "main".into(),
                content: vec![
                    codex_protocol::models::AgentMessageInputContent::InputText {
                        text: "task complete".into(),
                    },
                    codex_protocol::models::AgentMessageInputContent::EncryptedContent {
                        encrypted_content: "opaque".into(),
                    },
                ],
                internal_chat_message_metadata_passthrough: None,
            },
        ]))
        .expect("convertible");
        let Message::Assistant(assistant) = req.chat_history.last().expect("assistant").as_ref()
        else {
            panic!("expected assistant message");
        };
        let content = &assistant.content;
        assert!(content.iter().any(|part| matches!(
            part,
            AssistantContent::Text(t) if t.text.contains("task complete")
        )));
    }

    /// Tool-result images become typed image blocks, never base64 text.
    #[test]
    fn tool_result_data_url_image_becomes_image_block() {
        let (req, _) = responses_request_to_completion_request(&base_request(vec![
            function_call("c1", "view_image", "{}"),
            ResponseItem::FunctionCallOutput {
                id: None,
                call_id: Some("c1".into()),
                name: None,
                namespace: None,
                output: codex_protocol::models::FunctionCallOutputPayload {
                    body: FunctionCallOutputBody::ContentItems(vec![
                        codex_protocol::models::FunctionCallOutputContentItem::InputImage {
                            image: ImageReference::Inline {
                                image_url: "data:image/png;base64,aGVsbG8=".into(),
                            },
                            detail: None,
                        },
                        codex_protocol::models::FunctionCallOutputContentItem::InputText {
                            text: "screenshot".into(),
                        },
                    ]),
                    success: Some(true),
                },
                internal_chat_message_metadata_passthrough: None,
            },
        ]))
        .expect("convertible");
        let Message::User { content } = req.chat_history.last().expect("user").as_ref() else {
            panic!()
        };
        assert!(matches!(content.first(), Some(UserContent::ToolResult(_))));
        assert!(content.iter().any(|part| matches!(part,
            UserContent::Image(img) if matches!(img.data, DocumentSourceKind::Base64(_))
        )));
        let encoded = serde_json::to_value(&req.chat_history).expect("history");
        assert!(!encoded.to_string().contains("\\\"image_url\\\""));
    }

    /// Input data-URL images decode into base64 sources (Anthropic wire
    /// would drop them as remote links).
    #[test]
    fn input_data_url_image_decodes_to_base64() {
        let (req, _) =
            responses_request_to_completion_request(&base_request(vec![ResponseItem::Message {
                id: None,
                role: "user".into(),
                content: vec![ContentItem::InputImage {
                    image: ImageReference::Inline {
                        image_url: "data:image/jpeg;base64,QUJD".into(),
                    },
                    detail: None,
                }],
                phase: None,
                internal_chat_message_metadata_passthrough: None,
                encrypted_content: None,
                status: None,
            }]))
            .expect("convertible");
        let Message::User { content } = req.chat_history.last().expect("user").as_ref() else {
            panic!()
        };
        assert!(matches!(
            content[0],
            UserContent::Image(ref img)
                if matches!(img.data, DocumentSourceKind::Base64(_))
        ));
    }
}

#[cfg(test)]
mod custom_tool_tests {
    use super::*;

    use codex_protocol::models::ContentItem;
    use codex_protocol::models::ResponseItem;

    use pretty_assertions::assert_eq;
    fn responses_request_to_completion_request(
        request: &ResponsesApiRequest,
    ) -> Option<(CompletionRequest, std::collections::HashSet<String>)> {
        super::responses_request_to_completion_request(request, RigProtocol::Chat, "test")
            .ok()
            .map(|(request, meta)| (request, meta.custom_names))
    }

    #[test]
    fn custom_tool_gets_input_wrapper_schema_and_round_trips() {
        let mut request = ResponsesApiRequest {
            model: "m".into(),
            input: vec![ResponseItem::Message {
                id: None,
                role: "user".into(),
                content: vec![ContentItem::InputText {
                    text: "patch it".into(),
                }],
                phase: None,
                internal_chat_message_metadata_passthrough: None,
                encrypted_content: None,
                status: None,
            }],
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: true,
            max_output_tokens: None,
            reasoning: None,
            store: false,
            stream: true,
            stream_options: None,
            include: vec![],
            service_tier: None,
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        };
        let tools_json =
            r#"[{"type":"custom","name":"apply_patch","description":"Apply a patch"}]"#;
        let raw = serde_json::value::RawValue::from_string(tools_json.to_string()).expect("json");
        request.tools = Some(codex_api::ResponsesApiTools::from(std::sync::Arc::from(
            raw,
        )));

        let (req, custom) = responses_request_to_completion_request(&request).expect("ok");
        assert!(custom.contains("apply_patch"));
        assert_eq!(req.tools.len(), 1);
        // wrapper schema: input is a required string
        let schema = &req.tools[0].parameters;
        assert_eq!(schema["properties"]["input"]["type"], "string");
        assert_eq!(schema["required"][0], "input");
    }
}

#[test]
fn agent_cache_point_marks_the_previous_turn_boundary() {
    use codex_protocol::models::ContentItem;
    use codex_protocol::models::ResponseItem;
    use rig_core::completion::CachePoint;

    fn item(role: &str, text: &str) -> ResponseItem {
        ResponseItem::Message {
            id: None,
            role: role.into(),
            content: vec![ContentItem::InputText { text: text.into() }],
            status: None,
            encrypted_content: None,
            internal_chat_message_metadata_passthrough: None,
            phase: None,
        }
    }
    fn request(input: Vec<ResponseItem>) -> ResponsesApiRequest {
        ResponsesApiRequest {
            model: "test-model".into(),
            stream: true,
            service_tier: None,
            input,
            tools: None,
            tool_choice: "auto".into(),
            parallel_tool_calls: false,
            max_output_tokens: Some(64),
            reasoning: None,
            store: false,
            stream_options: None,
            include: Vec::new(),
            prompt_cache_key: None,
            text: None,
            client_metadata: None,
            access_programs: None,
        }
    }

    // Single turn: the manual markers already cover the request; no point.
    let (mut single, _) = super::responses_request_to_completion_request(
        &request(vec![item("user", "hi")]),
        RigProtocol::Anthropic,
        "test",
    )
    .expect("convertible");
    super::add_agent_cache_point(&mut single);
    assert!(
        single.cache_points.is_empty(),
        "single-turn requests take no agent cache point"
    );

    // user/assistant/user: the point lands after the second user-and-assistant
    // message — the end of the previous turn, before the new prompt.
    let (mut multi, _) = super::responses_request_to_completion_request(
        &request(vec![
            item("user", "first question"),
            item("assistant", "first answer"),
            item("user", "second question"),
        ]),
        RigProtocol::Anthropic,
        "test",
    )
    .expect("convertible");
    super::add_agent_cache_point(&mut multi);
    assert_eq!(
        multi.cache_points,
        vec![CachePoint::Messages(2)],
        "the point must land after the previous turn, before the new prompt"
    );
}
