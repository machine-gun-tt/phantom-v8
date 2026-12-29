//! Pre-baked OS-tiered V8 Snapshot cache (`OnceLock`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::error::{EngineError, Result};
use crate::profile::OsKind;
use crate::runtime::allocator::ensure_v8_initialized;
use crate::runtime::trampoline::EXTERNAL_REFERENCES;
use crate::runtime::webidl::install_webidl_snapshot_templates;

/// Cached pre-baked V8 startup snapshots grouped by `OsKind`.
static SNAPSHOT_CACHE: OnceLock<HashMap<OsKind, Vec<u8>>> = OnceLock::new();

fn bake_snapshot_for_os(_os: OsKind) -> Result<Vec<u8>> {
    ensure_v8_initialized();
    let mut creator = v8::Isolate::snapshot_creator(Some(*EXTERNAL_REFERENCES), None);
    {
        let handle_scope = &mut v8::HandleScope::new(&mut creator);
        let ctx = v8::Context::new(handle_scope, Default::default());
        let mut ctx_scope = v8::ContextScope::new(handle_scope, ctx);
        install_webidl_snapshot_templates(&mut ctx_scope);
        ctx_scope.set_default_context(ctx);
    }
    let blob = creator
        .create_blob(v8::FunctionCodeHandling::Clear)
        .ok_or_else(|| EngineError::Snapshot("SnapshotCreator::create_blob returned None".into()))?;
    Ok(blob.as_ref().to_vec())
}

/// Returns the pre-baked `v8::StartupData` for `os` (baked once per process).
pub fn get_os_snapshot(os: OsKind) -> Result<&'static [u8]> {
    let cache = SNAPSHOT_CACHE.get_or_init(|| {
        let mut map = HashMap::new();
        for kind in [
            OsKind::Windows,
            OsKind::MacOS,
            OsKind::Linux,
            OsKind::Android,
            OsKind::IOS,
        ] {
            if let Ok(blob) = bake_snapshot_for_os(kind) {
                map.insert(kind, blob);
            }
        }
        map
    });

    cache
        .get(&os)
        .map(|s| s.as_ref())
        .ok_or_else(|| EngineError::Snapshot(format!("No pre-baked snapshot for {os:?}")))
}

type RecipeSnapshotMap = HashMap<(OsKind, String), Arc<Vec<u8>>>;

static RECIPE_SNAPSHOT_CACHE: OnceLock<Mutex<RecipeSnapshotMap>> = OnceLock::new();

/// Returns (or bakes and caches) a recipe-specific `SnapshotBlob` keyed by `(os, recipe_key)`.
pub fn get_recipe_snapshot(os: OsKind, recipe_key: &str) -> Result<Arc<Vec<u8>>> {
    let map_lock = RECIPE_SNAPSHOT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (os, recipe_key.to_string());
    if let Ok(guard) = map_lock.lock() {
        if let Some(existing) = guard.get(&key) {
            return Ok(Arc::clone(existing));
        }
    }
    let blob = Arc::new(bake_snapshot_for_os(os)?);
    if let Ok(mut guard) = map_lock.lock() {
        guard.insert(key, Arc::clone(&blob));
    }
    Ok(blob)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn test_snapshot_bake_and_restore() {
        let bytes = get_os_snapshot(OsKind::Windows).unwrap();
        assert!(!bytes.is_empty());
        let params = v8::Isolate::create_params()
            .snapshot_blob(bytes)
            .external_references(&***EXTERNAL_REFERENCES);
        let mut isolate = v8::Isolate::new(params);
        let hs = &mut v8::HandleScope::new(&mut isolate);
        let ctx = v8::Context::new(hs, Default::default());
        let scope = &mut v8::ContextScope::new(hs, ctx);
        let code = v8::String::new(scope, "1 + 1").unwrap();
        let script = v8::Script::compile(scope, code, None).unwrap();
        let res = script.run(scope).unwrap();
        assert_eq!(res.int32_value(scope), Some(2));
    }
}
