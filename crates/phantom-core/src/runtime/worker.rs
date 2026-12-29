//! Controlled `Web Worker` runtime (`max_workers_per_session = 4`),
//! governed by `CancellationToken`, with dedicated `OwnedIsolate` and WASM support.

use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use tokio_util::sync::CancellationToken;

use crate::error::{EngineError, Result};
use crate::limits::SecurityLimits;
use crate::runtime::allocator::{ensure_v8_initialized, new_bounded_allocator, BoundedArrayBufferState};

/// Handle to a running `Web Worker` thread.
pub struct WorkerHandle {
    cancel: CancellationToken,
    in_tx: Option<Sender<String>>,
    out_rx: Receiver<String>,
    thread: Option<JoinHandle<()>>,
}

impl WorkerHandle {
    /// Spawns a dedicated `Web Worker` thread executing `script_source` (supporting `WebAssembly`).
    pub fn spawn(script_source: String, limits: SecurityLimits) -> Result<Self> {
        let cancel = CancellationToken::new();
        let child_cancel = cancel.clone();
        let (in_tx, in_rx) = crossbeam_channel::unbounded::<String>();
        let (out_tx, out_rx) = crossbeam_channel::unbounded::<String>();

        let handle = thread::Builder::new()
            .name("phantom-v8-webworker".into())
            .spawn(move || {
                ensure_v8_initialized();
                let ab_state = BoundedArrayBufferState::new(limits.max_array_buffer_bytes);
                let params = v8::Isolate::create_params()
                    .array_buffer_allocator(new_bounded_allocator(ab_state))
                    .heap_limits(0, limits.max_heap_bytes());
                let mut isolate = v8::Isolate::new(params);
                let isolate_handle = isolate.thread_safe_handle();

                // Cancellation watchdog for this worker
                let cancel_watch = child_cancel.clone();
                let wd = thread::spawn(move || {
                    while !cancel_watch.is_cancelled() {
                        thread::sleep(Duration::from_millis(10));
                    }
                    isolate_handle.terminate_execution();
                });

                {
                    let hs = &mut v8::HandleScope::new(&mut isolate);
                    let ctx = v8::Context::new(hs, Default::default());
                    let scope = &mut v8::ContextScope::new(hs, ctx);
                    let global = ctx.global(scope);

                    // Install `postMessage` & `self`
                    let tx_box = Box::into_raw(Box::new(out_tx));
                    let ext = v8::External::new(scope, tx_box as *mut std::ffi::c_void);
                    if let (Some(k), Some(post_fn)) = (
                        v8::String::new(scope, "postMessage"),
                        v8::Function::builder(worker_post_message)
                            .data(ext.into())
                            .build(scope),
                    ) {
                        let _ = global.set(scope, k.into(), post_fn.into());
                    }
                    if let Some(k) = v8::String::new(scope, "self") {
                        let _ = global.set(scope, k.into(), global.into());
                    }

                    if let Some(code_str) = v8::String::new(scope, &script_source) {
                        let tc = &mut v8::TryCatch::new(scope);
                        if let Some(script) = v8::Script::compile(tc, code_str, None) {
                            let _ = script.run(tc);
                        }
                        tc.perform_microtask_checkpoint();
                    }

                    while !child_cancel.is_cancelled() {
                        match in_rx.recv_timeout(Duration::from_millis(10)) {
                            Ok(msg) => {
                                if let Some(k) = v8::String::new(scope, "onmessage") {
                                    if let Some(cb_val) = global.get(scope, k.into()) {
                                        if let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) {
                                            let ev = v8::Object::new(scope);
                                            if let (Some(dk), Some(dv)) = (
                                                v8::String::new(scope, "data"),
                                                v8::String::new(scope, &msg),
                                            ) {
                                                let _ = ev.set(scope, dk.into(), dv.into());
                                            }
                                            let _ = cb_fn.call(scope, global.into(), &[ev.into()]);
                                        }
                                    }
                                }
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }

                    // SAFETY: `tx_box` was created via `Box::into_raw` on this thread and outlives V8 calls.
                    unsafe {
                        drop(Box::from_raw(tx_box));
                    }
                }

                child_cancel.cancel();
                let _ = wd.join();
            })
            .map_err(|e| EngineError::Internal(format!("Failed to spawn Web Worker: {e}")))?;

        Ok(Self {
            cancel,
            in_tx: Some(in_tx),
            out_rx,
            thread: Some(handle),
        })
    }

    /// Sends a message string to the worker's `onmessage` handler.
    pub fn post_message(&self, msg: String) -> Result<()> {
        let Some(tx) = &self.in_tx else {
            return Err(EngineError::SessionClosed);
        };
        tx.send(msg).map_err(|_| EngineError::SessionClosed)
    }

    /// Polls all queued messages emitted by the worker via `postMessage`.
    pub fn drain_messages(&self) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(m) = self.out_rx.try_recv() {
            out.push(m);
        }
        out
    }

    /// Receives one message with a timeout.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<String> {
        self.out_rx.recv_timeout(timeout).ok()
    }

    /// Cancels and terminates the worker cleanly.
    pub fn terminate(&mut self) {
        self.cancel.cancel();
        self.in_tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn worker_post_message(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let ext = match v8::Local::<v8::External>::try_from(args.data()) {
        Ok(e) => e,
        Err(_) => return,
    };
    let ptr = ext.value() as *const Sender<String>;
    if ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` points to `Sender<String>` kept alive until the worker scope exits.
    let tx = unsafe { &*ptr };
    let msg = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let _ = tx.send(msg);
}

/// Per-session bounded Web Worker registry (`max_workers_per_session = 4`).
pub struct WorkerManager {
    workers: Vec<WorkerHandle>,
    max_workers: usize,
}

impl WorkerManager {
    pub fn new(max_workers: usize) -> Self {
        Self {
            workers: Vec::new(),
            max_workers: max_workers.max(1),
        }
    }

    pub fn spawn_worker(&mut self, script_source: String, limits: SecurityLimits) -> Result<usize> {
        if self.workers.len() >= self.max_workers {
            return Err(EngineError::InvalidArgument(format!(
                "Worker limit exceeded (max {})",
                self.max_workers
            )));
        }
        let handle = WorkerHandle::spawn(script_source, limits)?;
        let idx = self.workers.len();
        self.workers.push(handle);
        Ok(idx)
    }

    pub fn get(&self, idx: usize) -> Option<&WorkerHandle> {
        self.workers.get(idx)
    }

    pub fn get_mut(&mut self, idx: usize) -> Option<&mut WorkerHandle> {
        self.workers.get_mut(idx)
    }
}
