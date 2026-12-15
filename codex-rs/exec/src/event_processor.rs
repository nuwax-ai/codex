use anyhow::Context;
use std::path::Path;

use codex_app_server_protocol::ServerNotification;
use codex_core::config::Config;
use codex_exec_server::BoundOutput;
use codex_protocol::protocol::SessionConfiguredEvent;

/// Fork (2026-12-14): the one line `codex exec` prints when the user asked to
/// turn thinking off and the request went out with no parameter — the
/// deployment default decides. Without it the user believes thinking is off.
pub(crate) const REASONING_OFF_FALLBACK_NOTICE: &str = "thinking off was requested for this turn, but this model declares no way to turn it off; the model's default applies. To send a parameter instead, declare model_providers.<id>.reasoning_can_disable = true or a thinking_off entry for the model";

/// The diagnostic for a reasoning-control notice, when it reports that the
/// off request was not encoded. An encoded off request is reported by the
/// engine only as `Mechanism`/`EffortNone` and prints nothing.
pub(crate) fn reasoning_control_notice(
    notification: &codex_app_server_protocol::ReasoningControlNotification,
) -> Option<String> {
    (notification.effective == codex_protocol::protocol::ReasoningControlEffective::VendorDefault)
        .then(|| REASONING_OFF_FALLBACK_NOTICE.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexStatus {
    Running,
    InitiateShutdown,
}

pub(crate) trait EventProcessor {
    /// Print summary of effective configuration and user prompt.
    fn print_config_summary(
        &mut self,
        config: &Config,
        prompt: &str,
        session_configured: &SessionConfiguredEvent,
    );

    /// Handle a single typed app-server notification emitted by the agent.
    fn process_server_notification(&mut self, notification: ServerNotification) -> CodexStatus;

    /// Handle a local exec warning that is not represented as an app-server notification.
    fn process_warning(&mut self, message: String) -> CodexStatus;

    fn print_final_output(&mut self, output: Option<BoundOutput>) -> anyhow::Result<()>;
}

pub(crate) fn handle_last_message(
    last_agent_message: Option<&str>,
    path: &Path,
    file: BoundOutput,
) -> anyhow::Result<()> {
    file.write(last_agent_message.unwrap_or_default().as_bytes())
        .with_context(|| format!("Failed to write last message file {path:?}"))?;
    if last_agent_message.is_none() {
        eprintln!(
            "Warning: no last agent message; wrote empty content to {}",
            path.display()
        );
    }
    Ok(())
}
