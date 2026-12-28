use std::sync::Arc;

use phantom_core::profile::{DeviceProfile, OsKind};
use phantom_core::runtime::pool::RuntimePool;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;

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

    /// Evaluates JavaScript asynchronously, returning a Python `asyncio` awaitable.
    #[pyo3(signature = (code, timezone=None, user_agent=None))]
    fn eval_async<'py>(
        &self,
        py: Python<'py>,
        code: String,
        timezone: Option<String>,
        user_agent: Option<String>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let pool = Arc::clone(&self.pool);
        let mut profile = DeviceProfile::default();
        if let Some(tz) = timezone {
            profile.timezone = tz;
        }
        if let Some(ua) = user_agent {
            profile.user_agent = ua;
        }
        if profile.user_agent.contains("Mac") {
            profile.os = OsKind::MacOS;
            profile.platform = OsKind::MacOS.default_platform().to_string();
        } else if profile.user_agent.contains("Linux") {
            profile.os = OsKind::Linux;
            profile.platform = OsKind::Linux.default_platform().to_string();
        }

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            pool.eval_async(code, profile)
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
