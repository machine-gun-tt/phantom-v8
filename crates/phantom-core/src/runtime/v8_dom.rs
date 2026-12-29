//! V8 DOM, `document`, `Element` wrapper cache (`el === el`), `localStorage`/`sessionStorage`,
//! and `HTMLCanvasElement` (`DeterministicCanvas`) bridges.

use slotmap::{Key, KeyData};

use crate::canvas::{CanvasBackend, DeterministicCanvas};
use crate::dom::selector::{query_selector, query_selector_all};
use crate::dom::{DomArena, NodeData, NodeKey};
use crate::runtime::trampoline::throw_type_error;
use crate::runtime::webidl::SessionState;

/// Installs `document`, `localStorage`, and `sessionStorage` on `global`.
pub fn install_dom_and_storage_bridges(
    scope: &mut v8::HandleScope,
    global: v8::Local<v8::Object>,
) {
    install_document(scope, global);
    install_storage(scope, global, "localStorage", true);
    install_storage(scope, global, "sessionStorage", false);
}

fn node_key_from_obj(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>) -> Option<NodeKey> {
    if obj.internal_field_count() < 1 {
        return None;
    }
    let field = obj.get_internal_field(scope, 0)?;
    let bigint = v8::Local::<v8::BigInt>::try_from(field).ok()?;
    let (raw, _) = bigint.u64_value();
    Some(NodeKey::from(KeyData::from_ffi(raw)))
}

/// Returns the cached JS wrapper for `key` (preserving `el === el` & expando properties),
/// or creates and caches a new wrapper object.
pub fn wrap_node<'s>(
    scope: &mut v8::HandleScope<'s>,
    key: NodeKey,
) -> Option<v8::Local<'s, v8::Object>> {
    let existing_global = scope
        .get_slot::<SessionState>()
        .and_then(|state| state.dom.wrappers.get(key).cloned());
    if let Some(existing) = existing_global {
        return Some(v8::Local::new(scope, &existing));
    }

    let tmpl = v8::ObjectTemplate::new(scope);
    tmpl.set_internal_field_count(1);
    let obj = tmpl.new_instance(scope)?;
    let id_val = v8::BigInt::new_from_u64(scope, key.data().as_ffi());
    obj.set_internal_field(0, id_val.into());

    set_prop_getter(scope, obj, "tagName", elem_get_tag_name);
    set_prop_getter(scope, obj, "id", elem_get_id);
    set_prop_getter(scope, obj, "textContent", elem_get_text_content);
    set_fn(scope, obj, "getAttribute", elem_get_attribute);
    set_fn(scope, obj, "setAttribute", elem_set_attribute);
    set_fn(scope, obj, "appendChild", elem_append_child);
    set_fn(scope, obj, "querySelector", elem_query_selector);
    set_fn(scope, obj, "querySelectorAll", elem_query_selector_all);
    set_fn(scope, obj, "getContext", canvas_get_context);
    set_fn(scope, obj, "toDataURL", canvas_to_data_url);
    crate::runtime::v8_m4::attach_m4_element_methods(scope, obj);

    let global_ref = v8::Global::new(scope, obj);
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        state.dom.wrappers.insert(key, global_ref);
    }
    Some(obj)
}

fn install_document(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    let doc = v8::Object::new(scope);
    set_fn(scope, doc, "createElement", doc_create_element);
    set_fn(scope, doc, "createTextNode", doc_create_text_node);
    set_fn(scope, doc, "getElementById", doc_get_element_by_id);
    set_fn(scope, doc, "querySelector", doc_query_selector);
    set_fn(scope, doc, "querySelectorAll", doc_query_selector_all);
    set_fn(scope, doc, "write", doc_write);
    set_prop_getter(scope, doc, "readyState", doc_get_ready_state);
    set_prop_getter(scope, doc, "currentScript", doc_get_current_script);
    set_prop_getter(scope, doc, "body", doc_get_body);
    set_prop_getter(scope, doc, "head", doc_get_head);
    set_prop_getter(scope, doc, "documentElement", doc_get_document_element);
    if let Some(k) = v8::String::new(scope, "cookie") {
        let _ = doc.set_accessor_with_setter(scope, k.into(), doc_get_cookie, doc_set_cookie);
    }

    if let Some(k) = v8::String::new(scope, "document") {
        let _ = global.set(scope, k.into(), doc.into());
    }
}

fn install_storage(
    scope: &mut v8::HandleScope,
    global: v8::Local<v8::Object>,
    name: &str,
    is_local: bool,
) {
    let obj = v8::Object::new(scope);
    let flag = v8::Boolean::new(scope, is_local);

    if let Some(k) = v8::String::new(scope, "getItem") {
        if let Some(f) = v8::Function::builder(storage_get_item)
            .data(flag.into())
            .build(scope)
        {
            let _ = obj.set(scope, k.into(), f.into());
        }
    }
    if let Some(k) = v8::String::new(scope, "setItem") {
        if let Some(f) = v8::Function::builder(storage_set_item)
            .data(flag.into())
            .build(scope)
        {
            let _ = obj.set(scope, k.into(), f.into());
        }
    }
    if let Some(k) = v8::String::new(scope, "removeItem") {
        if let Some(f) = v8::Function::builder(storage_remove_item)
            .data(flag.into())
            .build(scope)
        {
            let _ = obj.set(scope, k.into(), f.into());
        }
    }
    if let Some(k) = v8::String::new(scope, name) {
        let _ = global.set(scope, k.into(), obj.into());
    }
}

fn doc_create_element(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let tag = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let key = scope
        .get_slot_mut::<SessionState>()
        .map(|s| s.dom.create_element(&tag, Vec::new()));
    if let Some(k) = key {
        if let Some(wrapped) = wrap_node(scope, k) {
            rv.set(wrapped.into());
        }
    }
}

fn doc_create_text_node(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let text = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let key = scope
        .get_slot_mut::<SessionState>()
        .map(|s| s.dom.create_text(&text));
    if let Some(k) = key {
        if let Some(wrapped) = wrap_node(scope, k) {
            rv.set(wrapped.into());
        }
    }
}

fn doc_get_element_by_id(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let id = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let found = scope.get_slot::<SessionState>().and_then(|s| {
        let sel = format!("#{id}");
        query_selector(&s.dom, s.dom.document, &sel)
    });
    match found {
        Some(k) => {
            if let Some(w) = wrap_node(scope, k) {
                rv.set(w.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn doc_query_selector(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let sel = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let found = scope
        .get_slot::<SessionState>()
        .and_then(|s| query_selector(&s.dom, s.dom.document, &sel));
    match found {
        Some(k) => {
            if let Some(w) = wrap_node(scope, k) {
                rv.set(w.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn doc_query_selector_all(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let sel = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let keys = scope
        .get_slot::<SessionState>()
        .map(|s| query_selector_all(&s.dom, s.dom.document, &sel))
        .unwrap_or_default();
    let arr = v8::Array::new(scope, keys.len() as i32);
    for (i, k) in keys.into_iter().enumerate() {
        if let Some(w) = wrap_node(scope, k) {
            let _ = arr.set_index(scope, i as u32, w.into());
        }
    }
    rv.set(arr.into());
}

fn doc_write(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let html = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        state.pending_writes.push(html);
    }
}

fn doc_get_ready_state(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    _args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let rs = scope
        .get_slot::<SessionState>()
        .map(|s| s.dom.ready_state.clone())
        .unwrap_or_else(|| "complete".to_string());
    if let Some(v) = v8::String::new(scope, &rs) {
        rv.set(v.into());
    }
}

fn doc_get_current_script(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    _args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let cur = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.dom.current_script);
    match cur {
        Some(k) => {
            if let Some(w) = wrap_node(scope, k) {
                rv.set(w.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn doc_get_body(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    _args: v8::PropertyCallbackArguments,
    rv: v8::ReturnValue,
) {
    find_tag_and_wrap(scope, "body", rv);
}

fn doc_get_head(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    _args: v8::PropertyCallbackArguments,
    rv: v8::ReturnValue,
) {
    find_tag_and_wrap(scope, "head", rv);
}

fn doc_get_document_element(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    _args: v8::PropertyCallbackArguments,
    rv: v8::ReturnValue,
) {
    find_tag_and_wrap(scope, "html", rv);
}

fn doc_get_cookie(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    _args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let cookie_str = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.cookies.document_cookie_for_url(&s.current_url).ok())
        .unwrap_or_default();
    if let Some(v) = v8::String::new(scope, &cookie_str) {
        rv.set(v.into());
    }
}

fn doc_set_cookie(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    value: v8::Local<v8::Value>,
    _args: v8::PropertyCallbackArguments,
    _rv: v8::ReturnValue<()>,
) {
    let raw = value
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(state) = scope.get_slot::<SessionState>() {
        let _ = state.cookies.set_from_document_cookie(&state.current_url, &raw);
    }
}

fn find_tag_and_wrap(scope: &mut v8::HandleScope, tag: &str, mut rv: v8::ReturnValue) {
    let found = scope
        .get_slot::<SessionState>()
        .and_then(|s| query_selector(&s.dom, s.dom.document, tag));
    match found {
        Some(k) => {
            if let Some(w) = wrap_node(scope, k) {
                rv.set(w.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn elem_get_tag_name(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let tag = scope.get_slot::<SessionState>().and_then(|s| {
        match &s.dom.nodes.get(key)?.data {
            NodeData::Element { tag_name, .. } => Some(tag_name.to_ascii_uppercase()),
            _ => None,
        }
    });
    if let Some(t) = tag.and_then(|s| v8::String::new(scope, &s)) {
        rv.set(t.into());
    }
}

fn elem_get_id(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let id = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.dom.get_attribute(key, "id").map(str::to_string))
        .unwrap_or_default();
    if let Some(v) = v8::String::new(scope, &id) {
        rv.set(v.into());
    }
}

fn elem_get_text_content(
    scope: &mut v8::HandleScope,
    _key: v8::Local<v8::Name>,
    args: v8::PropertyCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let txt = scope
        .get_slot::<SessionState>()
        .map(|s| s.dom.text_content(key))
        .unwrap_or_default();
    if let Some(v) = v8::String::new(scope, &txt) {
        rv.set(v.into());
    }
}

fn elem_get_attribute(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let name = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let val = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.dom.get_attribute(key, &name).map(str::to_string));
    match val.and_then(|v| v8::String::new(scope, &v)) {
        Some(s) => rv.set(s.into()),
        None => rv.set(v8::null(scope).into()),
    }
}

fn elem_set_attribute(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let name = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let val = args
        .get(1)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        state.dom.set_attribute(key, &name, &val);
    }
}

fn elem_append_child(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(parent) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let Ok(child_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let Some(child) = node_key_from_obj(scope, child_obj) else {
        return;
    };
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        state.dom.append_child(parent, child);
    }
    rv.set(child_obj.into());
}

fn elem_query_selector(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(root) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let sel = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let found = scope
        .get_slot::<SessionState>()
        .and_then(|s| query_selector(&s.dom, root, &sel));
    match found {
        Some(k) => {
            if let Some(w) = wrap_node(scope, k) {
                rv.set(w.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn elem_query_selector_all(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(root) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let sel = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let keys = scope
        .get_slot::<SessionState>()
        .map(|s| query_selector_all(&s.dom, root, &sel))
        .unwrap_or_default();
    let arr = v8::Array::new(scope, keys.len() as i32);
    for (i, k) in keys.into_iter().enumerate() {
        if let Some(w) = wrap_node(scope, k) {
            let _ = arr.set_index(scope, i as u32, w.into());
        }
    }
    rv.set(arr.into());
}

fn canvas_get_context(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let kind = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if kind == "webgl" || kind == "webgl2" || kind == "experimental-webgl" {
        if let Some(gl) = crate::runtime::v8_m4::create_webgl_context(scope) {
            rv.set(gl.into());
        } else {
            rv.set(v8::null(scope).into());
        }
        return;
    }
    if kind != "2d" {
        rv.set(v8::null(scope).into());
        return;
    }
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        let seed = state.profile.seed;
        state
            .canvases
            .entry(key)
            .map(|e| e.or_insert_with(|| DeterministicCanvas::new(seed, 300, 150)));
    }
    let tmpl = v8::ObjectTemplate::new(scope);
    tmpl.set_internal_field_count(1);
    let Some(ctx) = tmpl.new_instance(scope) else {
        return;
    };
    let id_val = v8::BigInt::new_from_u64(scope, key.data().as_ffi());
    ctx.set_internal_field(0, id_val.into());
    set_fn(scope, ctx, "fillRect", ctx2d_fill_rect);
    set_fn(scope, ctx, "fillText", ctx2d_fill_text);
    set_fn(scope, ctx, "measureText", ctx2d_measure_text);
    rv.set(ctx.into());
}

fn canvas_to_data_url(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let mime = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "image/png".to_string());
    let url = scope.get_slot::<SessionState>().map(|s| {
        s.canvases
            .get(key)
            .map(|c| c.to_data_url(&mime))
            .unwrap_or_else(|| {
                DeterministicCanvas::new(s.profile.seed, 300, 150).to_data_url(&mime)
            })
    });
    if let Some(s) = url.and_then(|u| v8::String::new(scope, &u)) {
        rv.set(s.into());
    }
}

fn ctx2d_fill_rect(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let x = args.get(0).number_value(scope).unwrap_or(0.0);
    let y = args.get(1).number_value(scope).unwrap_or(0.0);
    let w = args.get(2).number_value(scope).unwrap_or(0.0);
    let h = args.get(3).number_value(scope).unwrap_or(0.0);
    let style = v8::String::new(scope, "fillStyle")
        .and_then(|k| args.this().get(scope, k.into()))
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "#000000".to_string());
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        if let Some(c) = state.canvases.get_mut(key) {
            c.fill_rect(x, y, w, h, &style);
        }
    }
}

fn ctx2d_fill_text(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let text = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let x = args.get(1).number_value(scope).unwrap_or(0.0);
    let y = args.get(2).number_value(scope).unwrap_or(0.0);
    let font = v8::String::new(scope, "font")
        .and_then(|k| args.this().get(scope, k.into()))
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "10px sans-serif".to_string());
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        if let Some(c) = state.canvases.get_mut(key) {
            c.fill_text(&text, x, y, &font);
        }
    }
}

fn ctx2d_measure_text(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(key) = node_key_from_obj(scope, args.this()) else {
        return;
    };
    let text = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let font = v8::String::new(scope, "font")
        .and_then(|k| args.this().get(scope, k.into()))
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "10px sans-serif".to_string());
    let width = scope
        .get_slot::<SessionState>()
        .and_then(|s| s.canvases.get(key))
        .map(|c| c.measure_text_width(&text, &font))
        .unwrap_or(0.0);
    let obj = v8::Object::new(scope);
    if let Some(k) = v8::String::new(scope, "width") {
        let v = v8::Number::new(scope, width);
        let _ = obj.set(scope, k.into(), v.into());
    }
    rv.set(obj.into());
}

fn storage_get_item(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let is_local = args.data().boolean_value(scope);
    let key = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let val = scope.get_slot::<SessionState>().and_then(|s| {
        let q = if is_local {
            &s.dom.local_storage
        } else {
            &s.dom.session_storage
        };
        q.get_item(&key).map(str::to_string)
    });
    match val.and_then(|v| v8::String::new(scope, &v)) {
        Some(s) => rv.set(s.into()),
        None => rv.set(v8::null(scope).into()),
    }
}

fn storage_set_item(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let is_local = args.data().boolean_value(scope);
    let key = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let val = args
        .get(1)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let res = scope.get_slot_mut::<SessionState>().map(|s| {
        let q = if is_local {
            &mut s.dom.local_storage
        } else {
            &mut s.dom.session_storage
        };
        q.set_item(key, val)
    });
    if let Some(Err(msg)) = res {
        throw_type_error(scope, msg);
    }
}

fn storage_remove_item(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let is_local = args.data().boolean_value(scope);
    let key = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        let q = if is_local {
            &mut state.dom.local_storage
        } else {
            &mut state.dom.session_storage
        };
        q.remove_item(&key);
    }
}

fn set_fn(
    scope: &mut v8::HandleScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let (Some(k), Some(f)) = (v8::String::new(scope, name), v8::Function::new(scope, cb)) {
        let _ = obj.set(scope, k.into(), f.into());
    }
}

fn set_prop_getter(
    scope: &mut v8::HandleScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    cb: impl for<'s> v8::MapFnTo<v8::AccessorNameGetterCallback<'s>>,
) {
    if let Some(k) = v8::String::new(scope, name) {
        let _ = obj.set_accessor(scope, k.into(), cb);
    }
}

/// Drains `SessionState::pending_writes` into `DomArena` by taking them out.
pub fn take_pending_writes(scope: &mut v8::HandleScope) -> Vec<String> {
    scope
        .get_slot_mut::<SessionState>()
        .map(|s| std::mem::take(&mut s.pending_writes))
        .unwrap_or_default()
}

/// Replaces `SessionState::dom` with `arena` and returns the previous one.
pub fn swap_dom_arena(scope: &mut v8::HandleScope, arena: DomArena) -> DomArena {
    scope
        .get_slot_mut::<SessionState>()
        .map(|s| std::mem::replace(&mut s.dom, arena))
        .unwrap_or_default()
}
