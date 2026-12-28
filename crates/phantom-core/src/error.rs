use thiserror::Error;

/// Unified result type for `phantom-core`.
pub type Result<T> = std::result::Result<T, EngineError>;

/// Strongly-typed error hierarchy for the `phantom-v8` runtime.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("V8 platform initialization failed: {0}")]
    V8Init(String),

    #[error("V8 snapshot creation failed: {0}")]
    Snapshot(String),

    #[error("JavaScript execution error: {0}")]
    JsException(String),

    #[error("Script execution timed out after {0} ms")]
    Timeout(u64),

    #[error("V8 heap limit exceeded (OOM)")]
    OutOfMemory,

    #[error("Execution cancelled")]
    Cancelled,

    #[error("Invalid profile configuration: {0}")]
    InvalidProfile(String),

    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    #[error("Resource limit exceeded: {0}")]
    LimitExceeded(String),

    #[error("Session has been closed")]
    SessionClosed,

    #[error("Internal runtime error: {0}")]
    Internal(String),
}
