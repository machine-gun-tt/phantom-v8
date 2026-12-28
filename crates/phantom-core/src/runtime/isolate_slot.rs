//! Per-worker-thread `OwnedIsolate` slot with Watchdog, near-heap-limit escape hatch,
//! and `O(1)` dynamic `DeviceProfile` switching.

use std::ffi::c_void;
use std::sync::Arc;

use crate::error::{EngineError, Result};
use crate::profile::{DeviceProfile, SecurityLimits};
use crate::runtime::allocator::{new_bounded_allocator, BoundedArrayBufferState};
use crate::runtime::watchdog::{near_heap_limit_callback, HeapLimitContext, WatchdogState};
use crate::runtime::webidl::{install_webidl_globals, ActiveProfile};

/// A single V8 `OwnedIsolate` slot living on a dedicated worker thread.
pub struct IsolateSlot {
    isolate: v8::OwnedIsolate,
    context: v8::Global<v8::Context>,
    watchdog_state: Arc<WatchdogState>,
    /// Boxed so its address remains stable for V8's `near_heap_limit_callback`.
    _heap_ctx: Box<HeapLimitContext>,
    limits: SecurityLimits,
    needs_rebuild: bool,
}

impl IsolateSlot {
    /// Creates a new `IsolateSlot` with bounded ArrayBuffer allocator, heap limits,
    /// `near_heap_limit_callback`, and WebIDL globals.
    pub fn new(profile: &DeviceProfile) -> Result<Self> {
        crate::runtime::allocator::ensure_v8_initialized();

        let limits = profile.limits;
        let state = BoundedArrayBufferState::new(limits.max_array_buffer_bytes);
        let create_params = v8::Isolate::create_params()
            .array_buffer_allocator(new_bounded_allocator(state))
            .heap_limits(0, limits.max_heap_bytes);

        let mut isolate = v8::Isolate::new(create_params);
        let watchdog_state = WatchdogState::new();
        let isolate_handle = isolate.thread_safe_handle();

        let mut heap_ctx = Box::new(HeapLimitContext {
            escape_hatch_bytes: limits.heap_escape_hatch_bytes,
            state: Arc::clone(&watchdog_state),
            isolate_handle,
        });
        let heap_ctx_ptr: *mut HeapLimitContext = &mut *heap_ctx;
        isolate.add_near_heap_limit_callback(
            near_heap_limit_callback,
            heap_ctx_ptr as *mut c_void,
        );

        isolate.set_slot(ActiveProfile(profile.clone()));

        let context = {
            let handle_scope = &mut v8::HandleScope::new(&mut isolate);
            let ctx = v8::Context::new(handle_scope, Default::default());
            let mut ctx_scope = v8::ContextScope::new(handle_scope, ctx);
            install_webidl_globals(&mut ctx_scope);
            v8::Global::new(&mut ctx_scope, ctx)
        };

        // SAFETY: `v8::Isolate::new` enters the isolate on this thread; exit it so
        // multiple slots on the same worker thread can be entered/dropped in any order.
        unsafe { isolate.exit() };

        Ok(Self {
            isolate,
            context,
            watchdog_state,
            _heap_ctx: heap_ctx,
            limits,
            needs_rebuild: false,
        })
    }

    /// Returns a shared handle to this slot's `WatchdogState`.
    pub fn watchdog_state(&self) -> Arc<WatchdogState> {
        Arc::clone(&self.watchdog_state)
    }

    /// Returns a thread-safe `v8::IsolateHandle` for external termination.
    pub fn isolate_handle(&self) -> v8::IsolateHandle {
        self.isolate.thread_safe_handle()
    }

    /// Returns `true` if this slot hit a fatal limit and must be rebuilt.
    pub fn needs_rebuild(&self) -> bool {
        self.needs_rebuild
    }

    /// Evaluates JavaScript in this slot using `profile` in `O(1)`.
    pub fn eval(&mut self, code: &str, profile: &DeviceProfile) -> Result<String> {
        // SAFETY: This slot is currently exited; enter it for the duration of `eval`.
        unsafe { self.isolate.enter() };
        self.isolate.set_slot(ActiveProfile(profile.clone()));
        self.watchdog_state.begin_exec();

        let res = {
            let handle_scope = &mut v8::HandleScope::new(&mut self.isolate);
            let ctx = v8::Local::new(handle_scope, &self.context);
            let scope = &mut v8::ContextScope::new(handle_scope, ctx);
            let tc = &mut v8::TryCatch::new(scope);

            let Some(source) = v8::String::new(tc, code) else {
                self.watchdog_state.end_exec();
                return Err(EngineError::JsException("Failed to allocate script string".into()));
            };

            let Some(script) = v8::Script::compile(tc, source, None) else {
                let msg = tc
                    .exception()
                    .and_then(|e| e.to_string(tc))
                    .map(|s| s.to_rust_string_lossy(tc))
                    .unwrap_or_else(|| "SyntaxError".to_string());
                self.watchdog_state.end_exec();
                return Err(EngineError::JsException(msg));
            };

            match script.run(tc) {
                Some(val) => {
                    tc.perform_microtask_checkpoint();
                    let out = val
                        .to_string(tc)
                        .map(|s| s.to_rust_string_lossy(tc))
                        .unwrap_or_default();
                    Ok(out)
                }
                None => {
                    if self.watchdog_state.was_heap_limit_hit() {
                        self.needs_rebuild = true;
                        Err(EngineError::OutOfMemory)
                    } else if self.watchdog_state.was_terminated() || tc.has_terminated() {
                        self.needs_rebuild = true;
                        Err(EngineError::Timeout(
                            self.limits.max_exec_duration.as_millis() as u64,
                        ))
                    } else {
                        let msg = tc
                            .exception()
                            .and_then(|e| e.to_string(tc))
                            .map(|s| s.to_rust_string_lossy(tc))
                            .unwrap_or_else(|| "Uncaught exception".to_string());
                        Err(EngineError::JsException(msg))
                    }
                }
            }
        };

        self.watchdog_state.end_exec();
        // SAFETY: Paired with `self.isolate.enter()` at the start of `eval`.
        unsafe { self.isolate.exit() };
        res
    }
}

impl Drop for IsolateSlot {
    fn drop(&mut self) {
        // SAFETY: `v8::OwnedIsolate::drop` expects the isolate to be entered so it can exit it.
        unsafe { self.isolate.enter() };
    }
}
