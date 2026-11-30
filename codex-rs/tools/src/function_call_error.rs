use thiserror::Error;

/// Why a tool rejected a call before it could do any work.
///
/// Only deterministic, argument-level failures are classified: they are the ones
/// that repeat unchanged when a model gets stuck. Execution failures (non-zero exit,
/// timeouts, sandbox denials) and user rejections are deliberately not classes —
/// repeating those is not evidence of a loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorClass {
    /// `apply_patch` could not parse the patch text.
    ApplyPatchSyntax,
    /// A function tool's arguments are missing or have the wrong type.
    ToolArgumentInvalid,
}

/// Error returned while executing a model-visible tool invocation.
#[derive(Debug, Error, PartialEq)]
pub enum FunctionCallError {
    #[error("{0}")]
    RespondToModel(String),
    /// A rejection the loop detector can recognize. The text is byte-identical to
    /// what `RespondToModel` would carry; the class rides alongside it.
    #[error("{message}")]
    RespondToModelClassified {
        message: String,
        class: ToolErrorClass,
    },
    #[error("Fatal error: {0}")]
    Fatal(String),
}
