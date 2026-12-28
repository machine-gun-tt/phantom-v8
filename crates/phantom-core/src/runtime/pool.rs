//! Multi-worker-thread `RuntimePool` managing local `IsolateSlot`s and Watchdog.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::error::{EngineError, Result};
use crate::profile::DeviceProfile;
use crate::runtime::isolate_slot::IsolateSlot;
use crate::runtime::watchdog::WatchdogState;

/// A job dispatched to a worker thread's `IsolateSlot`.
struct EvalJob {
    code: String,
    profile: DeviceProfile,
    reply: oneshot::Sender<Result<String>>,
}

/// Thread-safe handle to the `RuntimePool`.
pub struct RuntimePool {
    tx: std::sync::mpsc::Sender<EvalJob>,
    shutdown: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    watchdog: Option<JoinHandle<()>>,
}

type WatchEntry = (Arc<WatchdogState>, v8::IsolateHandle, Duration);
type WatchList = Arc<std::sync::Mutex<Vec<WatchEntry>>>;

impl RuntimePool {
    /// Spawns `num_workers` worker threads, each owning `slots_per_worker` `IsolateSlot`s,
    /// plus a dedicated Watchdog monitor thread.
    pub fn new(num_workers: usize, slots_per_worker: usize) -> Result<Self> {
        let num_workers = num_workers.max(1);
        let slots_per_worker = slots_per_worker.max(1);
        let (tx, rx) = std::sync::mpsc::channel::<EvalJob>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        let shutdown = Arc::new(AtomicBool::new(false));

        let watch_list: WatchList =
            Arc::new(std::sync::Mutex::new(Vec::new()));

        let mut workers = Vec::with_capacity(num_workers);
        for worker_id in 0..num_workers {
            let rx = Arc::clone(&rx);
            let shutdown = Arc::clone(&shutdown);
            let watch_list = Arc::clone(&watch_list);

            let handle = thread::Builder::new()
                .name(format!("phantom-v8-worker-{worker_id}"))
                .spawn(move || {
                    let default_profile = DeviceProfile::default();
                    let mut slots: Vec<IsolateSlot> = Vec::with_capacity(slots_per_worker);
                    for _ in 0..slots_per_worker {
                        if let Ok(slot) = IsolateSlot::new(&default_profile) {
                            if let Ok(mut wl) = watch_list.lock() {
                                wl.push((
                                    slot.watchdog_state(),
                                    slot.isolate_handle(),
                                    default_profile.limits.max_exec_duration,
                                ));
                            }
                            slots.push(slot);
                        }
                    }

                    let mut next_slot = 0usize;
                    while !shutdown.load(Ordering::Acquire) {
                        let job = {
                            let Ok(guard) = rx.lock() else {
                                break;
                            };
                            guard.recv_timeout(Duration::from_millis(20))
                        };

                        let Ok(job) = job else {
                            continue;
                        };

                        if slots.is_empty() {
                            let _ = job.reply.send(Err(EngineError::Internal(
                                "No isolate slots available".into(),
                            )));
                            continue;
                        }

                        let idx = next_slot % slots.len();
                        next_slot = next_slot.wrapping_add(1);

                        let res = slots[idx].eval(&job.code, &job.profile);
                        if slots[idx].needs_rebuild() {
                            if let Ok(new_slot) = IsolateSlot::new(&job.profile) {
                                if let Ok(mut wl) = watch_list.lock() {
                                    wl.push((
                                        new_slot.watchdog_state(),
                                        new_slot.isolate_handle(),
                                        job.profile.limits.max_exec_duration,
                                    ));
                                }
                                slots[idx] = new_slot;
                            }
                        }
                        let _ = job.reply.send(res);
                    }
                })
                .map_err(|e| EngineError::Internal(format!("Failed to spawn worker: {e}")))?;

            workers.push(handle);
        }

        let wd_shutdown = Arc::clone(&shutdown);
        let wd_list = Arc::clone(&watch_list);
        let watchdog = thread::Builder::new()
            .name("phantom-v8-watchdog".into())
            .spawn(move || {
                while !wd_shutdown.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(10));
                    if let Ok(list) = wd_list.lock() {
                        for (state, handle, limit) in list.iter() {
                            if !state.was_terminated() && state.active_elapsed() > *limit {
                                state.mark_terminated();
                                handle.terminate_execution();
                            }
                        }
                    }
                }
            })
            .ok();

        Ok(Self {
            tx,
            shutdown,
            workers,
            watchdog,
        })
    }

    /// Evaluates JavaScript asynchronously on the pool and awaits the result.
    pub async fn eval_async(&self, code: String, profile: DeviceProfile) -> Result<String> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(EvalJob {
                code,
                profile,
                reply: reply_tx,
            })
            .map_err(|_| EngineError::Cancelled)?;

        reply_rx.await.map_err(|_| EngineError::Cancelled)?
    }
}

impl Drop for RuntimePool {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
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
    use crate::profile::{OsKind, SecurityLimits};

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

                const chain =
                    Object.getPrototypeOf(Window.prototype) === WindowProperties.prototype &&
                    Object.getPrototypeOf(WindowProperties.prototype) === EventTarget.prototype;

                return JSON.stringify({ own, getterName, getterProto: String(getterProto), ctorErr, invErr, chain });
            })()
        "#;

        let out = pool.eval_async(js.to_string(), profile).await.unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["own"], false);
        assert_eq!(v["getterName"], "get userAgent");
        assert_eq!(v["getterProto"], "undefined");
        assert_eq!(v["ctorErr"], "Illegal constructor");
        assert_eq!(v["invErr"], "Illegal invocation");
        assert_eq!(v["chain"], true);
    }

    #[tokio::test]
    async fn test_m1_infinite_loop_killed_without_harming_sibling_slot() {
        let pool = RuntimePool::new(1, 2).unwrap();
        let mut profile = DeviceProfile::default();
        profile.limits.max_exec_duration = Duration::from_millis(100);

        let err = pool
            .eval_async("while(true){}".to_string(), profile.clone())
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::Timeout(_)), "got: {err:?}");

        // Sibling slot on the same worker thread must still work
        let ok = pool.eval_async("40 + 2".to_string(), profile).await.unwrap();
        assert_eq!(ok, "42");
    }

    #[tokio::test]
    async fn test_m1_heap_limit_escape_hatch_and_rebuild() {
        let pool = RuntimePool::new(1, 1).unwrap();
        let mut profile = DeviceProfile::default();
        profile.limits = SecurityLimits {
            max_heap_bytes: 16 * 1024 * 1024,
            heap_escape_hatch_bytes: 32 * 1024 * 1024,
            ..SecurityLimits::default()
        };

        let oom_js = "const a = []; while(true) { a.push(new Array(10000).fill('x')); }";
        let err = pool
            .eval_async(oom_js.to_string(), profile.clone())
            .await
            .unwrap_err();
        assert!(
            matches!(err, EngineError::OutOfMemory | EngineError::Timeout(_)),
            "expected OOM or Timeout, got: {err:?}"
        );

        // Slot must have been rebuilt and be healthy
        let ok = pool.eval_async("'healthy'".to_string(), profile).await.unwrap();
        assert_eq!(ok, "healthy");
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
