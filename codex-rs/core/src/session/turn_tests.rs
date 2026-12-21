use super::*;
use codex_extension_api::ExtensionData;
use codex_extension_api::TurnItemContributor;
use codex_protocol::ResponseItemId;
use codex_protocol::items::AgentMessageContent;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use tracing_subscriber::prelude::*;

struct RewriteAgentMessageContributor;

impl TurnItemContributor for RewriteAgentMessageContributor {
    fn contribute<'a>(
        &'a self,
        _thread_store: &'a ExtensionData,
        _turn_store: &'a ExtensionData,
        item: &'a mut TurnItem,
    ) -> codex_extension_api::ExtensionFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if let TurnItem::AgentMessage(agent_message) = item {
                agent_message.content = vec![AgentMessageContent::Text {
                    text: "plan contributed assistant text".to_string(),
                }];
            }
            Ok(())
        })
    }
}

fn assistant_output_text(text: &str) -> ResponseItem {
    ResponseItem::Message {
        status: None,
        encrypted_content: None,
        id: Some(ResponseItemId::with_suffix("msg", "1")),
        role: "assistant".to_string(),
        content: vec![ContentItem::OutputText {
            annotations: None,
            logprobs: None,
            text: text.to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    }
}

#[test]
fn post_sampling_token_estimate_is_disabled_by_always_on_sinks() {
    let feedback = codex_feedback::CodexFeedback::new();
    let subscriber = tracing_subscriber::registry()
        .with(feedback.logger_layer())
        .with(tracing_subscriber::fmt::layer().with_filter(codex_state::log_db::default_filter()));

    static METADATA: tracing::Metadata<'static> = tracing::metadata! {
        name: "post sampling token estimate filter probe",
        target: POST_SAMPLING_TOKEN_ESTIMATE_TARGET,
        level: tracing::Level::TRACE,
        fields: &["turn_id", "estimated_token_count", "message"],
        callsite: &CALLSITE,
        kind: tracing::metadata::Kind::EVENT.hint(),
    };
    static CALLSITE: tracing::callsite::DefaultCallsite =
        tracing::callsite::DefaultCallsite::new(&METADATA);

    assert!(tracing::Subscriber::register_callsite(&subscriber, &METADATA).is_never());
}

#[tokio::test]
async fn plan_mode_uses_contributed_turn_item_for_last_agent_message() {
    let (mut session, turn_context) = crate::session::tests::make_session_and_context().await;
    let mut builder = codex_extension_api::ExtensionRegistryBuilder::new();
    builder.turn_item_contributor(Arc::new(RewriteAgentMessageContributor));
    session.services.extensions = Arc::new(builder.build());
    let turn_store = ExtensionData::new(turn_context.sub_id.clone());
    let mut state = PlanModeStreamState::new(&turn_context.sub_id);
    let mut last_agent_message = None;
    let item = assistant_output_text("original assistant text");

    let step_context = StepContext::for_test(Arc::new(turn_context));
    let handled = handle_assistant_item_done_in_plan_mode(
        &session,
        &step_context,
        &turn_store,
        &item,
        &mut state,
        /*previously_active_item*/ None,
        &mut last_agent_message,
        /*model_output_provenance*/ None,
    )
    .await;

    assert!(handled);
    assert_eq!(
        last_agent_message.as_deref(),
        Some("plan contributed assistant text")
    );
}

#[test]
fn realtime_user_verification_notice_excludes_request_payload() {
    let event = EventMsg::ElicitationRequest(codex_protocol::approvals::ElicitationRequestEvent {
        turn_id: None,
        server_name: "private-server-name".to_string(),
        id: codex_protocol::mcp::RequestId::String("private-request-id".to_string()),
        request: codex_protocol::approvals::ElicitationRequest::UserVerification {
            meta: None,
            title: "private-title".to_string(),
            description: "private-description".to_string(),
            challenge: "private-challenge".to_string(),
        },
    });
    assert_eq!(
        realtime_text_for_event(&event),
        Some(RealtimeEventText::Handoff(
            "<user_verification_notice>User verification is required. Please respond in the app.</user_verification_notice>".to_string(),
            None,
        )),
    );
}

/// Fork (nuwax-codex, 2026-12-21): a truncated tool call's synthetic error is
/// a call/output pair in history. Compaction replaces that history with a
/// summary, so the retry constraint must be re-derived from turn-scoped
/// recovery state on every later request instead of relying on that pair.
#[test]
fn truncated_tool_retry_constraint_is_reinjected_after_compaction() {
    use std::sync::atomic::Ordering;

    let recovery = crate::stream_events_utils::OutputRecovery::default();
    let mut continuation_instruction = false;
    let mut prompt_input = Vec::new();
    append_output_recovery_instructions(
        &mut prompt_input,
        &recovery,
        &mut continuation_instruction,
    );
    assert!(
        prompt_input.is_empty(),
        "the retry constraint is absent before any truncated tool call"
    );

    recovery
        .tool_retry_constraint_active
        .store(true, Ordering::Relaxed);

    // Simulate a mid-turn compaction: the synthetic invalid call and its
    // tool error are replaced by the handoff summary. The old feedback is no
    // longer anywhere in the model-visible history.
    let compacted_history: Vec<ResponseItem> = crate::compact::build_compacted_history(
        Vec::new(),
        &[],
        "handoff summary without the truncated tool error",
    )
    .into_iter()
    .map(codex_history::ResponseItemEnvelope::into_item)
    .collect();
    let compacted_text = compacted_history
        .iter()
        .flat_map(|item| match item {
            ResponseItem::Message { content, .. } => content
                .iter()
                .filter_map(|part| match part {
                    ContentItem::InputText { text } | ContentItem::OutputText { text, .. } => {
                        Some(text.as_str())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(compacted_text.contains("handoff summary"));
    assert!(!compacted_text.contains("Output token limit reached"));
    assert!(!compacted_text.contains("not executed"));

    let mut prompt_input = compacted_history.clone();
    append_output_recovery_instructions(
        &mut prompt_input,
        &recovery,
        &mut continuation_instruction,
    );
    let injected: Vec<_> = prompt_input
        .iter()
        .filter_map(|item| match item {
            ResponseItem::Message { role, content, .. } if role == "developer" => {
                content.iter().find_map(|part| match part {
                    ContentItem::OutputText { text, .. } => Some(text.as_str()),
                    _ => None,
                })
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        injected,
        vec![codex_protocol::models::OUTPUT_TOOL_RETRY_INSTRUCTION],
        "the retry constraint is reinstated on the post-compaction request"
    );
    assert!(
        compacted_history.iter().all(|item| !matches!(
            item,
            ResponseItem::Message { content, .. }
                if content.iter().any(|part| matches!(
                    part,
                    ContentItem::OutputText { text, .. }
                        if text == codex_protocol::models::OUTPUT_TOOL_RETRY_INSTRUCTION
                ))
        )),
        "the instruction stays transient and is never inserted into history"
    );

    // Later requests in the same turn keep the constraint too.
    let mut later_prompt = compacted_history.clone();
    append_output_recovery_instructions(
        &mut later_prompt,
        &recovery,
        &mut continuation_instruction,
    );
    assert!(later_prompt.iter().any(|item| matches!(
        item,
        ResponseItem::Message { role, content, .. }
            if role == "developer"
                && content.iter().any(|part| matches!(
                    part,
                    ContentItem::OutputText { text, .. }
                        if text == codex_protocol::models::OUTPUT_TOOL_RETRY_INSTRUCTION
                ))
    )));
}
