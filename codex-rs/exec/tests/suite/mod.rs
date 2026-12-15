// Aggregates all former standalone integration tests as modules.
mod add_dir;
mod agents_md;
mod apply_patch;
mod approval_policy;
mod auth_env;
mod build_receipt;
#[path = "completion_backfill_tests.rs"]
mod completion_backfill;
#[path = "cyber_access_program_tests.rs"]
mod cyber_access_program;
mod daybreak;
mod ephemeral;
mod hooks;
mod mcp_required_exit;
mod memory_exit_contract;
mod nuwax_cross_process_scope;
mod nuwax_env;
mod nuwax_env_controls;
mod nuwax_env_disable_thinking;
mod nuwax_env_stream_wait;
mod originator;
mod output_last_message;
mod output_schema;
mod prompt_stdin;
mod resume;
mod sandbox;
#[cfg(target_os = "macos")]
mod seatbelt;
mod server_error_exit;
mod worktree;
