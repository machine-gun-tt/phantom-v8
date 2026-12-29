//! M4 V8 bridges: `Blob`, `URL.createObjectURL`/`revokeObjectURL`, `Worker`,
//! Shadow DOM (`attachShadow`/`shadowRoot`), multi-Realm `iframe`, and `taffy` `getBoundingClientRect`.

use std::panic::{catch_unwind, AssertUnwindSafe};

use slotmap::KeyData;

use crate::dom::{NodeData, NodeKey, ShadowMode};
use crate::render::compute_dom_layout;
use crate::runtime::trampoline::throw_type_error;
use crate::runtime::v8_dom::wrap_node;
use crate::runtime::webidl::SessionState;

/// Installs `Blob`, `URL`, and `Worker` constructors/APIs onto `global`.
pub fn install_m4_globals(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    // Blob([parts], options)
    let blob_tmpl = v8::FunctionTemplate::new(scope, blob_ctor);
    if let Some(name) = v8::String::new(scope, "Blob") {
        blob_tmpl.set_class_name(name);
        if let Some(f) = blob_tmpl.get_function(scope) {
            let _ = global.set(scope, name.into(), f.into());
        }
    }

    // URL.createObjectURL / URL.revokeObjectURL
    let url_obj = v8::Object::new(scope);
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "createObjectURL"),
        v8::Function::new(scope, url_create_object_url),
    ) {
        let _ = url_obj.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "revokeObjectURL"),
        v8::Function::new(scope, url_revoke_object_url),
    ) {
        let _ = url_obj.set(scope, k.into(), f.into());
    }
    if let Some(k) = v8::String::new(scope, "URL") {
        let _ = global.set(scope, k.into(), url_obj.into());
    }

    // Worker(scriptUrl)
    let worker_tmpl = v8::FunctionTemplate::new(scope, worker_ctor);
    if let Some(name) = v8::String::new(scope, "Worker") {
        worker_tmpl.set_class_name(name);
        if let Some(f) = worker_tmpl.get_function(scope) {
            let _ = global.set(scope, name.into(), f.into());
        }
    }
}

/// Attaches M4 methods (`attachShadow`, `shadowRoot`, `contentWindow`, `getBoundingClientRect`) to wrapped elements.
pub fn attach_m4_element_methods(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>) {
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "attachShadow"),
        v8::Function::new(scope, elem_attach_shadow),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
    if let Some(k) = v8::String::new(scope, "shadowRoot") {
        let _ = obj.set_accessor(scope, k.into(), elem_get_shadow_root);
    }
    if let Some(k) = v8::String::new(scope, "contentWindow") {
        let _ = obj.set_accessor(scope, k.into(), iframe_get_content_window);
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "getBoundingClientRect"),
        v8::Function::new(scope, elem_get_bounding_client_rect),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
}

fn node_key_from_this(scope: &mut v8::HandleScope, this: v8::Local<v8::Object>) -> Option<NodeKey> {
    if this.internal_field_count() < 1 {
        return None;
    }
    let field = this.get_internal_field(scope, 0)?;
    let bigint = v8::Local::<v8::BigInt>::try_from(field).ok()?;
    let (raw, _) = bigint.u64_value();
    Some(NodeKey::from(KeyData::from_ffi(raw)))
}

fn blob_ctor(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if args.new_target().is_undefined() {
            throw_type_error(scope, "Illegal constructor");
            return;
        }
        let this = args.this();
        let mut combined = String::new();
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(args.get(0)) {
            for i in 0..arr.length() {
                if let Some(item) = arr.get_index(scope, i) {
                    if let Some(s) = item.to_string(scope) {
                        combined.push_str(&s.to_rust_string_lossy(scope));
                    }
                }
            }
        }
        let mut mime = "application/octet-stream".to_string();
        if let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) {
            if let Some(tk) = v8::String::new(scope, "type") {
                if let Some(tv) = opts.get(scope, tk.into()) {
                    if !tv.is_undefined() {
                        if let Some(ts) = tv.to_string(scope) {
                            mime = ts.to_rust_string_lossy(scope);
                        }
                    }
                }
            }
        }
        if let (Some(k), Some(v)) = (
            v8::String::new(scope, "_data"),
            v8::String::new(scope, &combined),
        ) {
            let _ = this.set(scope, k.into(), v.into());
        }
        if let (Some(k), Some(v)) = (v8::String::new(scope, "type"), v8::String::new(scope, &mime)) {
            let _ = this.set(scope, k.into(), v.into());
        }
        if let Some(k) = v8::String::new(scope, "size") {
            let sz = v8::Integer::new(scope, combined.len() as i32).into();
            let _ = this.set(scope, k.into(), sz);
        }
    }));
}

fn url_create_object_url(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Ok(blob_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(scope, "Argument 1 must be a Blob");
            return;
        };
        let data = v8::String::new(scope, "_data")
            .and_then(|k| blob_obj.get(scope, k.into()))
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let mime = v8::String::new(scope, "type")
            .and_then(|k| blob_obj.get(scope, k.into()))
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_else(|| "application/javascript".to_string());

        let res = scope.get_slot_mut::<SessionState>().map(|s| {
            let origin = s.current_url.clone();
            s.blobs.create_object_url(&origin, mime, data.into_bytes())
        });
        match res {
            Some(Ok(url)) => {
                if let Some(v) = v8::String::new(scope, &url) {
                    rv.set(v.into());
                }
            }
            Some(Err(e)) => throw_type_error(scope, &e.to_string()),
            None => {}
        }
    }));
}

fn url_revoke_object_url(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let url = args
            .get(0)
            .to_string(scope)
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        if let Some(state) = scope.get_slot_mut::<SessionState>() {
            state.blobs.revoke_object_url(&url);
        }
    }));
}

fn worker_ctor(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if args.new_target().is_undefined() {
            throw_type_error(scope, "Illegal constructor");
            return;
        }
        let spec = args
            .get(0)
            .to_string(scope)
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();

        let spawn_res = scope.get_slot_mut::<SessionState>().map(|s| {
            let script = s
                .blobs
                .get(&spec)
                .map(|b| String::from_utf8_lossy(&b.bytes).into_owned())
                .unwrap_or(spec);
            let limits = s.profile.limits;
            s.workers.spawn_worker(script, limits)
        });

        let idx = match spawn_res {
            Some(Ok(i)) => i,
            Some(Err(e)) => {
                throw_type_error(scope, &e.to_string());
                return;
            }
            None => return,
        };

        let this = args.this();
        if let Some(k) = v8::String::new(scope, "_workerId") {
            let v = v8::Integer::new(scope, idx as i32).into();
            let _ = this.set(scope, k.into(), v);
        }
        let idx_val = v8::Integer::new(scope, idx as i32);
        if let (Some(k), Some(f)) = (
            v8::String::new(scope, "postMessage"),
            v8::Function::builder(worker_post_msg)
                .data(idx_val.into())
                .build(scope),
        ) {
            let _ = this.set(scope, k.into(), f.into());
        }
        if let (Some(k), Some(f)) = (
            v8::String::new(scope, "terminate"),
            v8::Function::builder(worker_terminate)
                .data(idx_val.into())
                .build(scope),
        ) {
            let _ = this.set(scope, k.into(), f.into());
        }
        if let (Some(k), Some(f)) = (
            v8::String::new(scope, "pollMessages"),
            v8::Function::builder(worker_poll_messages)
                .data(idx_val.into())
                .build(scope),
        ) {
            let _ = this.set(scope, k.into(), f.into());
        }
    }));
}

fn worker_post_msg(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let idx = args.data().int32_value(scope).unwrap_or(-1) as usize;
    let msg = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(state) = scope.get_slot::<SessionState>() {
        if let Some(w) = state.workers.get(idx) {
            let _ = w.post_message(msg);
        }
    }
}

fn worker_terminate(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let idx = args.data().int32_value(scope).unwrap_or(-1) as usize;
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        if let Some(w) = state.workers.get_mut(idx) {
            w.terminate();
        }
    }
}

fn worker_poll_messages(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let idx = args.data().int32_value(scope).unwrap_or(-1) as usize;
    let msgs = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.workers.get(idx).map(|w| w.drain_messages()))
        .unwrap_or_default();
    let arr = v8::Array::new(scope, msgs.len() as i32);
    for (i, m) in msgs.into_iter().enumerate() {
        if let Some(s) = v8::String::new(scope, &m) {
            let _ = arr.set_index(scope, i as u32, s.into());
        }
    }
    rv.set(arr.into());
}

fn elem_attach_shadow(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(host_key) = node_key_from_this(scope, args.this()) else {
            return;
        };
        let mode_str = v8::Local::<v8::Object>::try_from(args.get(0))
            .ok()
            .and_then(|o| {
                v8::String::new(scope, "mode")
                    .and_then(|k| o.get(scope, k.into()))
                    .and_then(|v| v.to_string(scope))
                    .map(|s| s.to_rust_string_lossy(scope))
            })
            .unwrap_or_else(|| "open".to_string());
        let mode = if mode_str == "closed" {
            ShadowMode::Closed
        } else {
            ShadowMode::Open
        };
        let res = scope
            .get_slot_mut::<SessionState>()
            .map(|s| s.dom.attach_shadow(host_key, mode));
        match res {
            Some(Ok(sr_key)) => {
                if let Some(w) = wrap_node(scope, sr_key) {
                    rv.set(w.into());
                }
            }
            Some(Err(msg)) => throw_type_error(scope, msg),
            None => {}
        }
    }));
}

fn elem_get_shadow_root(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(host_key) = node_key_from_this(scope, args.this()) else {
        rv.set(v8::null(scope).into());
        return;
    };
    let sr = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.dom.open_shadow_root(host_key));
    match sr {
        Some(k) => {
            if let Some(w) = wrap_node(scope, k) {
                rv.set(w.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn iframe_get_content_window(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(node_key) = node_key_from_this(scope, args.this()) else {
        rv.set(v8::null(scope).into());
        return;
    };
    let is_iframe = scope
        .get_slot::<SessionState>()
        .and_then(|s| match &s.dom.nodes.get(node_key)?.data {
            NodeData::Element { tag_name, .. } => Some(tag_name == "iframe"),
            _ => Some(false),
        })
        .unwrap_or(false);
    if !is_iframe {
        rv.set(v8::null(scope).into());
        return;
    }

    let existing = scope.get_slot::<SessionState>().and_then(|s| {
        s.iframe_contexts
            .iter()
            .find(|(k, _)| *k == node_key)
            .map(|(_, ctx)| ctx.clone())
    });

    if let Some(ctx_global) = existing {
        let ctx = v8::Local::new(scope, &ctx_global);
        let win = ctx.global(scope);
        rv.set(win.into());
        return;
    }

    let max_iframes = scope
        .get_slot::<SessionState>()
        .map(|s| s.profile.limits.max_iframes_per_session)
        .unwrap_or(8);
    let current_count = scope
        .get_slot::<SessionState>()
        .map(|s| s.iframe_contexts.len())
        .unwrap_or(0);
    if current_count >= max_iframes {
        rv.set(v8::null(scope).into());
        return;
    }

    // Create child Realm sharing the same Isolate with an independent Explicit MicrotaskQueue
    let mut mq = v8::MicrotaskQueue::new(scope, v8::MicrotasksPolicy::Explicit);
    let mq_ptr: *mut v8::MicrotaskQueue = &mut *mq;
    let options = v8::ContextOptions {
        microtask_queue: Some(mq_ptr),
        ..Default::default()
    };
    let child_ctx = v8::Context::new(scope, options);
    let child_win = child_ctx.global(scope);
    let ctx_global = v8::Global::new(scope, child_ctx);
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        state.iframe_contexts.push((node_key, ctx_global));
        state.iframe_microtask_queues.push(mq);
    }
    rv.set(child_win.into());
}

fn elem_get_bounding_client_rect(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(node_key) = node_key_from_this(scope, args.this()) else {
        return;
    };
    let rect_opt = scope.get_slot::<SessionState>().and_then(|s| {
        let w = s.profile.screen_width as f32;
        let h = s.profile.screen_height as f32;
        let boxes = compute_dom_layout(&s.dom, w, h);
        boxes.get(&node_key).copied()
    });

    let obj = v8::Object::new(scope);
    if let Some(b) = rect_opt {
        for (name, val) in [
            ("x", b.x as f64),
            ("y", b.y as f64),
            ("left", b.x as f64),
            ("top", b.y as f64),
            ("width", b.width as f64),
            ("height", b.height as f64),
            ("right", (b.x + b.width) as f64),
            ("bottom", (b.y + b.height) as f64),
        ] {
            if let Some(k) = v8::String::new(scope, name) {
                let n = v8::Number::new(scope, val).into();
                let _ = obj.set(scope, k.into(), n);
            }
        }
    }
    rv.set(obj.into());
}
