//! Unified M3 rendering pipeline: OS-isolated `FontRegistry`, `taffy` layout,
//! WebGL 150+ parameter table, deterministic `OfflineAudioContext` DSP, and `CanvasBackend`.

pub mod audio;
pub mod fonts;
pub mod layout;
pub mod webgl;

pub use crate::canvas::{CanvasBackend, DeterministicCanvas};
pub use audio::{audio_buffer_fingerprint, render_offline_audio_buffer};
pub use fonts::FontRegistry;
pub use layout::{compute_dom_layout, LayoutBox};
pub use webgl::WebGlProfile;
