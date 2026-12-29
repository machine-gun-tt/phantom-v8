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

    // OfflineAudioContext(channels, length, sampleRate)
    let audio_tmpl = v8::FunctionTemplate::new(scope, offline_audio_ctx_ctor);
    if let Some(name) = v8::String::new(scope, "OfflineAudioContext") {
        audio_tmpl.set_class_name(name);
        if let Some(f) = audio_tmpl.get_function(scope) {
            let _ = global.set(scope, name.into(), f.into());
        }
    }

    // window.location === document.location + history.pushState/replaceState + addEventListener/dispatchTrustedDrag
    install_location_history_and_events(scope, global);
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
    install_event_methods(scope, obj);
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

/// Creates a V8 WebGL context object backed by `WebGlProfile::for_os(profile.os)`.
pub fn create_webgl_context<'s>(
    scope: &mut v8::HandleScope<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    let gl = v8::Object::new(scope);
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "getParameter"),
        v8::Function::new(scope, webgl_get_parameter),
    ) {
        let _ = gl.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "getSupportedExtensions"),
        v8::Function::new(scope, webgl_get_supported_extensions),
    ) {
        let _ = gl.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "getExtension"),
        v8::Function::new(scope, webgl_get_extension),
    ) {
        let _ = gl.set(scope, k.into(), f.into());
    }
    Some(gl)
}

fn webgl_get_parameter(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let pname = args.get(0).uint32_value(scope).unwrap_or(0);
    let os = scope
        .get_slot::<SessionState>()
        .map(|s| s.profile.os)
        .unwrap_or(crate::profile::OsKind::Windows);
    let prof = crate::render::WebGlProfile::for_os(os);
    match pname {
        0x1F00 => {
            if let Some(s) = v8::String::new(scope, prof.vendor) {
                rv.set(s.into());
            }
        }
        0x1F01 => {
            if let Some(s) = v8::String::new(scope, prof.renderer) {
                rv.set(s.into());
            }
        }
        0x1F02 => {
            if let Some(s) = v8::String::new(scope, prof.version) {
                rv.set(s.into());
            }
        }
        0x8B8C => {
            if let Some(s) = v8::String::new(scope, prof.shading_language_version) {
                rv.set(s.into());
            }
        }
        0x9245 => {
            if let Some(s) = v8::String::new(scope, prof.unmasked_vendor) {
                rv.set(s.into());
            }
        }
        0x9246 => {
            if let Some(s) = v8::String::new(scope, prof.unmasked_renderer) {
                rv.set(s.into());
            }
        }
        other => {
            if let Some(val) = prof.get_parameter(other) {
                rv.set(v8::Number::new(scope, val as f64).into());
            } else {
                rv.set(v8::null(scope).into());
            }
        }
    }
}

fn webgl_get_supported_extensions(
    scope: &mut v8::HandleScope,
    _args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let os = scope
        .get_slot::<SessionState>()
        .map(|s| s.profile.os)
        .unwrap_or(crate::profile::OsKind::Windows);
    let prof = crate::render::WebGlProfile::for_os(os);
    let arr = v8::Array::new(scope, prof.extensions.len() as i32);
    for (i, ext) in prof.extensions.iter().enumerate() {
        if let Some(s) = v8::String::new(scope, ext) {
            let _ = arr.set_index(scope, i as u32, s.into());
        }
    }
    rv.set(arr.into());
}

fn webgl_get_extension(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let name = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if name == "WEBGL_debug_renderer_info" {
        let obj = v8::Object::new(scope);
        if let Some(k) = v8::String::new(scope, "UNMASKED_VENDOR_WEBGL") {
            let v = v8::Integer::new(scope, 0x9245).into();
            let _ = obj.set(scope, k.into(), v);
        }
        if let Some(k) = v8::String::new(scope, "UNMASKED_RENDERER_WEBGL") {
            let v = v8::Integer::new(scope, 0x9246).into();
            let _ = obj.set(scope, k.into(), v);
        }
        rv.set(obj.into());
    } else {
        rv.set(v8::null(scope).into());
    }
}

fn offline_audio_ctx_ctor(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if args.new_target().is_undefined() {
            throw_type_error(scope, "Illegal constructor");
            return;
        }
        let length = args.get(1).uint32_value(scope).unwrap_or(128).clamp(1, 65_536);
        let sample_rate = args.get(2).uint32_value(scope).unwrap_or(44_100).clamp(8_000, 192_000);
        let this = args.this();
        if let Some(k) = v8::String::new(scope, "_length") {
            let v = v8::Integer::new(scope, length as i32).into();
            let _ = this.set(scope, k.into(), v);
        }
        if let Some(k) = v8::String::new(scope, "sampleRate") {
            let v = v8::Integer::new(scope, sample_rate as i32).into();
            let _ = this.set(scope, k.into(), v);
        }
        if let (Some(k), Some(f)) = (
            v8::String::new(scope, "startRendering"),
            v8::Function::new(scope, offline_audio_start_rendering),
        ) {
            let _ = this.set(scope, k.into(), f.into());
        }
    }));
}

fn offline_audio_start_rendering(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let this = args.this();
    let len = v8::String::new(scope, "_length")
        .and_then(|k| this.get(scope, k.into()))
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(128) as usize;
    let sr = v8::String::new(scope, "sampleRate")
        .and_then(|k| this.get(scope, k.into()))
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(44_100);

    let samples = crate::render::render_offline_audio_buffer(sr, len, 440.0);
    let byte_len = samples.len() * 4;
    let ab = v8::ArrayBuffer::new(scope, byte_len);
    let store = ab.get_backing_store();
    for (i, sample) in samples.iter().enumerate() {
        let bytes = sample.to_le_bytes();
        for (j, b) in bytes.iter().enumerate() {
            if let Some(cell) = store.get(i * 4 + j) {
                cell.set(*b);
            }
        }
    }
    if let Some(f32_arr) = v8::Float32Array::new(scope, ab, 0, samples.len()) {
        let buf_obj = v8::Object::new(scope);
        if let (Some(k), Some(f)) = (
            v8::String::new(scope, "getChannelData"),
            v8::Function::builder(audio_get_channel_data)
                .data(f32_arr.into())
                .build(scope),
        ) {
            let _ = buf_obj.set(scope, k.into(), f.into());
        }
        let _ = resolver.resolve(scope, buf_obj.into());
    }
    rv.set(resolver.get_promise(scope).into());
}

fn audio_get_channel_data(
    _scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    rv.set(args.data());
}

fn install_location_history_and_events(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    // Shared [Unforgeable] location instance on both window.location and document.location
    let loc = v8::Object::new(scope);
    let current_url = scope
        .get_slot::<SessionState>()
        .map(|s| s.current_url.clone())
        .unwrap_or_else(|| "https://example.com/".to_string());
    populate_location_fields(scope, loc, &current_url);

    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "assign"),
        v8::Function::new(scope, location_assign),
    ) {
        let _ = loc.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "replace"),
        v8::Function::new(scope, location_assign),
    ) {
        let _ = loc.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "reload"),
        v8::Function::new(scope, location_reload),
    ) {
        let _ = loc.set(scope, k.into(), f.into());
    }

    if let Some(k) = v8::String::new(scope, "location") {
        global.define_own_property(
            scope,
            k.into(),
            loc.into(),
            v8::PropertyAttribute::DONT_DELETE,
        );
        if let Some(dk) = v8::String::new(scope, "document") {
            if let Some(dv) = global.get(scope, dk.into()) {
                if let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(dv) {
                    doc_obj.define_own_property(
                        scope,
                        k.into(),
                        loc.into(),
                        v8::PropertyAttribute::DONT_DELETE,
                    );
                }
            }
        }
    }

    // window.history (pushState / replaceState with same-origin check)
    let hist = v8::Object::new(scope);
    if let Some(k) = v8::String::new(scope, "length") {
        let one = v8::Integer::new(scope, 1).into();
        let _ = hist.set(scope, k.into(), one);
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "pushState"),
        v8::Function::builder(history_push_or_replace)
            .data(loc.into())
            .build(scope),
    ) {
        let _ = hist.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "replaceState"),
        v8::Function::builder(history_push_or_replace)
            .data(loc.into())
            .build(scope),
    ) {
        let _ = hist.set(scope, k.into(), f.into());
    }
    if let Some(k) = v8::String::new(scope, "history") {
        let _ = global.set(scope, k.into(), hist.into());
    }

    // Event listeners on window & document + __phantomDispatchTrustedDrag
    install_event_methods(scope, global);
    if let Some(dk) = v8::String::new(scope, "document") {
        if let Some(dv) = global.get(scope, dk.into()) {
            if let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(dv) {
                install_event_methods(scope, doc_obj);
            }
        }
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "__phantomDispatchTrustedDrag"),
        v8::Function::new(scope, dispatch_trusted_drag),
    ) {
        let _ = global.set(scope, k.into(), f.into());
    }
}

fn populate_location_fields(scope: &mut v8::HandleScope, loc: v8::Local<v8::Object>, raw_url: &str) {
    let parsed = url::Url::parse(raw_url).ok();
    let protocol = parsed
        .as_ref()
        .map(|u| format!("{}:", u.scheme()))
        .unwrap_or_else(|| "https:".to_string());
    let host = parsed
        .as_ref()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| "example.com".to_string());
    let origin = parsed
        .as_ref()
        .map(|u| u.origin().ascii_serialization())
        .unwrap_or_else(|| "https://example.com".to_string());
    let pathname = parsed
        .as_ref()
        .map(|u| u.path().to_string())
        .unwrap_or_else(|| "/".to_string());
    let search = parsed
        .as_ref()
        .and_then(|u| u.query().map(|q| format!("?{q}")))
        .unwrap_or_default();
    let hash = parsed
        .as_ref()
        .and_then(|u| u.fragment().map(|f| format!("#{f}")))
        .unwrap_or_default();

    for (k, v) in [
        ("href", raw_url),
        ("origin", &origin),
        ("protocol", &protocol),
        ("host", &host),
        ("hostname", &host),
        ("pathname", &pathname),
        ("search", &search),
        ("hash", &hash),
    ] {
        if let (Some(ks), Some(vs)) = (v8::String::new(scope, k), v8::String::new(scope, v)) {
            let _ = loc.set(scope, ks.into(), vs.into());
        }
    }
}

fn location_assign(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let next = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let resolved = scope
        .get_slot::<SessionState>()
        .and_then(|s| url::Url::parse(&s.current_url).ok())
        .and_then(|base| base.join(&next).ok())
        .map(|u| u.to_string())
        .unwrap_or(next);
    if let Some(s) = scope.get_slot_mut::<SessionState>() {
        s.current_url = resolved.clone();
    }
    populate_location_fields(scope, args.this(), &resolved);
}

fn location_reload(
    _scope: &mut v8::HandleScope,
    _args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    // Signal recorded; CompletionPolicy::NavigationOrReload can observe reload.
}

fn history_push_or_replace(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Ok(loc) = v8::Local::<v8::Object>::try_from(args.data()) else {
            return;
        };
        let url_arg = args.get(2);
        if url_arg.is_undefined() || url_arg.is_null() {
            return;
        }
        let next_raw = url_arg
            .to_string(scope)
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let cur_url = scope
            .get_slot::<SessionState>()
            .map(|s| s.current_url.clone())
            .unwrap_or_else(|| "https://example.com/".to_string());
        let Ok(base) = url::Url::parse(&cur_url) else {
            return;
        };
        let Ok(resolved) = base.join(&next_raw) else {
            throw_type_error(scope, "SecurityError: Invalid URL in history state");
            return;
        };
        if resolved.origin() != base.origin() {
            throw_type_error(scope, "SecurityError: Cross-origin history state update blocked");
            return;
        }
        let resolved_str = resolved.to_string();
        if let Some(s) = scope.get_slot_mut::<SessionState>() {
            s.current_url = resolved_str.clone();
        }
        populate_location_fields(scope, loc, &resolved_str);
    }));
}

fn install_event_methods(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>) {
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "addEventListener"),
        v8::Function::new(scope, target_add_event_listener),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "dispatchEvent"),
        v8::Function::new(scope, target_dispatch_event),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
}

fn target_add_event_listener(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let ev_type = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let cb = args.get(1);
    if !cb.is_function() || ev_type.is_empty() {
        return;
    }
    let Some(map_key) = v8::String::new(scope, "__listeners") else {
        return;
    };
    let map_obj = match this
        .get(scope, map_key.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        Some(o) => o,
        None => {
            let o = v8::Object::new(scope);
            let _ = this.set(scope, map_key.into(), o.into());
            o
        }
    };
    let Some(tk) = v8::String::new(scope, &ev_type) else {
        return;
    };
    let arr = match map_obj
        .get(scope, tk.into())
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        Some(a) => a,
        None => {
            let a = v8::Array::new(scope, 0);
            let _ = map_obj.set(scope, tk.into(), a.into());
            a
        }
    };
    let len = arr.length();
    let _ = arr.set_index(scope, len, cb);
}

fn target_dispatch_event(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Ok(ev_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set(v8::Boolean::new(scope, false).into());
        return;
    };
    let ev_type = v8::String::new(scope, "type")
        .and_then(|k| ev_obj.get(scope, k.into()))
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    dispatch_event_to_target(scope, this, &ev_type, ev_obj);
    rv.set(v8::Boolean::new(scope, true).into());
}

/// Dispatches a native event object to listeners registered via `addEventListener` on `target`.
pub fn dispatch_event_to_target(
    scope: &mut v8::HandleScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    ev_obj: v8::Local<v8::Object>,
) {
    let Some(map_key) = v8::String::new(scope, "__listeners") else {
        return;
    };
    let Some(map_obj) = target
        .get(scope, map_key.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(tk) = v8::String::new(scope, ev_type) else {
        return;
    };
    let Some(arr) = map_obj
        .get(scope, tk.into())
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    else {
        return;
    };
    for i in 0..arr.length() {
        if let Some(cb_val) = arr.get_index(scope, i) {
            if let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) {
                let _ = cb_fn.call(scope, target.into(), &[ev_obj.into()]);
            }
        }
    }
}

/// Dispatches a simple lifecycle event (`DOMContentLoaded`, `load`, `pageshow`) with `isTrusted: true`.
pub fn dispatch_lifecycle_event(
    scope: &mut v8::HandleScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
) {
    let ev = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (v8::String::new(scope, "type"), v8::String::new(scope, ev_type)) {
        let _ = ev.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8::String::new(scope, "isTrusted") {
        let t = v8::Boolean::new(scope, true).into();
        ev.define_own_property(
            scope,
            k.into(),
            t,
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    dispatch_event_to_target(scope, target, ev_type, ev);
}

fn dispatch_trusted_drag(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let sx = args.get(1).number_value(scope).unwrap_or(0.0);
    let sy = args.get(2).number_value(scope).unwrap_or(0.0);
    let ex = args.get(3).number_value(scope).unwrap_or(100.0);
    let ey = args.get(4).number_value(scope).unwrap_or(0.0);
    let steps = args.get(5).uint32_value(scope).unwrap_or(8) as usize;
    let seed = scope
        .get_slot::<SessionState>()
        .map(|s| s.profile.seed)
        .unwrap_or(42);

    let events = crate::dom::behavior::BehaviorSynthesizer::synthesize_drag(
        (sx, sy),
        (ex, ey),
        steps,
        240.0,
        0.0,
        seed,
    );
    let mut dispatched = 0i32;
    for e in &events {
        let ev_name = match e.kind {
            crate::dom::behavior::SyntheticEventKind::Focus => "focus",
            crate::dom::behavior::SyntheticEventKind::PointerDown => "pointerdown",
            crate::dom::behavior::SyntheticEventKind::PointerMove => "pointermove",
            crate::dom::behavior::SyntheticEventKind::MouseMove => "mousemove",
            crate::dom::behavior::SyntheticEventKind::TouchStart => "touchstart",
            crate::dom::behavior::SyntheticEventKind::TouchMove => "touchmove",
            crate::dom::behavior::SyntheticEventKind::TouchEnd => "touchend",
            crate::dom::behavior::SyntheticEventKind::PointerUp => "pointerup",
            crate::dom::behavior::SyntheticEventKind::MouseUp => "mouseup",
            crate::dom::behavior::SyntheticEventKind::Click => "click",
        };
        let ev = v8::Object::new(scope);
        if let (Some(k), Some(v)) = (v8::String::new(scope, "type"), v8::String::new(scope, ev_name)) {
            let _ = ev.set(scope, k.into(), v.into());
        }
        if let Some(k) = v8::String::new(scope, "isTrusted") {
            let t = v8::Boolean::new(scope, true).into();
            ev.define_own_property(
                scope,
                k.into(),
                t,
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
        for (prop, val) in [
            ("clientX", e.client_x),
            ("clientY", e.client_y),
            ("screenX", e.screen_x),
            ("screenY", e.screen_y),
            ("timeStamp", e.timestamp_ms),
        ] {
            if let Some(k) = v8::String::new(scope, prop) {
                let n = v8::Number::new(scope, val).into();
                let _ = ev.set(scope, k.into(), n);
            }
        }
        dispatch_event_to_target(scope, target, ev_name, ev);
        dispatched += 1;
    }
    rv.set(v8::Integer::new(scope, dispatched).into());
}
