//! Multi-worker-thread `RuntimePool` managing local `IsolateSlot`s,
//! `crossbeam_channel` work-stealing dispatch, and fixed-slot Watchdog.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::error::{EngineError, Result};
use crate::profile::DeviceProfile;
use crate::runtime::canary::{SharedCanary, TargetManifest};
use crate::runtime::isolate_slot::IsolateSlot;
use crate::runtime::watchdog::WatchdogState;

/// A job dispatched to a worker thread's `IsolateSlot`.
struct EvalJob {
    html: Option<String>,
    code: Option<String>,
    profile: Arc<DeviceProfile>,
    reply: oneshot::Sender<Result<(String, Option<TargetManifest>)>>,
    want_manifest: bool,
}

type WatchEntry = (Arc<WatchdogState>, v8::IsolateHandle);
type WatchTable = Arc<Mutex<Vec<Option<WatchEntry>>>>;

/// Thread-safe handle to the `RuntimePool`.
pub struct RuntimePool {
    tx: Option<crossbeam_channel::Sender<EvalJob>>,
    shutdown: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    watchdog: Option<JoinHandle<()>>,
    canary: Arc<Mutex<Option<SharedCanary>>>,
    #[cfg(test)]
    watch_table: WatchTable,
}

impl RuntimePool {
    /// Spawns `num_workers` worker threads, each owning `slots_per_worker` `IsolateSlot`s,
    /// plus a dedicated Watchdog monitor thread.
    pub fn new(num_workers: usize, slots_per_worker: usize) -> Result<Self> {
        let num_workers = num_workers.max(1);
        let slots_per_worker = slots_per_worker.max(1);
        let (tx, rx) = crossbeam_channel::unbounded::<EvalJob>();
        let shutdown = Arc::new(AtomicBool::new(false));

        let total_slots = num_workers * slots_per_worker;
        let watch_table: WatchTable = Arc::new(Mutex::new(vec![None; total_slots]));
        let canary_slot: Arc<Mutex<Option<SharedCanary>>> = Arc::new(Mutex::new(None));

        let mut workers = Vec::with_capacity(num_workers);
        for worker_id in 0..num_workers {
            let rx = rx.clone();
            let watch_table = Arc::clone(&watch_table);
            let canary_ref = Arc::clone(&canary_slot);

            let handle = thread::Builder::new()
                .name(format!("phantom-v8-worker-{worker_id}"))
                .spawn(move || {
                    let default_profile = DeviceProfile::default();
                    let mut slots: Vec<Option<IsolateSlot>> = Vec::with_capacity(slots_per_worker);
                    for local_idx in 0..slots_per_worker {
                        let global_idx = worker_id * slots_per_worker + local_idx;
                        match IsolateSlot::new(&default_profile) {
                            Ok(slot) => {
                                if let Ok(mut wt) = watch_table.lock() {
                                    wt[global_idx] =
                                        Some((slot.watchdog_state(), slot.isolate_handle()));
                                }
                                slots.push(Some(slot));
                            }
                            Err(_) => slots.push(None),
                        }
                    }

                    let mut next_slot = 0usize;
                    while let Ok(job) = rx.recv() {
                        let local_idx = next_slot % slots_per_worker;
                        next_slot = next_slot.wrapping_add(1);
                        let global_idx = worker_id * slots_per_worker + local_idx;

                        let need_recreate = match &slots[local_idx] {
                            Some(s) => {
                                s.limits().max_heap_size_mib != job.profile.limits.max_heap_size_mib
                                    || s.limits().heap_escape_hatch_mib
                                        != job.profile.limits.heap_escape_hatch_mib
                            }
                            None => true,
                        };

                        if need_recreate {
                            slots[local_idx] = None;
                            if let Ok(new_slot) = IsolateSlot::new(&job.profile) {
                                if let Ok(mut wt) = watch_table.lock() {
                                    wt[global_idx] =
                                        Some((new_slot.watchdog_state(), new_slot.isolate_handle()));
                                }
                                slots[local_idx] = Some(new_slot);
                            }
                        }

                        let Some(slot) = slots[local_idx].as_mut() else {
                            let _ = job.reply.send(Err(EngineError::Internal(
                                "No isolate slots available".into(),
                            )));
                            continue;
                        };

                        let canary_active = canary_ref.lock().ok().and_then(|g| g.clone());
                        let res = match (&job.html, &job.code) {
                            (Some(html), after) => slot
                                .load_html_stateless(html, after.as_deref(), &job.profile)
                                .map(|s| (s, None)),
                            (None, Some(code)) => {
                                if job.want_manifest || canary_active.is_some() {
                                    slot.eval_stateless_with_manifest(
                                        code,
                                        &job.profile,
                                        canary_active.as_ref(),
                                    )
                                    .map(|(s, m)| (s, Some(m)))
                                } else {
                                    slot.eval_stateless(code, &job.profile).map(|s| (s, None))
                                }
                            }
                            (None, None) => Ok((String::new(), None)),
                        };
                        if slot.needs_rebuild() {
                            slots[local_idx] = None;
                            if let Ok(new_slot) = IsolateSlot::new(&job.profile) {
                                if let Ok(mut wt) = watch_table.lock() {
                                    wt[global_idx] =
                                        Some((new_slot.watchdog_state(), new_slot.isolate_handle()));
                                }
                                slots[local_idx] = Some(new_slot);
                            } else if let Ok(mut wt) = watch_table.lock() {
                                wt[global_idx] = None;
                            }
                        }
                        let _ = job.reply.send(res);
                    }
                })
                .map_err(|e| EngineError::Internal(format!("Failed to spawn worker: {e}")))?;

            workers.push(handle);
        }

        let wd_shutdown = Arc::clone(&shutdown);
        let wd_table = Arc::clone(&watch_table);
        let watchdog = thread::Builder::new()
            .name("phantom-v8-watchdog".into())
            .spawn(move || {
                while !wd_shutdown.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(5));
                    if let Ok(table) = wd_table.lock() {
                        for entry in table.iter().flatten() {
                            let (state, handle) = entry;
                            if !state.was_terminated() && state.is_expired() {
                                state.mark_terminated();
                                handle.terminate_execution();
                            }
                        }
                    }
                }
            })
            .ok();

        Ok(Self {
            tx: Some(tx),
            shutdown,
            workers,
            watchdog,
            canary: canary_slot,
            #[cfg(test)]
            watch_table,
        })
    }

    /// Configures or clears the lock-free `CanaryMonitor` for drift detection.
    pub fn set_canary(&self, canary: Option<SharedCanary>) {
        if let Ok(mut guard) = self.canary.lock() {
            *guard = canary;
        }
    }

    /// Evaluates JavaScript asynchronously on the pool and awaits the result.
    pub async fn eval_async(&self, code: String, profile: DeviceProfile) -> Result<String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let Some(tx) = &self.tx else {
            return Err(EngineError::SessionClosed);
        };
        tx.send(EvalJob {
            html: None,
            code: Some(code),
            profile: Arc::new(profile),
            reply: reply_tx,
            want_manifest: false,
        })
        .map_err(|_| EngineError::Cancelled)?;

        reply_rx.await.map_err(|_| EngineError::Cancelled)?.map(|(s, _)| s)
    }

    /// Evaluates JavaScript in trace/manifest mode and returns `(result, TargetManifest)`.
    pub async fn eval_with_manifest(
        &self,
        code: String,
        mut profile: DeviceProfile,
    ) -> Result<(String, TargetManifest)> {
        profile.trace_mode = true;
        let (reply_tx, reply_rx) = oneshot::channel();
        let Some(tx) = &self.tx else {
            return Err(EngineError::SessionClosed);
        };
        tx.send(EvalJob {
            html: None,
            code: Some(code),
            profile: Arc::new(profile),
            reply: reply_tx,
            want_manifest: true,
        })
        .map_err(|_| EngineError::Cancelled)?;

        let (out, manifest_opt) = reply_rx.await.map_err(|_| EngineError::Cancelled)??;
        let manifest = manifest_opt.ok_or_else(|| {
            EngineError::Internal("Manifest missing from eval_with_manifest".into())
        })?;
        Ok((out, manifest))
    }

    /// Loads HTML with streaming `<script>` execution and optional trailing JS evaluation.
    pub async fn load_html_async(
        &self,
        html: String,
        after_js: Option<String>,
        profile: DeviceProfile,
    ) -> Result<String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let Some(tx) = &self.tx else {
            return Err(EngineError::SessionClosed);
        };
        tx.send(EvalJob {
            html: Some(html),
            code: after_js,
            profile: Arc::new(profile),
            reply: reply_tx,
            want_manifest: false,
        })
        .map_err(|_| EngineError::Cancelled)?;

        reply_rx.await.map_err(|_| EngineError::Cancelled)?.map(|(s, _)| s)
    }
}

impl Drop for RuntimePool {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // Drop sender immediately so all workers unblock from `rx.recv()` with zero delay.
        self.tx.take();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
        if let Some(wd) = self.watchdog.take() {
            let _ = wd.join();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    use crate::limits::SecurityLimits;
    use crate::profile::OsKind;

    #[tokio::test]
    async fn test_m1_webidl_compliance_matrix() {
        let pool = RuntimePool::new(1, 2).unwrap();
        let profile = DeviceProfile::default();

        let js = r#"
            (() => {
                const own = Object.hasOwn(navigator, 'userAgent');
                const desc = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent');
                const getterName = desc.get.name;
                const getterProto = desc.get.prototype;

                let ctorErr = '';
                try { new Navigator(); } catch (e) { ctorErr = e.message; }

                let invErr = '';
                try { desc.get.call({}); } catch (e) { invErr = e.message; }

                const wpHidden = typeof WindowProperties === 'undefined';
                const wpProto = Object.getPrototypeOf(Window.prototype);
                const chain =
                    wpProto !== null &&
                    wpProto[Symbol.toStringTag] === 'WindowProperties' &&
                    Object.getPrototypeOf(wpProto) === EventTarget.prototype;

                return JSON.stringify({ own, getterName, getterProto: String(getterProto), ctorErr, invErr, wpHidden, chain });
            })()
        "#;

        let out = pool.eval_async(js.to_string(), profile).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["own"], false);
        assert_eq!(v["getterName"], "get userAgent");
        assert_eq!(v["getterProto"], "undefined");
        assert_eq!(v["ctorErr"], "Illegal constructor");
        assert_eq!(v["invErr"], "Illegal invocation");
        assert_eq!(v["wpHidden"], true);
        assert_eq!(v["chain"], true);
    }

    #[tokio::test]
    async fn test_step2_consecutive_syntax_errors_do_not_corrupt_isolate_stack() {
        let pool = RuntimePool::new(1, 2).unwrap();
        let profile = DeviceProfile::default();

        for _ in 0..10 {
            let err = pool
                .eval_async("function ( { broken".to_string(), profile.clone())
                .await
                .unwrap_err();
            assert!(matches!(err, EngineError::JsException(_)), "got: {err:?}");
        }

        let ok = pool.eval_async("21 * 2".to_string(), profile).await.unwrap();
        assert_eq!(ok, "42");
    }

    #[tokio::test]
    async fn test_step2_infinite_loop_100ms_exact_timeout() {
        let pool = RuntimePool::new(1, 2).unwrap();
        let mut profile = DeviceProfile::default();
        profile.limits.max_script_cpu_ms = 100;

        let t0 = std::time::Instant::now();
        let err = pool
            .eval_async("while(true){}".to_string(), profile.clone())
            .await
            .unwrap_err();
        let elapsed = t0.elapsed();

        assert!(
            matches!(err, EngineError::Timeout(100)),
            "expected Timeout(100), got: {err:?}"
        );
        assert!(
            elapsed < Duration::from_millis(350),
            "watchdog took too long: {elapsed:?}"
        );

        let ok = pool.eval_async("40 + 2".to_string(), profile).await.unwrap();
        assert_eq!(ok, "42");
    }

    #[tokio::test]
    async fn test_step2_heap_limit_16mb_exact_oom_and_no_watchlist_bloat() {
        let pool = RuntimePool::new(1, 1).unwrap();
        let mut profile = DeviceProfile::default();
        profile.limits = SecurityLimits {
            max_heap_size_mib: 16,
            heap_escape_hatch_mib: 32,
            max_script_cpu_ms: 10_000,
            ..SecurityLimits::default()
        };

        let oom_js = "const a = []; while(true) { a.push(new Array(10000).fill('x')); }";
        let err = pool
            .eval_async(oom_js.to_string(), profile.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(err, EngineError::OutOfMemory),
            "expected exact OutOfMemory, got: {err:?}"
        );

        let table_len = pool.watch_table.lock().unwrap().len();
        assert_eq!(table_len, 1, "WatchTable must not bloat on slot rebuild");

        let ok = pool.eval_async("'healthy'".to_string(), profile).await.unwrap();
        assert_eq!(ok, "healthy");
    }

    #[tokio::test]
    async fn test_step2_stateless_cross_request_isolation() {
        let pool = RuntimePool::new(1, 1).unwrap();
        let profile = DeviceProfile::default();

        pool.eval_async(
            "window.__leak = 123; Array.prototype.evil = 1; 'ok'".to_string(),
            profile.clone(),
        )
        .await
        .unwrap();

        let check = pool
            .eval_async(
                "JSON.stringify({ leak: typeof window.__leak, evil: typeof [].evil })".to_string(),
                profile,
            )
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&check).unwrap();
        assert_eq!(v["leak"], "undefined");
        assert_eq!(v["evil"], "undefined");
    }

    #[tokio::test]
    async fn test_m1_dynamic_profile_switching() {
        let pool = RuntimePool::new(1, 1).unwrap();
        let mut p1 = DeviceProfile::default();
        p1.os = OsKind::MacOS;
        p1.platform = "MacIntel".to_string();

        let mut p2 = DeviceProfile::default();
        p2.os = OsKind::Linux;
        p2.platform = "Linux x86_64".to_string();

        assert_eq!(
            pool.eval_async("navigator.platform".to_string(), p1).await.unwrap(),
            "MacIntel"
        );
        assert_eq!(
            pool.eval_async("navigator.platform".to_string(), p2).await.unwrap(),
            "Linux x86_64"
        );
    }
}
