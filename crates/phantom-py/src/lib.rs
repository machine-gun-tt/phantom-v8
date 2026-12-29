use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::Receiver;
use phantom_core::dom::behavior::BehaviorSynthesizer;
use phantom_core::profile::{Archetype, DeviceProfile, OsKind, SeededMutator};
use phantom_core::runtime::canary::{CanaryAlert, CanaryMonitor};
use phantom_core::runtime::pool::RuntimePool;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;

fn build_profile(
    timezone: Option<String>,
    user_agent: Option<String>,
    timeout_ms: Option<u64>,
    trace_mode: bool,
) -> DeviceProfile {
    let mut profile = DeviceProfile::default();
    if let Some(tz) = timezone {
        profile.timezone = tz;
    }
    if let Some(ua) = user_agent {
        profile.user_agent = ua;
    }
    if let Some(ms) = timeout_ms {
        profile.limits.max_script_cpu_ms = ms;
    }
    profile.trace_mode = trace_mode;
    if profile.user_agent.contains("Mac") {
        profile.os = OsKind::MacOS;
        profile.platform = OsKind::MacOS.default_platform().to_string();
    } else if profile.user_agent.contains("Linux") {
        profile.os = OsKind::Linux;
        profile.platform = OsKind::Linux.default_platform().to_string();
    }
    profile
}

fn block_on_with_signals<T, F>(py: Python<'_>, fut: F) -> PyResult<T>
where
    T: Send,
    F: std::future::Future<Output = phantom_core::error::Result<T>> + Send,
{
    let rt = pyo3_async_runtimes::tokio::get_runtime();
    let mut pinned = Box::pin(fut);
    loop {
        let step = py.allow_threads(|| {
            rt.block_on(async {
                tokio::time::timeout(Duration::from_millis(50), pinned.as_mut()).await
            })
        });
        match step {
            Ok(res) => return res.map_err(|e| PyRuntimeError::new_err(e.to_string())),
            Err(_) => py.check_signals()?,
        }
    }
}

/// Python-facing `PhantomEngine` wrapping `RuntimePool`.
#[pyclass]
pub struct PhantomEngine {
    pool: Arc<RuntimePool>,
    canary_rx: Mutex<Option<Receiver<CanaryAlert>>>,
}

#[pymethods]
impl PhantomEngine {
    #[new]
    #[pyo3(signature = (workers=2, slots_per_worker=4))]
    fn new(workers: usize, slots_per_worker: usize) -> PyResult<Self> {
        let pool = RuntimePool::new(workers, slots_per_worker)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok(Self {
            pool: Arc::new(pool),
            canary_rx: Mutex::new(None),
        })
    }

    /// Evaluates JavaScript synchronously, releasing the GIL and checking Python signals.
    #[pyo3(signature = (code, timezone=None, user_agent=None, timeout_ms=None))]
    fn eval_sync(
        &self,
        py: Python<'_>,
        code: String,
        timezone: Option<String>,
        user_agent: Option<String>,
        timeout_ms: Option<u64>,
    ) -> PyResult<String> {
        let pool = Arc::clone(&self.pool);
        let profile = build_profile(timezone, user_agent, timeout_ms, false);
        block_on_with_signals(py, async move { pool.eval_async(code, profile).await })
    }

    /// Evaluates JavaScript asynchronously, returning a Python `asyncio` awaitable.
    #[pyo3(signature = (code, timezone=None, user_agent=None, timeout_ms=None))]
    fn eval_async<'py>(
        &self,
        py: Python<'py>,
        code: String,
        timezone: Option<String>,
        user_agent: Option<String>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let pool = Arc::clone(&self.pool);
        let profile = build_profile(timezone, user_agent, timeout_ms, false);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            pool.eval_async(code, profile)
                .await
                .map_err(|e| PyRuntimeError::new_err(e.to_string()))
        })
    }

    /// Evaluates JavaScript in `mode="trace"` and returns `(output, manifest_json)`.
    #[pyo3(signature = (code, timezone=None, user_agent=None, timeout_ms=None))]
    fn eval_with_manifest_sync(
        &self,
        py: Python<'_>,
        code: String,
        timezone: Option<String>,
        user_agent: Option<String>,
        timeout_ms: Option<u64>,
    ) -> PyResult<(String, String)> {
        let pool = Arc::clone(&self.pool);
        let profile = build_profile(timezone, user_agent, timeout_ms, true);
        let (out, manifest) =
            block_on_with_signals(py, async move { pool.eval_with_manifest(code, profile).await })?;
        let json = serde_json::to_string(&manifest)
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok((out, json))
    }

    /// Enables lock-free 256-byte Canary drift detection from a `TargetManifest` JSON string.
    fn enable_canary_from_manifest(&self, manifest_json: String) -> PyResult<()> {
        let manifest: phantom_core::runtime::canary::TargetManifest =
            serde_json::from_str(&manifest_json)
                .map_err(|e| PyRuntimeError::new_err(format!("Invalid manifest JSON: {e}")))?;
        let (monitor, rx) = CanaryMonitor::new(manifest.bitmap_words, 256);
        self.pool.set_canary(Some(Arc::new(monitor)));
        if let Ok(mut guard) = self.canary_rx.lock() {
            *guard = Some(rx);
        }
        Ok(())
    }

    /// Non-blocking poll of queued Canary drift alerts as JSON strings.
    fn poll_canary_alerts(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(guard) = self.canary_rx.lock() {
            if let Some(rx) = guard.as_ref() {
                while let Ok(alert) = rx.try_recv() {
                    if let Ok(s) = serde_json::to_string(&alert) {
                        out.push(s);
                    }
                }
            }
        }
        out
    }

    /// Loads HTML with streaming `<script>` execution synchronously.
    #[pyo3(signature = (html, after_js=None, timezone=None, user_agent=None, timeout_ms=None))]
    fn load_html_sync(
        &self,
        py: Python<'_>,
        html: String,
        after_js: Option<String>,
        timezone: Option<String>,
        user_agent: Option<String>,
        timeout_ms: Option<u64>,
    ) -> PyResult<String> {
        let pool = Arc::clone(&self.pool);
        let profile = build_profile(timezone, user_agent, timeout_ms, false);
        block_on_with_signals(py, async move {
            pool.load_html_async(html, after_js, profile).await
        })
    }

    /// Loads HTML with streaming `<script>` execution asynchronously.
    #[pyo3(signature = (html, after_js=None, timezone=None, user_agent=None, timeout_ms=None))]
    fn load_html_async<'py>(
        &self,
        py: Python<'py>,
        html: String,
        after_js: Option<String>,
        timezone: Option<String>,
        user_agent: Option<String>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let pool = Arc::clone(&self.pool);
        let profile = build_profile(timezone, user_agent, timeout_ms, false);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            pool.load_html_async(html, after_js, profile)
                .await
                .map_err(|e| PyRuntimeError::new_err(e.to_string()))
        })
    }
}

/// Synthesizes a Minimum-Jerk human drag trajectory as JSON (`isTrusted: true` events).
#[pyfunction]
#[pyo3(signature = (start_x, start_y, end_x, end_y, steps=16, duration_ms=320.0, seed=42))]
fn synthesize_drag_json(
    start_x: f64,
    start_y: f64,
    end_x: f64,
    end_y: f64,
    steps: usize,
    duration_ms: f64,
    seed: u64,
) -> PyResult<String> {
    let evts = BehaviorSynthesizer::synthesize_drag(
        (start_x, start_y),
        (end_x, end_y),
        steps,
        duration_ms,
        0.0,
        seed,
    );
    serde_json::to_string(&evts).map_err(|e| PyRuntimeError::new_err(e.to_string()))
}

/// Derives a deterministic user-agent & seed from an archetype JSON file and proxy IP.
#[pyfunction]
fn derive_profile_from_archetype(archetype_path: String, proxy_ip: String) -> PyResult<(String, u64)> {
    let arch = Archetype::from_file(std::path::Path::new(&archetype_path))
        .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let p = SeededMutator::derive(&arch, &proxy_ip);
    Ok((p.user_agent, p.seed))
}

#[pyfunction]
fn engine_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(engine_version, m)?)?;
    m.add_function(wrap_pyfunction!(synthesize_drag_json, m)?)?;
    m.add_function(wrap_pyfunction!(derive_profile_from_archetype, m)?)?;
    m.add_class::<PhantomEngine>()?;
    Ok(())
}
