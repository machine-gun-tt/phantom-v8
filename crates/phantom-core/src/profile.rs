//! Device profile and OS fingerprint configuration.

use crate::clock::ClockMode;
use crate::limits::SecurityLimits;

/// Target operating system family for Snapshot grouping and navigator/platform identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
