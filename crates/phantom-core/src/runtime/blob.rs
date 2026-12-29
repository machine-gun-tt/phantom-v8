//! `BlobURLStore` (`URL.createObjectURL` / `revokeObjectURL`) with `SecurityLimits`
//! byte quota enforcement and V8 `HostImportModuleDynamicallyCallback` dynamic `import()`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{EngineError, Result};
use crate::runtime::webidl::SessionState;

static NEXT_BLOB_ID: AtomicU64 = AtomicU64::new(1);

/// Stored blob payload for `blob:` URLs.
#[derive(Debug, Clone)]
pub struct BlobEntry {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// Per-session `URL.createObjectURL` store bounded by `SecurityLimits::max_blob_store_bytes`.
#[derive(Debug, Default)]
pub struct BlobURLStore {
    entries: HashMap<String, BlobEntry>,
    used_bytes: usize,
    max_bytes: usize,
}

impl BlobURLStore {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            used_bytes: 0,
            max_bytes,
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn create_object_url(
        &mut self,
        origin: &str,
        content_type: String,
        bytes: Vec<u8>,
    ) -> Result<String> {
        let next = self.used_bytes.saturating_add(bytes.len());
        if next > self.max_bytes {
            return Err(EngineError::InvalidArgument(format!(
                "BlobURLStore quota exceeded ({next} > {} bytes)",
                self.max_bytes
            )));
        }
        let id = NEXT_BLOB_ID.fetch_add(1, Ordering::Relaxed);
        let clean_origin = origin.trim_end_matches('/');
        let url = format!("blob:{clean_origin}/{id:016x}");
        self.used_bytes = next;
        self.entries.insert(url.clone(), BlobEntry { content_type, bytes });
        Ok(url)
    }

    pub fn revoke_object_url(&mut self, url: &str) -> bool {
        if let Some(removed) = self.entries.remove(url) {
            self.used_bytes = self.used_bytes.saturating_sub(removed.bytes.len());
            true
        } else {
            false
        }
    }

    pub fn get(&self, url: &str) -> Option<&BlobEntry> {
        self.entries.get(url)
    }
}

/// V8 `HostImportModuleDynamicallyCallback` supporting dynamic `import('blob:...')`.
pub fn host_import_module_dynamically<'s>(
    scope: &mut v8::HandleScope<'s>,
    _host_defined_options: v8::Local<'s, v8::Data>,
    _resource_name: v8::Local<'s, v8::Value>,
    specifier: v8::Local<'s, v8::String>,
    _import_attributes: v8::Local<'s, v8::FixedArray>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let promise = resolver.get_promise(scope);
    let spec_str = specifier.to_rust_string_lossy(scope);

    let source_opt = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.blobs.get(&spec_str).map(|b| String::from_utf8_lossy(&b.bytes).into_owned()));

    let Some(source_text) = source_opt else {
        if let Some(msg) = v8::String::new(scope, &format!("Cannot find module '{spec_str}'")) {
            let err = v8::Exception::type_error(scope, msg);
            let _ = resolver.reject(scope, err);
        }
        return Some(promise);
    };

    let Some(code_str) = v8::String::new(scope, &source_text) else {
        return Some(promise);
    };
    let origin_name = v8::String::new(scope, &spec_str).map(|s| s.into());
    let origin_val = origin_name.unwrap_or_else(|| v8::undefined(scope).into());
    let origin = v8::ScriptOrigin::new(
        scope,
        origin_val,
        0,
        0,
        false,
        0,
        None,
        false,
        false,
        true,
        None,
    );
    let mut source = v8::script_compiler::Source::new(code_str, Some(&origin));
    let Some(module) = v8::script_compiler::compile_module(scope, &mut source) else {
        if let Some(msg) = v8::String::new(scope, "Module compile error") {
            let err = v8::Exception::syntax_error(scope, msg);
            let _ = resolver.reject(scope, err);
        }
        return Some(promise);
    };

    fn resolve_noop<'a>(
        _context: v8::Local<'a, v8::Context>,
        _specifier: v8::Local<'a, v8::String>,
        _import_attributes: v8::Local<'a, v8::FixedArray>,
        _referrer: v8::Local<'a, v8::Module>,
    ) -> Option<v8::Local<'a, v8::Module>> {
        None
    }

    if module.instantiate_module(scope, resolve_noop).unwrap_or(false) {
        if let Some(eval_res) = module.evaluate(scope) {
            if let Ok(eval_promise) = v8::Local::<v8::Promise>::try_from(eval_res) {
                let ns = module.get_module_namespace();
                if eval_promise.state() == v8::PromiseState::Rejected {
                    let rej = eval_promise.result(scope);
                    let _ = resolver.reject(scope, rej);
                } else {
                    let _ = resolver.resolve(scope, ns);
                }
                return Some(promise);
            }
            let ns = module.get_module_namespace();
            let _ = resolver.resolve(scope, ns);
            return Some(promise);
        }
    }
    if let Some(msg) = v8::String::new(scope, "Module instantiation/evaluation failed") {
        let err = v8::Exception::type_error(scope, msg);
        let _ = resolver.reject(scope, err);
    }
    Some(promise)
}
