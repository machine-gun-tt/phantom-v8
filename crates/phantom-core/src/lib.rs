//! `phantom-core`: Microkernel Rust + V8 Web runtime engine.

pub mod canvas;
pub mod clock;
pub mod crypto;
pub mod dom;
pub mod error;
pub mod limits;
pub mod mathk_bridge;
pub mod net;
pub mod profile;
pub mod render;
pub mod runtime;

pub use error::{EngineError, Result};
pub use limits::SecurityLimits;
