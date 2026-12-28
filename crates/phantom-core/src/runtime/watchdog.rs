//! Watchdog timer, sync I/O suspension guard, and V8 near-heap-limit escape hatch.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Shared state between the worker thread running V8 and the watchdog monitor.
#[derive(Debug)]
pub struct WatchdogState {
    /// Epoch-relative start time in microseconds (0 = idle).
    exec_start_us: AtomicU64,
    /// Per-execution CPU budget in microseconds.
    budget_us: AtomicU64,
    /// Accumulated suspended microseconds (e.g. during sync XHR).
    suspended_us: AtomicU64,
    /// Whether the isolate is currently inside a sync I/O suspension.
    io_suspended: AtomicBool,
    /// Whether the watchdog or cancellation token terminated execution.
    terminated: AtomicBool,
    /// Whether `near_heap_limit_callback` fired its +32 MiB escape hatch.
    heap_limit_hit: AtomicBool,
    /// Reference instant for microsecond timestamps.
    origin: Instant,
}

impl WatchdogState {
    /// Creates a new `WatchdogState`.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            exec_start_us: AtomicU64::new(0),
            budget_us: AtomicU64::new(5_000_000),
            suspended_us: AtomicU64::new(0),
            io_suspended: AtomicBool::new(false),
            terminated: AtomicBool::new(false),
            heap_limit_hit: AtomicBool::new(false),
            origin: Instant::now(),
        })
    }

    /// Marks the start of a JS evaluation with the given CPU budget.
    pub fn begin_exec(&self, budget: Duration) {
        self.terminated.store(false, Ordering::Release);
        self.heap_limit_hit.store(false, Ordering::Release);
        self.suspended_us.store(0, Ordering::Release);
        self.io_suspended.store(false, Ordering::Release);
        self.budget_us
            .store(budget.as_micros() as u64, Ordering::Release);
        let now_us = self.origin.elapsed().as_micros() as u64;
        self.exec_start_us.store(now_us.max(1), Ordering::Release);
    }

    /// Returns `true` if the current execution has exceeded its CPU budget.
    pub fn is_expired(&self) -> bool {
        let start = self.exec_start_us.load(Ordering::Acquire);
        if start == 0 || self.io_suspended.load(Ordering::Acquire) {
            return false;
        }
        let budget = self.budget_us.load(Ordering::Acquire);
        let now = self.origin.elapsed().as_micros() as u64;
        let suspended = self.suspended_us.load(Ordering::Acquire);
        now.saturating_sub(start).saturating_sub(suspended) > budget
    }

    /// Marks the end of a JS evaluation.
    pub fn end_exec(&self) {
        self.exec_start_us.store(0, Ordering::Release);
    }

    /// Returns `true` if execution was terminated by watchdog or cancellation.
    pub fn was_terminated(&self) -> bool {
        self.terminated.load(Ordering::Acquire)
    }

    /// Marks execution as terminated.
    pub fn mark_terminated(&self) {
        self.terminated.store(true, Ordering::Release);
    }

    /// Returns `true` if the V8 near-heap-limit escape hatch was triggered.
    pub fn was_heap_limit_hit(&self) -> bool {
        self.heap_limit_hit.load(Ordering::Acquire)
    }

    /// Marks that the near-heap-limit escape hatch fired.
    pub fn mark_heap_limit_hit(&self) {
        self.heap_limit_hit.store(true, Ordering::Release);
    }

    /// Returns active execution duration excluding suspended sync I/O.
    pub fn active_elapsed(&self) -> Duration {
        let start = self.exec_start_us.load(Ordering::Acquire);
        if start == 0 || self.io_suspended.load(Ordering::Acquire) {
            return Duration::ZERO;
        }
        let now = self.origin.elapsed().as_micros() as u64;
        let suspended = self.suspended_us.load(Ordering::Acquire);
        let active = now.saturating_sub(start).saturating_sub(suspended);
        Duration::from_micros(active)
    }
}

/// RAII guard that pauses the watchdog timer while the worker thread is blocked
/// in synchronous I/O (e.g. sync XHR).
pub struct IoSuspendGuard {
    state: Arc<WatchdogState>,
    suspend_start: Instant,
}

impl IoSuspendGuard {
    /// Suspends watchdog accounting until this guard is dropped.
    pub fn new(state: Arc<WatchdogState>) -> Self {
        state.io_suspended.store(true, Ordering::Release);
        Self {
            state,
            suspend_start: Instant::now(),
        }
    }
}

impl Drop for IoSuspendGuard {
    fn drop(&mut self) {
        let delta_us = self.suspend_start.elapsed().as_micros() as u64;
        self.state.suspended_us.fetch_add(delta_us, Ordering::AcqRel);
        self.state.io_suspended.store(false, Ordering::Release);
    }
}

/// Data passed to V8's `near_heap_limit_callback`.
pub struct HeapLimitContext {
    pub escape_hatch_bytes: usize,
    pub state: Arc<WatchdogState>,
    pub isolate_handle: v8::IsolateHandle,
}

/// V8 `near_heap_limit_callback`: grants a one-shot `+32 MiB` escape hatch
/// and terminates execution so V8 unwinds cleanly instead of calling `abort()`.
///
/// # Safety
/// `data` must be a valid pointer to `HeapLimitContext` that outlives the isolate.
pub unsafe extern "C" fn near_heap_limit_callback(
    data: *mut c_void,
    current_heap_limit: usize,
    _initial_heap_limit: usize,
) -> usize {
    if data.is_null() {
        return current_heap_limit;
    }
    // SAFETY: Caller guarantees `data` points to a valid `HeapLimitContext` for the isolate lifetime.
    let ctx = unsafe { &*(data as *const HeapLimitContext) };
    if !ctx.state.was_heap_limit_hit() {
        ctx.state.mark_heap_limit_hit();
        ctx.state.mark_terminated();
        ctx.isolate_handle.terminate_execution();
        current_heap_limit.saturating_add(ctx.escape_hatch_bytes)
    } else {
        current_heap_limit
    }
}
