//! Per-worker-thread `OwnedIsolate` slot with RAII `IsolateEnterGuard`,
//! safe drop ordering, pre-baked V8 Snapshot loading, and `O(1)` profile switching.

use std::ffi::c_void;
use std::sync::Arc;

use crate::error::{EngineError, Result};
use crate::limits::SecurityLimits;
use crate::profile::DeviceProfile;
use crate::runtime::allocator::{
    ensure_v8_initialized, new_bounded_allocator, BoundedArrayBufferState,
};
use crate::runtime::snapshot::get_os_snapshot;
use crate::runtime::trampoline::EXTERNAL_REFERENCES;
use crate::runtime::watchdog::{near_heap_limit_callback, HeapLimitContext, WatchdogState};
use crate::runtime::webidl::{attach_webidl_context_instances, SessionState};

/// RAII guard that enters a `v8::OwnedIsolate` on creation and exits it on drop,
/// guaranteeing balanced enter/exit across all early-return `Err(...)` branches.
struct IsolateEnterGuard<'a>(&'a mut v8::OwnedIsolate);

impl<'a> IsolateEnterGuard<'a> {
    fn new(isolate: &'a mut v8::OwnedIsolate) -> Self {
        // SAFETY: The slot's isolate is exited whenever it is idle in the worker pool.
        unsafe { isolate.enter() };
        Self(isolate)
    }
}

impl Drop for IsolateEnterGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: Paired with `isolate.enter()` in `IsolateEnterGuard::new`.
        unsafe { self.0.exit() };
    }
}

/// A single V8 `OwnedIsolate` slot living on a dedicated worker thread.
///
/// Field drop order is strictly:
/// 1. `persistent_context` (`v8::Global`) — dropped before `isolate` while entered.
/// 2. `isolate` (`v8::OwnedIsolate`) — destroyed after `remove_near_heap_limit_callback`.
/// 3. `_heap_ctx` (`Box<HeapLimitContext>`) — outlives `isolate`.
pub struct IsolateSlot {
    persistent_context: Option<v8::Global<v8::Context>>,
    isolate: v8::OwnedIsolate,
    watchdog_state: Arc<WatchdogState>,
    ab_state: Arc<BoundedArrayBufferState>,
    heap_ctx_ptr: *mut HeapLimitContext,
    _heap_ctx: Box<HeapLimitContext>,
    limits: SecurityLimits,
    needs_rebuild: bool,
}

// SAFETY: `IsolateSlot` is created, used, and dropped exclusively on a single worker thread.
// `heap_ctx_ptr` points to `_heap_ctx` owned by the same struct and is only dereferenced
// by V8 on that worker thread while `isolate` is alive.
unsafe impl Send for IsolateSlot {}

impl IsolateSlot {
    /// Creates a new `IsolateSlot` initialized from the pre-baked OS Snapshot.
    pub fn new(profile: &DeviceProfile) -> Result<Self> {
        ensure_v8_initialized();

        let limits = profile.limits;
        let ab_state = BoundedArrayBufferState::new(limits.max_array_buffer_bytes);
        let snapshot_bytes = get_os_snapshot(profile.os)?;

        let create_params = v8::Isolate::create_params()
            .snapshot_blob(snapshot_bytes)
            .external_references(&***EXTERNAL_REFERENCES)
            .array_buffer_allocator(new_bounded_allocator(Arc::clone(&ab_state)))
            .heap_limits(0, limits.max_heap_bytes());

        let mut isolate = v8::Isolate::new(create_params);
        let watchdog_state = WatchdogState::new();
        let isolate_handle = isolate.thread_safe_handle();

        let mut heap_ctx = Box::new(HeapLimitContext {
            escape_hatch_bytes: limits.heap_escape_hatch_bytes(),
            state: Arc::clone(&watchdog_state),
            isolate_handle,
        });
        let heap_ctx_ptr: *mut HeapLimitContext = &mut *heap_ctx;
        isolate.add_near_heap_limit_callback(
            near_heap_limit_callback,
            heap_ctx_ptr as *mut c_void,
        );
        isolate.set_host_import_module_dynamically_callback(
            crate::runtime::blob::host_import_module_dynamically,
        );

        let mut session_state = SessionState::new(Arc::new(profile.clone()));
        session_state.watchdog_state = Some(Arc::clone(&watchdog_state));
        isolate.set_slot(session_state);

        // SAFETY: `v8::Isolate::new` enters the isolate on this thread; exit it so
        // multiple slots on the same worker thread can be entered/dropped in any order.
        unsafe { isolate.exit() };

        Ok(Self {
            persistent_context: None,
            isolate,
            watchdog_state,
            ab_state,
            heap_ctx_ptr,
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

    /// Returns the `SecurityLimits` this isolate was configured with.
    pub fn limits(&self) -> SecurityLimits {
        self.limits
    }

    /// Returns `true` if this slot hit a fatal limit and must be rebuilt.
    pub fn needs_rebuild(&self) -> bool {
        self.needs_rebuild
    }

    /// Evaluates JavaScript in a fresh, isolated `v8::Context` created from the pre-baked
    /// Snapshot, returning `(output, TargetManifest)` and notifying `canary` if provided.
    pub fn eval_stateless_with_manifest(
        &mut self,
        code: &str,
        profile: &Arc<DeviceProfile>,
        canary: Option<&crate::runtime::canary::SharedCanary>,
    ) -> Result<(String, crate::runtime::canary::TargetManifest)> {
        self.ab_state
            .set_limit_bytes(profile.limits.max_array_buffer_bytes);
        self.limits = profile.limits;

        let guard = IsolateEnterGuard::new(&mut self.isolate);
        let mut st = SessionState::new(Arc::clone(profile));
        st.watchdog_state = Some(Arc::clone(&self.watchdog_state));
        st.canary = canary.cloned();
        guard.0.set_slot(st);
        self.watchdog_state
            .begin_exec(profile.limits.max_exec_duration());

        let res = {
            let handle_scope = &mut v8::HandleScope::new(&mut *guard.0);
            let ctx = v8::Context::new(handle_scope, Default::default());
            let scope: &mut v8::HandleScope = &mut v8::ContextScope::new(handle_scope, ctx);
            attach_webidl_context_instances(scope);
            let tc = &mut v8::TryCatch::new(scope);

            eval_in_try_catch(
                tc,
                code,
                &self.watchdog_state,
                &self.limits,
                &mut self.needs_rebuild,
            )
        };

        self.watchdog_state.end_exec();
        let manifest = guard
            .0
            .get_slot::<SessionState>()
            .map(|s| {
                if let Some(c) = canary {
                    c.check_and_notify(&s.touch_bits, &s.missing_apis);
                }
                crate::runtime::canary::TargetManifest::from_session(
                    profile.os,
                    profile.user_agent.clone(),
                    &s.touch_bits,
                    s.missing_apis.clone(),
                )
            })
            .unwrap_or_else(|| {
                crate::runtime::canary::TargetManifest::from_session(
                    profile.os,
                    profile.user_agent.clone(),
                    &crate::runtime::trampoline::TouchBitmap::default(),
                    Vec::new(),
                )
            });
        drop(guard);
        res.map(|out| (out, manifest))
    }

    /// Evaluates JavaScript in a fresh, isolated `v8::Context` created from the pre-baked
    /// Snapshot, ensuring zero cross-request state or prototype pollution.
    pub fn eval_stateless(&mut self, code: &str, profile: &Arc<DeviceProfile>) -> Result<String> {
        self.eval_stateless_with_manifest(code, profile, None)
            .map(|(out, _)| out)
    }

    /// Loads HTML using `StreamingHtmlParser`, pausing on each `<script>` to execute it
    /// in V8 (`document.readyState === "loading"`, `document.currentScript` set, `document.write`
    /// supported), and finally evaluates `after_js` (if provided) once `readyState === "complete"`.
    pub fn load_html_stateless(
        &mut self,
        html: &str,
        after_js: Option<&str>,
        profile: &Arc<DeviceProfile>,
    ) -> Result<String> {
        self.ab_state
            .set_limit_bytes(profile.limits.max_array_buffer_bytes);
        self.limits = profile.limits;

        let guard = IsolateEnterGuard::new(&mut self.isolate);
        guard.0.set_slot(SessionState::new(Arc::clone(profile)));
        self.watchdog_state
            .begin_exec(profile.limits.max_exec_duration());

        let res = {
            let handle_scope = &mut v8::HandleScope::new(&mut *guard.0);
            let ctx = v8::Context::new(handle_scope, Default::default());
            let scope: &mut v8::HandleScope = &mut v8::ContextScope::new(handle_scope, ctx);
            attach_webidl_context_instances(scope);

            let parser = crate::dom::parser::StreamingHtmlParser::new(html);
            let mut last_out = String::new();
            let mut exec_err: Option<EngineError> = None;
            let mut defer_scripts: Vec<(Option<String>, String)> = Vec::new();

            while let crate::dom::parser::ParseStep::Script(script_node) = parser.step() {
                let mut arena = parser.take_arena();
                let src_attr = arena.get_attribute(script_node, "src").map(|s| s.to_string());
                let is_defer = arena.get_attribute(script_node, "defer").is_some();
                let inline_text = arena.text_content(script_node);
                if is_defer {
                    defer_scripts.push((src_attr, inline_text));
                    parser.put_arena(arena);
                    continue;
                }

                let script_text = if let Some(src) = src_attr {
                    fetch_external_script(scope, &src).unwrap_or(inline_text)
                } else {
                    inline_text
                };

                arena.current_script = Some(script_node);
                let prev = crate::runtime::v8_dom::swap_dom_arena(scope, arena);

                {
                    let tc = &mut v8::TryCatch::new(scope);
                    match eval_in_try_catch(
                        tc,
                        &script_text,
                        &self.watchdog_state,
                        &self.limits,
                        &mut self.needs_rebuild,
                    ) {
                        Ok(out) => last_out = out,
                        Err(e) => {
                            exec_err = Some(e);
                        }
                    }
                }

                for chunk in crate::runtime::v8_dom::take_pending_writes(scope) {
                    parser.document_write(&chunk);
                }

                let mut arena = crate::runtime::v8_dom::swap_dom_arena(scope, prev);
                arena.current_script = None;
                parser.put_arena(arena);

                if exec_err.is_some() {
                    break;
                }
            }

            if let Some(err) = exec_err {
                Err(err)
            } else {
                let mut final_arena = parser.into_arena();
                final_arena.ready_state = "interactive".to_string();
                let _ = crate::runtime::v8_dom::swap_dom_arena(scope, final_arena);

                // Execute deferred scripts in document order
                for (src_opt, inline) in defer_scripts {
                    let code = if let Some(src) = src_opt {
                        fetch_external_script(scope, &src).unwrap_or(inline)
                    } else {
                        inline
                    };
                    let tc = &mut v8::TryCatch::new(scope);
                    if let Err(e) = eval_in_try_catch(
                        tc,
                        &code,
                        &self.watchdog_state,
                        &self.limits,
                        &mut self.needs_rebuild,
                    ) {
                        exec_err = Some(e);
                        break;
                    }
                }

                if let Some(err) = exec_err {
                    Err(err)
                } else {
                    let global = ctx.global(scope);
                    if let Some(dk) = v8::String::new(scope, "document") {
                        if let Some(dv) = global.get(scope, dk.into()) {
                            if let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(dv) {
                                crate::runtime::v8_m4::dispatch_lifecycle_event(
                                    scope,
                                    doc_obj,
                                    "DOMContentLoaded",
                                );
                            }
                        }
                    }
                    if let Some(st) = scope.get_slot_mut::<SessionState>() {
                        st.dom.ready_state = "complete".to_string();
                    }
                    crate::runtime::v8_m4::dispatch_lifecycle_event(scope, global, "load");
                    crate::runtime::v8_m4::dispatch_lifecycle_event(scope, global, "pageshow");

                    if let Some(js) = after_js {
                        let tc = &mut v8::TryCatch::new(scope);
                        eval_in_try_catch(
                            tc,
                            js,
                            &self.watchdog_state,
                            &self.limits,
                            &mut self.needs_rebuild,
                        )
                    } else {
                        Ok(last_out)
                    }
                }
            }
        };

        self.watchdog_state.end_exec();
        drop(guard);
        res
    }
}

fn eval_in_try_catch(
    tc: &mut v8::TryCatch<v8::HandleScope>,
    code: &str,
    watchdog_state: &WatchdogState,
    limits: &SecurityLimits,
    needs_rebuild: &mut bool,
) -> Result<String> {
    let Some(source) = v8::String::new(tc, code) else {
        return Err(EngineError::JsException(
            "Failed to allocate script string".into(),
        ));
    };

    let Some(script) = v8::Script::compile(tc, source, None) else {
        let msg = tc
            .exception()
            .and_then(|e| e.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "SyntaxError".to_string());
        return Err(EngineError::JsException(msg));
    };

    match script.run(tc) {
        Some(val) => {
            tc.perform_microtask_checkpoint();
            let final_val = if let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) {
                match promise.state() {
                    v8::PromiseState::Fulfilled => promise.result(tc),
                    v8::PromiseState::Rejected => {
                        let msg = promise
                            .result(tc)
                            .to_string(tc)
                            .map(|s| s.to_rust_string_lossy(tc))
                            .unwrap_or_else(|| "Unhandled Promise rejection".to_string());
                        return Err(EngineError::JsException(msg));
                    }
                    v8::PromiseState::Pending => val,
                }
            } else {
                val
            };
            let out = final_val
                .to_string(tc)
                .map(|s| s.to_rust_string_lossy(tc))
                .unwrap_or_default();
            Ok(out)
        }
        None => {
            if watchdog_state.was_heap_limit_hit() {
                *needs_rebuild = true;
                Err(EngineError::OutOfMemory)
            } else if watchdog_state.was_terminated() || tc.has_terminated() {
                *needs_rebuild = true;
                Err(EngineError::Timeout(limits.max_script_cpu_ms))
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
}

impl Drop for IsolateSlot {
    fn drop(&mut self) {
        // SAFETY: `v8::OwnedIsolate::drop` expects the isolate to be entered so it can exit it.
        // Drop `persistent_context` and remove the near-heap-limit callback before `OwnedIsolate` drops.
        unsafe { self.isolate.enter() };
        self.persistent_context.take();
        self.isolate
            .remove_near_heap_limit_callback(near_heap_limit_callback, self.heap_ctx_ptr as usize);
    }
}

fn fetch_external_script(scope: &mut v8::HandleScope, src: &str) -> Option<String> {
    let (transport, base_url, ua) = scope.get_slot::<SessionState>().map(|s| {
        (
            Arc::clone(&s.transport),
            s.current_url.clone(),
            s.profile.user_agent.clone(),
        )
    })?;
    let resolved = url::Url::parse(&base_url)
        .ok()
        .and_then(|b| b.join(src).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| src.to_string());
    let req = crate::net::NetRequest {
        method: "GET".to_string(),
        url: resolved,
        headers: vec![
            ("User-Agent".to_string(), ua),
            ("Sec-Fetch-Dest".to_string(), "script".to_string()),
        ],
        body: None,
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let resp = rt.block_on(transport.send(req, cancel)).ok()?;
    Some(String::from_utf8_lossy(&resp.body).into_owned())
}
