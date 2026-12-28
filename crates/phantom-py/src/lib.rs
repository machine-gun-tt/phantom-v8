use std::sync::Arc;
use std::time::Duration;

use phantom_core::profile::{DeviceProfile, OsKind};
use phantom_core::runtime::pool::RuntimePool;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;

fn build_profile(
    timezone: Option<String>,
    user_agent: Option<String>,
    timeout_ms: Option<u64>,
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
    if profile.user_agent.contains("Mac") {
        profile.os = OsKind::MacOS;
        profile.platform = OsKind::MacOS.default_platform().to_string();
    } else if profile.user_agent.contains("Linux") {
        profile.os = OsKind::Linux;
        profile.platform = OsKind::Linux.default_platform().to_string();
    }
    profile
}

fn block_on_with_signals<F>(py: Python<'_>, fut: F) -> PyResult<String>
where
    F: std::future::Future<Output = phantom_core::error::Result<String>> + Send,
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
        let profile = build_profile(timezone, user_agent, timeout_ms);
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
        let profile = build_profile(timezone, user_agent, timeout_ms);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            pool.eval_async(code, profile)
                .await
                .map_err(|e| PyRuntimeError::new_err(e.to_string()))
        })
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
        let profile = build_profile(timezone, user_agent, timeout_ms);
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
        let profile = build_profile(timezone, user_agent, timeout_ms);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            pool.load_html_async(html, after_js, profile)
                .await
                .map_err(|e| PyRuntimeError::new_err(e.to_string()))
        })
    }
}

#[pyfunction]
fn engine_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(engine_version, m)?)?;
    m.add_class::<PhantomEngine>()?;
    Ok(())
}
