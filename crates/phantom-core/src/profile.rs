//! Device profile, OS fingerprint, clock mode, and security limits.

use std::time::Duration;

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

/// Deterministic or real-time clock mode for `Date.now()` / `performance.now()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockMode {
    /// Real wall-clock time.
    Realtime,
    /// Fixed/stepped virtual clock starting at `base_epoch_ms`.
    Virtual { base_epoch_ms: i64 },
}

/// Hard resource and security limits enforced per Isolate / Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecurityLimits {
    /// Maximum V8 managed heap size in bytes (e.g. 128 MiB).
    pub max_heap_bytes: usize,
    /// One-shot `+32 MiB` escape hatch granted by `near_heap_limit_callback`
    /// so V8 can unwind cleanly instead of calling `abort()`.
    pub heap_escape_hatch_bytes: usize,
    /// Maximum off-heap `ArrayBuffer` allocation in bytes (default 64 MiB).
    pub max_array_buffer_bytes: usize,
    /// Maximum JS execution time per evaluation (excluding suspended sync I/O).
    pub max_exec_duration: Duration,
    /// Maximum DOM nodes allowed in a single document.
    pub max_dom_nodes: usize,
}

impl Default for SecurityLimits {
    fn default() -> Self {
        Self {
            max_heap_bytes: 128 * 1024 * 1024,
            heap_escape_hatch_bytes: 32 * 1024 * 1024,
            max_array_buffer_bytes: 64 * 1024 * 1024,
            max_exec_duration: Duration::from_millis(5_000),
            max_dom_nodes: 50_000,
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
            clock_mode: ClockMode::Realtime,
            limits: SecurityLimits::default(),
        }
    }
}
