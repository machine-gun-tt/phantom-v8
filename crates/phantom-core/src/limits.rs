use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Global security and resource limits for a `phantom-v8` session/isolate.
/// Enforces §4 and §5.3 of `DEVELOPMENT_SPEC.md` to prevent OOM, CPU DoS, and FD leaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityLimits {
    /// V8 managed heap hard limit in MiB (default: 128 MiB).
    pub max_heap_size_mib: usize,
    /// One-shot near-heap-limit escape hatch boost in MiB (default: 32 MiB).
    pub heap_escape_hatch_mib: usize,
    /// Off-heap `ArrayBuffer` / `TypedArray` hard cap in bytes (default: 64 MiB).
    pub max_array_buffer_bytes: usize,
    /// Maximum script execution CPU time in milliseconds (default: 5000 ms).
    pub max_script_cpu_ms: u64,
    /// Maximum synchronous XHR / I/O wait time in milliseconds (default: 30000 ms).
    pub max_sync_io_ms: u64,
    /// Maximum concurrent async network requests per session (default: 16).
    pub max_concurrent_requests: usize,
    /// Maximum concurrent synchronous XHR operations across worker threads (default: 4).
    pub max_sync_xhr_concurrency: usize,
    /// Maximum single HTTP response body size in bytes (default: 16 MiB).
    pub max_response_bytes: usize,
    /// Maximum DOM nodes per document (default: 50_000).
    pub max_dom_nodes: usize,
    /// Maximum HTML/SVG nesting depth (default: 256).
    pub max_dom_depth: usize,
    /// Maximum Canvas width/height in pixels (default: 4096).
    pub max_canvas_dim: u32,
    /// Maximum total Canvas backing store bytes per session (default: 32 MiB).
    pub max_canvas_bytes: usize,
    /// Maximum storage bytes per origin for `localStorage` / `sessionStorage` (default: 5 MiB).
    pub max_storage_bytes_per_origin: usize,
    /// Maximum `URL.createObjectURL` blob store bytes per session (default: 32 MiB).
    pub max_blob_store_bytes: usize,
}

impl SecurityLimits {
    /// V8 managed heap hard limit in bytes.
    pub fn max_heap_bytes(&self) -> usize {
        self.max_heap_size_mib.saturating_mul(1024 * 1024)
    }

    /// One-shot near-heap-limit escape hatch boost in bytes.
    pub fn heap_escape_hatch_bytes(&self) -> usize {
        self.heap_escape_hatch_mib.saturating_mul(1024 * 1024)
    }

    /// Maximum script execution CPU time as a `Duration`.
    pub fn max_exec_duration(&self) -> Duration {
        Duration::from_millis(self.max_script_cpu_ms)
    }
}

impl Default for SecurityLimits {
    fn default() -> Self {
        Self {
            max_heap_size_mib: 128,
            heap_escape_hatch_mib: 32,
            max_array_buffer_bytes: 64 * 1024 * 1024,
            max_script_cpu_ms: 5_000,
            max_sync_io_ms: 30_000,
            max_concurrent_requests: 16,
            max_sync_xhr_concurrency: 4,
            max_response_bytes: 16 * 1024 * 1024,
            max_dom_nodes: 50_000,
            max_dom_depth: 256,
            max_canvas_dim: 4096,
            max_canvas_bytes: 32 * 1024 * 1024,
            max_storage_bytes_per_origin: 5 * 1024 * 1024,
            max_blob_store_bytes: 32 * 1024 * 1024,
        }
    }
}
