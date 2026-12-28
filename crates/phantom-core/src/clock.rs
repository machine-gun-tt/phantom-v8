//! Unified session clock, deterministic PRNG, and IANA timezone offset calculation.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use chrono::{Offset, TimeZone};
use chrono_tz::Tz;

/// Clock mode controlling `Date.now()`, `performance.now()`, `Math.random()`, and virtual timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockMode {
    /// Real wall-clock time with monotonic `performance.now()`.
    #[default]
    RealTimeCompensated,
    /// Deterministic virtual clock starting at `start_epoch_ms` with seeded PRNG `seed`.
    DeterministicVirtual { start_epoch_ms: u64, seed: u64 },
}

/// Session-scoped clock and deterministic PRNG state.
#[derive(Debug)]
pub struct SessionClock {
    mode: ClockMode,
    virtual_ms: AtomicU64,
    prng_state: AtomicU64,
    origin: Instant,
    start_epoch_ms: u64,
}

impl SessionClock {
    /// Creates a new `SessionClock` for the given `ClockMode`.
    pub fn new(mode: ClockMode) -> Self {
        let (start_epoch_ms, seed) = match mode {
            ClockMode::DeterministicVirtual {
                start_epoch_ms,
                seed,
            } => (start_epoch_ms, seed),
            ClockMode::RealTimeCompensated => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(1_700_000_000_000);
                (now, now ^ 0x9E37_79B9_7F4A_7C15)
            }
        };
        Self {
            mode,
            virtual_ms: AtomicU64::new(start_epoch_ms),
            prng_state: AtomicU64::new(seed | 1),
            origin: Instant::now(),
            start_epoch_ms,
        }
    }

    /// Returns the underlying `ClockMode`.
    pub fn mode(&self) -> ClockMode {
        self.mode
    }

    /// Advances the virtual clock by `delta_ms` (no-op in `RealTimeCompensated` mode).
    pub fn advance(&self, delta_ms: u64) {
        if matches!(self.mode, ClockMode::DeterministicVirtual { .. }) {
            self.virtual_ms.fetch_add(delta_ms, Ordering::Relaxed);
        }
    }

    /// Current epoch milliseconds (`Date.now()`).
    pub fn now_ms(&self) -> u64 {
        match self.mode {
            ClockMode::DeterministicVirtual { .. } => self.virtual_ms.load(Ordering::Relaxed),
            ClockMode::RealTimeCompensated => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        }
    }

    /// High-resolution monotonic milliseconds since session start (`performance.now()`).
    pub fn performance_now_ms(&self) -> f64 {
        match self.mode {
            ClockMode::DeterministicVirtual { .. } => {
                let cur = self.virtual_ms.load(Ordering::Relaxed);
                cur.saturating_sub(self.start_epoch_ms) as f64
            }
            ClockMode::RealTimeCompensated => self.origin.elapsed().as_secs_f64() * 1000.0,
        }
    }

    /// Deterministic SplitMix64 PRNG returning `[0.0, 1.0)` for `Math.random()`.
    pub fn next_random_f64(&self) -> f64 {
        let mut prev = self.prng_state.load(Ordering::Relaxed);
        loop {
            let next = prev.wrapping_add(0x9E37_79B9_7F4A_7C15);
            match self.prng_state.compare_exchange_weak(
                prev,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    let mut z = next;
                    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                    z ^= z >> 31;
                    // Top 53 bits mapped to [0.0, 1.0)
                    return ((z >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
                }
                Err(cur) => prev = cur,
            }
        }
    }

    /// Computes JS `Date.prototype.getTimezoneOffset()` (UTC - local, in minutes)
    /// for an IANA timezone name (e.g. `"America/New_York"` -> `300` or `240` depending on DST).
    pub fn timezone_offset_minutes(&self, tz_name: &str) -> i32 {
        let Ok(tz) = tz_name.parse::<Tz>() else {
            return 0;
        };
        let millis = self.now_ms() as i64;
        let secs = millis.div_euclid(1000);
        let Some(utc_dt) = chrono::DateTime::from_timestamp(secs, 0) else {
            return 0;
        };
        let local_offset_secs = tz
            .from_utc_datetime(&utc_dt.naive_utc())
            .offset()
            .fix()
            .local_minus_utc();
        // JS getTimezoneOffset() is (UTC - local) in minutes.
        -(local_offset_secs / 60)
    }
}
