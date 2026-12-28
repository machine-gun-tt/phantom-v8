//! `phantom-core`: Microkernel Rust + V8 Web runtime engine.

pub mod error;
pub mod limits;
pub mod profile;
pub mod runtime;

pub use error::{EngineError, Result};
pub use limits::SecurityLimits;
