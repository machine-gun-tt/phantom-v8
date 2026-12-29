//! Execution mode (`Production` / `Trace`), `TargetManifest` export, and lock-free
//! 256-byte `TouchBitmap` Canary drift detection (`try_send` bounded channel).

use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};

use crate::profile::OsKind;
use crate::runtime::trampoline::TouchBitmap;

/// Runtime execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ExecutionMode {
    /// Standard production execution with zero trace overhead.
    #[default]
    Production,
    /// Analysis/recording mode: enables `kNonMasking` missing-API discovery & manifest export.
    Trace,
}

/// Minimal environment manifest exported from `ExecutionMode::Trace`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetManifest {
    pub os: OsKind,
    pub user_agent: String,
    pub touched_api_ids: Vec<u32>,
    pub missing_apis: Vec<String>,
    pub bitmap_words: [u64; 32],
}

impl TargetManifest {
    /// Builds a manifest from a session's `TouchBitmap` and `missing_apis`.
    pub fn from_session(
        os: OsKind,
        user_agent: String,
        bitmap: &TouchBitmap,
        missing_apis: Vec<String>,
    ) -> Self {
        Self {
            os,
            user_agent,
            touched_api_ids: bitmap.touched_ids(),
            missing_apis,
            bitmap_words: *bitmap.as_words(),
        }
    }
}

/// Alert emitted when production execution touches APIs absent from the baseline manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanaryAlert {
    pub newly_touched_ids: Vec<u32>,
    pub missing_apis: Vec<String>,
}

/// Lock-free Canary drift detector using a bounded `crossbeam_channel` (`try_send`).
/// Never blocks V8 worker threads and never acquires the Python GIL.
#[derive(Clone)]
pub struct CanaryMonitor {
    baseline_words: [u64; 32],
    tx: Sender<CanaryAlert>,
}

impl CanaryMonitor {
    /// Creates a new `CanaryMonitor` and its non-blocking alert receiver.
    pub fn new(baseline_words: [u64; 32], capacity: usize) -> (Self, Receiver<CanaryAlert>) {
        let (tx, rx) = crossbeam_channel::bounded(capacity.max(1));
        (
            Self {
                baseline_words,
                tx,
            },
            rx,
        )
    }

    /// Compares `live` against the baseline 256-byte bitmap in O(1) (32 XOR/AND ops).
    /// Emits a `CanaryAlert` via `try_send` if any new API bits are set.
    pub fn check_and_notify(&self, live: &TouchBitmap, missing_apis: &[String]) -> bool {
        let live_words = live.as_words();
        let mut newly_touched = Vec::new();
        for i in 0..32 {
            let diff = live_words[i] & !self.baseline_words[i];
            if diff != 0 {
                let mut w = diff;
                while w != 0 {
                    let tz = w.trailing_zeros();
                    newly_touched.push(((i as u32) << 6) | tz);
                    w &= w - 1;
                }
            }
        }
        if newly_touched.is_empty() && missing_apis.is_empty() {
            return false;
        }
        let _ = self.tx.try_send(CanaryAlert {
            newly_touched_ids: newly_touched,
            missing_apis: missing_apis.to_vec(),
        });
        true
    }
}

/// Shared optional canary handle stored in `RuntimePool` / `SessionState`.
pub type SharedCanary = Arc<CanaryMonitor>;
