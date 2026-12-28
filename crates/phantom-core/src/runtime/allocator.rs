//! Bounded `ArrayBuffer::Allocator` enforcing off-heap memory limits.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Default off-heap ArrayBuffer limit: 64 MiB.
pub const DEFAULT_ARRAY_BUFFER_LIMIT_BYTES: usize = 64 * 1024 * 1024;

static V8_INIT: std::sync::Once = std::sync::Once::new();

/// Initializes the V8 platform and engine once per process.
pub fn ensure_v8_initialized() {
    V8_INIT.call_once(|| {
        let platform = v8::new_default_platform(0, false).make_shared();
        v8::V8::initialize_platform(platform);
        v8::V8::initialize();
    });
}

/// Shared atomic counter for off-heap ArrayBuffer allocations.
#[derive(Debug)]
pub struct BoundedArrayBufferState {
    allocated: AtomicUsize,
    limit: AtomicUsize,
}

impl BoundedArrayBufferState {
    /// Creates a new allocation tracker with the given byte limit.
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            allocated: AtomicUsize::new(0),
            limit: AtomicUsize::new(limit),
        })
    }

    /// Returns the number of currently allocated off-heap bytes.
    pub fn allocated_bytes(&self) -> usize {
        self.allocated.load(Ordering::Relaxed)
    }

    /// Returns the configured byte limit.
    pub fn limit_bytes(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    /// Updates the off-heap byte limit dynamically.
    pub fn set_limit_bytes(&self, new_limit: usize) {
        self.limit.store(new_limit, Ordering::Relaxed);
    }

    fn try_reserve(&self, len: usize) -> bool {
        let limit = self.limit.load(Ordering::Relaxed);
        let mut current = self.allocated.load(Ordering::Relaxed);
        loop {
            let Some(next) = current.checked_add(len) else {
                return false;
            };
            if next > limit {
                return false;
            }
            match self.allocated.compare_exchange_weak(
                current,
                next,
                Ordering::SeqCst,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(actual) => current = actual,
            }
        }
    }

    fn release(&self, len: usize) {
        self.allocated.fetch_sub(len, Ordering::SeqCst);
    }
}

static BOUNDED_ALLOCATOR_VTABLE: v8::RustAllocatorVtable<BoundedArrayBufferState> =
    v8::RustAllocatorVtable {
        allocate: allocate_zeroed,
        allocate_uninitialized,
        free,
        drop: drop_state,
    };

/// Builds a `v8::UniqueRef<v8::Allocator>` backed by `BoundedArrayBufferState`.
///
/// Any allocation that would exceed `state.limit_bytes()` returns `null`, causing
/// V8 to throw `RangeError: Array buffer allocation failed` instead of OOM-aborting.
pub fn new_bounded_allocator(state: Arc<BoundedArrayBufferState>) -> v8::UniqueRef<v8::Allocator> {
    let raw_state = Arc::into_raw(state);
    // SAFETY: `raw_state` is a valid `Arc<BoundedArrayBufferState>` pointer with
    // `'static`-equivalent lifetime until `drop_state` is invoked by V8.
    unsafe { v8::new_rust_allocator(raw_state, &BOUNDED_ALLOCATOR_VTABLE) }
}

unsafe extern "C" fn allocate_zeroed(state: &BoundedArrayBufferState, len: usize) -> *mut c_void {
    if len == 0 {
        return NonNull::<u8>::dangling().as_ptr() as *mut c_void;
    }
    if !state.try_reserve(len) {
        return std::ptr::null_mut();
    }
    let Ok(layout) = Layout::from_size_align(len, 16) else {
        state.release(len);
        return std::ptr::null_mut();
    };
    // SAFETY: `layout` has non-zero size and power-of-two alignment 16.
    let ptr = unsafe { alloc_zeroed(layout) };
    if ptr.is_null() {
        state.release(len);
    }
    ptr as *mut c_void
}

unsafe extern "C" fn allocate_uninitialized(
    state: &BoundedArrayBufferState,
    len: usize,
) -> *mut c_void {
    // Zeroed allocation is safer against cross-tenant data leaks and satisfies V8.
    // SAFETY: Same invariants as `allocate_zeroed`.
    unsafe { allocate_zeroed(state, len) }
}

unsafe extern "C" fn free(state: &BoundedArrayBufferState, ptr: *mut c_void, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    if let Ok(layout) = Layout::from_size_align(len, 16) {
        // SAFETY: `ptr` was allocated by `alloc_zeroed(layout)` with the same `len`.
        unsafe { dealloc(ptr as *mut u8, layout) };
    }
    state.release(len);
}

unsafe extern "C" fn drop_state(data: *const BoundedArrayBufferState) {
    if !data.is_null() {
        // SAFETY: `data` was created via `Arc::into_raw` in `new_bounded_allocator`.
        unsafe { drop(Arc::from_raw(data)) };
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_v8_isolate_and_bounded_array_buffer() {
        ensure_v8_initialized();
        let state = BoundedArrayBufferState::new(DEFAULT_ARRAY_BUFFER_LIMIT_BYTES);
        let params = v8::CreateParams::default()
            .array_buffer_allocator(new_bounded_allocator(Arc::clone(&state)));
        let mut isolate = v8::Isolate::new(params);
        let handle_scope = &mut v8::HandleScope::new(&mut isolate);
        let context = v8::Context::new(handle_scope, Default::default());
        let scope = &mut v8::ContextScope::new(handle_scope, context);

        // 1. Minimal connectivity check
        let code = v8::String::new(scope, "1 + 1").unwrap();
        let script = v8::Script::compile(scope, code, None).unwrap();
        let result = script.run(scope).unwrap();
        assert_eq!(result.int32_value(scope), Some(2));

        // 2. 512MB ArrayBuffer must throw RangeError, not abort
        let tc = &mut v8::TryCatch::new(scope);
        let oom_code = v8::String::new(tc, "new ArrayBuffer(512 * 1024 * 1024)").unwrap();
        let oom_script = v8::Script::compile(tc, oom_code, None).unwrap();
        assert!(oom_script.run(tc).is_none());
        assert!(tc.has_caught());
        let exc = tc.exception().unwrap().to_rust_string_lossy(tc);
        assert!(exc.contains("RangeError"), "expected RangeError, got: {exc}");
    }
}
