//! Fixed 4-trampoline V8 FFI dispatch table, `ApiId(u32)` 256-byte touch bitmap,
//! and static `ExternalReferences` for `v8::SnapshotCreator`.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::LazyLock;

use v8::MapFnTo;

/// Maximum number of tracked WebIDL APIs (32 * 64 = 2048).
pub const MAX_API_IDS: usize = 2048;

/// Numeric identifier for a WebIDL constructor, getter, setter, or method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ApiId(pub u32);

/// 256-byte lock-free API touch bitmap stored per `SessionState`.
#[derive(Debug, Clone, Default)]
pub struct TouchBitmap {
    bits: [u64; 32],
}

impl TouchBitmap {
    /// Marks `id` as touched in O(1) (~0.3ns).
    #[inline]
    pub fn record(&mut self, id: ApiId) {
        let idx = (id.0 as usize) >> 6;
        if idx < 32 {
            self.bits[idx] |= 1u64 << (id.0 & 63);
        }
    }

    /// Returns `true` if `id` has been touched.
    #[inline]
    pub fn is_touched(&self, id: ApiId) -> bool {
        let idx = (id.0 as usize) >> 6;
        if idx < 32 {
            (self.bits[idx] & (1u64 << (id.0 & 63))) != 0
        } else {
            false
        }
    }

    /// Returns all touched `ApiId` values in ascending order.
    pub fn touched_ids(&self) -> Vec<u32> {
        let mut out = Vec::new();
        for (word_idx, &word) in self.bits.iter().enumerate() {
            let mut w = word;
            while w != 0 {
                let tz = w.trailing_zeros();
                out.push(((word_idx as u32) << 6) | tz);
                w &= w - 1;
            }
        }
        out
    }

    /// Clears all recorded bits.
    pub fn clear(&mut self) {
        self.bits = [0u64; 32];
    }

    /// Returns the raw 256-byte `[u64; 32]` bitmap slice.
    pub fn as_words(&self) -> &[u64; 32] {
        &self.bits
    }
}

/// Signature of a dispatched WebIDL native handler.
pub type ApiHandlerFn = fn(&mut v8::HandleScope, &v8::FunctionCallbackArguments, &mut v8::ReturnValue);

/// Kind of V8 trampoline invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrampolineKind {
    Ctor,
    Getter,
    Setter,
    Method,
}

/// Helper to throw a V8 `TypeError` safely.
pub fn throw_type_error(scope: &mut v8::HandleScope, msg: &str) {
    if let Some(s) = v8::String::new(scope, msg) {
        let err = v8::Exception::type_error(scope, s);
        scope.throw_exception(err);
    }
}

/// Helper to throw a V8 `RangeError` safely.
pub fn throw_range_error(scope: &mut v8::HandleScope, msg: &str) {
    if let Some(s) = v8::String::new(scope, msg) {
        let err = v8::Exception::range_error(scope, s);
        scope.throw_exception(err);
    }
}

fn dispatch_trampoline(
    kind: TrampolineKind,
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let api_id = args
            .data()
            .uint32_value(scope)
            .unwrap_or(0);
        crate::runtime::webidl::dispatch_api(kind, ApiId(api_id), scope, &args, &mut rv);
    }));
    if res.is_err() {
        throw_type_error(scope, "Internal engine panic in native binding");
    }
}

/// Fixed static trampoline 1: WebIDL constructors.
pub fn trampoline_ctor(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue,
) {
    dispatch_trampoline(TrampolineKind::Ctor, scope, args, rv);
}

/// Fixed static trampoline 2: WebIDL prototype getters.
pub fn trampoline_getter(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue,
) {
    dispatch_trampoline(TrampolineKind::Getter, scope, args, rv);
}

/// Fixed static trampoline 3: WebIDL prototype setters.
pub fn trampoline_setter(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue,
) {
    dispatch_trampoline(TrampolineKind::Setter, scope, args, rv);
}

/// Fixed static trampoline 4: WebIDL prototype/global methods.
pub fn trampoline_method(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    rv: v8::ReturnValue,
) {
    dispatch_trampoline(TrampolineKind::Method, scope, args, rv);
}

/// Permanent static `ExternalReferences` table registered with `v8::SnapshotCreator`
/// and every `Isolate::create_params()`.
pub static EXTERNAL_REFERENCES: LazyLock<&'static v8::ExternalReferences> = LazyLock::new(|| {
    let refs = v8::ExternalReferences::new(&[
        v8::ExternalReference {
            function: trampoline_ctor.map_fn_to(),
        },
        v8::ExternalReference {
            function: trampoline_getter.map_fn_to(),
        },
        v8::ExternalReference {
            function: trampoline_setter.map_fn_to(),
        },
        v8::ExternalReference {
            function: trampoline_method.map_fn_to(),
        },
    ]);
    Box::leak(Box::new(refs))
});
