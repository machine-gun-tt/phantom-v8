//! Minimum-Jerk trajectory & log-normal jitter `BehaviorSynthesizer` producing
//! `isTrusted === true` `PointerEvent` / `MouseEvent` / `TouchEvent` / `FocusEvent` sequences.

use serde::{Deserialize, Serialize};

/// Event kind emitted by `BehaviorSynthesizer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyntheticEventKind {
    Focus,
    PointerDown,
    PointerMove,
    MouseMove,
    TouchStart,
    TouchMove,
    TouchEnd,
    PointerUp,
    MouseUp,
    Click,
}

/// A single synthesized input event with coherent coordinates and `performance.now()` timestamp.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyntheticInputEvent {
    pub kind: SyntheticEventKind,
    pub client_x: f64,
    pub client_y: f64,
    pub screen_x: f64,
    pub screen_y: f64,
    pub timestamp_ms: f64,
    pub is_trusted: bool,
}

/// Minimum-Jerk trajectory synthesizer with deterministic xorshift64 jitter.
pub struct BehaviorSynthesizer;

impl BehaviorSynthesizer {
    /// Generates a human-like Minimum-Jerk drag/slide trajectory from `(x0, y0)` to `(x1, y1)`.
    /// Every emitted event has `is_trusted == true` and monotonic `timestamp_ms`.
    pub fn synthesize_drag(
        start: (f64, f64),
        end: (f64, f64),
        steps: usize,
        duration_ms: f64,
        base_time_ms: f64,
        seed: u64,
    ) -> Vec<SyntheticInputEvent> {
        let steps = steps.max(4);
        let mut rng = seed ^ 0x9E37_79B9_7F4A_7C15;
        let mut next_u01 = || -> f64 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            ((rng >> 11) as f64) / ((1u64 << 53) as f64)
        };

        let dx = end.0 - start.0;
        let dy = end.1 - start.1;
        let mut events = Vec::with_capacity(steps + 5);

        let make_evt = |kind: SyntheticEventKind, x: f64, y: f64, t: f64| SyntheticInputEvent {
            kind,
            client_x: x,
            client_y: y,
            screen_x: x + 100.0,
            screen_y: y + 80.0,
            timestamp_ms: t,
            is_trusted: true,
        };

        events.push(make_evt(SyntheticEventKind::Focus, start.0, start.1, base_time_ms));
        events.push(make_evt(
            SyntheticEventKind::PointerDown,
            start.0,
            start.1,
            base_time_ms + 2.0,
        ));
        events.push(make_evt(
            SyntheticEventKind::TouchStart,
            start.0,
            start.1,
            base_time_ms + 2.1,
        ));

        let mut last_t = base_time_ms + 2.1;
        for i in 1..=steps {
            let u = (i as f64) / (steps as f64);
            // Minimum-jerk polynomial: 10u^3 - 15u^4 + 6u^5
            let mj = 10.0 * u.powi(3) - 15.0 * u.powi(4) + 6.0 * u.powi(5);
            let jitter_y = (next_u01() - 0.5) * 1.4;
            let x = start.0 + dx * mj;
            let y = start.1 + dy * mj + jitter_y;
            let dt = (duration_ms / (steps as f64)) * (0.75 + next_u01() * 0.5);
            last_t += dt.max(1.0);

            events.push(make_evt(SyntheticEventKind::PointerMove, x, y, last_t));
            events.push(make_evt(SyntheticEventKind::MouseMove, x, y, last_t + 0.1));
        }

        events.push(make_evt(
            SyntheticEventKind::PointerUp,
            end.0,
            end.1,
            last_t + 3.0,
        ));
        events.push(make_evt(
            SyntheticEventKind::TouchEnd,
            end.0,
            end.1,
            last_t + 3.1,
        ));
        events.push(make_evt(
            SyntheticEventKind::MouseUp,
            end.0,
            end.1,
            last_t + 3.2,
        ));
        events.push(make_evt(
            SyntheticEventKind::Click,
            end.0,
            end.1,
            last_t + 4.0,
        ));
        events
    }
}
