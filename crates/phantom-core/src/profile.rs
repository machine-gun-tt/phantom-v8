//! Device profile, `Archetype` loader, `SeededMutator` (`xxh3_64(proxy_ip)`), and OS fingerprint configuration.

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::xxh3_64;

use crate::clock::ClockMode;
use crate::error::{EngineError, Result};
use crate::limits::SecurityLimits;

/// Target operating system family for Snapshot grouping and navigator/platform identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OsKind {
    Windows,
    MacOS,
    Linux,
    Android,
    IOS,
}

impl OsKind {
    /// Returns the canonical `navigator.platform` string for this OS.
    pub fn default_platform(self) -> &'static str {
        match self {
            Self::Windows => "Win32",
            Self::MacOS => "MacIntel",
            Self::Linux => "Linux x86_64",
            Self::Android => "Linux armv8l",
            Self::IOS => "iPhone",
        }
    }
}

/// Per-session browser/device fingerprint profile.
#[derive(Debug, Clone)]
pub struct DeviceProfile {
    pub os: OsKind,
    pub user_agent: String,
    pub platform: String,
    pub language: String,
    pub languages: Vec<String>,
    pub timezone: String,
    pub hardware_concurrency: u32,
    pub device_memory: f64,
    pub screen_width: u32,
    pub screen_height: u32,
    pub color_depth: u32,
    pub device_pixel_ratio: f64,
    pub seed: u64,
    pub trace_mode: bool,
    pub clock_mode: ClockMode,
    pub limits: SecurityLimits,
}

impl Default for DeviceProfile {
    fn default() -> Self {
        Self {
            os: OsKind::Windows,
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36".to_string(),
            platform: OsKind::Windows.default_platform().to_string(),
            language: "en-US".to_string(),
            languages: vec!["en-US".to_string(), "en".to_string()],
            timezone: "America/New_York".to_string(),
            hardware_concurrency: 8,
            device_memory: 8.0,
            screen_width: 1920,
            screen_height: 1080,
            color_depth: 24,
            device_pixel_ratio: 1.0,
            seed: 0x5048_414E_544F_4D31,
            trace_mode: false,
            clock_mode: ClockMode::RealTimeCompensated,
            limits: SecurityLimits::default(),
        }
    }
}

/// Real-device archetype loaded from `profiles/archetypes/*.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Archetype {
    pub name: String,
    pub os: OsKind,
    pub user_agent: String,
    pub platform: String,
    pub language: String,
    pub languages: Vec<String>,
    pub timezone: String,
    pub hardware_concurrency_choices: Vec<u32>,
    pub device_memory_choices: Vec<f64>,
    pub screen_resolutions: Vec<(u32, u32)>,
    pub device_pixel_ratio: f64,
}

impl Archetype {
    /// Parses an `Archetype` from a JSON string.
    pub fn from_json_str(raw: &str) -> Result<Self> {
        serde_json::from_str(raw)
            .map_err(|e| EngineError::InvalidArgument(format!("Invalid archetype JSON: {e}")))
    }

    /// Loads an `Archetype` from a JSON file on disk.
    pub fn from_file(path: &std::path::Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            EngineError::InvalidArgument(format!("Failed to read archetype {}: {e}", path.display()))
        })?;
        Self::from_json_str(&raw)
    }
}

/// Deterministic profile mutator seeded by `xxh3_64(proxy_ip)`.
pub struct SeededMutator;

impl SeededMutator {
    /// Derives a deterministic `DeviceProfile` from an `Archetype` and `proxy_ip` (or session key).
    pub fn derive(archetype: &Archetype, proxy_ip: &str) -> DeviceProfile {
        let seed = xxh3_64(proxy_ip.as_bytes());
        let hw = if archetype.hardware_concurrency_choices.is_empty() {
            8
        } else {
            let idx = (seed as usize) % archetype.hardware_concurrency_choices.len();
            archetype.hardware_concurrency_choices[idx]
        };
        let mem = if archetype.device_memory_choices.is_empty() {
            8.0
        } else {
            let idx = ((seed >> 16) as usize) % archetype.device_memory_choices.len();
            archetype.device_memory_choices[idx]
        };
        let (sw, sh) = if archetype.screen_resolutions.is_empty() {
            (1920, 1080)
        } else {
            let idx = ((seed >> 32) as usize) % archetype.screen_resolutions.len();
            archetype.screen_resolutions[idx]
        };
        DeviceProfile {
            os: archetype.os,
            user_agent: archetype.user_agent.clone(),
            platform: archetype.platform.clone(),
            language: archetype.language.clone(),
            languages: archetype.languages.clone(),
            timezone: archetype.timezone.clone(),
            hardware_concurrency: hw,
            device_memory: mem,
            screen_width: sw,
            screen_height: sh,
            color_depth: 24,
            device_pixel_ratio: archetype.device_pixel_ratio,
            seed,
            trace_mode: false,
            clock_mode: ClockMode::RealTimeCompensated,
            limits: SecurityLimits::default(),
        }
    }
}
