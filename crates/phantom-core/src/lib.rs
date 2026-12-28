//! `phantom-core`: Microkernel Rust + V8 Web runtime engine.

pub mod canvas;
pub mod crypto;
pub mod dom;
pub mod error;
pub mod mathk_bridge;
pub mod limits;
pub mod profile;
pub mod runtime;

pub use error::{EngineError, Result};
pub use limits::SecurityLimits;
