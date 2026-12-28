//! V8 `fetch(url, init)` and `XMLHttpRequest` bridges backed by `SessionState::transport`,
//! `CookieJar`, `IoSuspendGuard`, and `sync_xhr_sem`.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::net::{CookieJar, NetError, NetRequest, NetResponse, Transport};
use crate::runtime::trampoline::throw_type_error;
use crate::runtime::watchdog::IoSuspendGuard;
use crate::runtime::webidl::SessionState;

/// Installs `fetch` and `XMLHttpRequest` on `global`.
pub fn install_net_bridges(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "fetch"),
        v8::Function::new(scope, native_fetch),
    ) {
        let _ = global.set(scope, k.into(), f.into());
    }

    let xhr_ctor_tmpl = v8::FunctionTemplate::new(scope, xhr_constructor);
    xhr_ctor_tmpl.instance_template(scope).set_internal_field_count(0);
    if let Some(cls_name) = v8::String::new(scope, "XMLHttpRequest") {
        xhr_ctor_tmpl.set_class_name(cls_name);
        if let Some(ctor_fn) = xhr_ctor_tmpl.get_function(scope) {
            let _ = global.set(scope, cls_name.into(), ctor_fn.into());
        }
    }
}

fn execute_transport_blocking(
    transport: Arc<dyn Transport>,
    cookies: Arc<CookieJar>,
    mut req: NetRequest,
    ua: &str,
) -> Result<NetResponse, NetError> {
    if let Ok(Some(cookie_hdr)) = cookies.header_for_url(&req.url) {
        req.headers.push(("Cookie".to_string(), cookie_hdr));
    }
    if !req
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
    {
        req.headers.push(("User-Agent".to_string(), ua.to_string()));
    }

    let target_url = req.url.clone();
    let cancel = CancellationToken::new();

    let resp = if let Ok(handle) = tokio::runtime::Handle::try_current() {
        tokio::task::block_in_place(|| handle.block_on(transport.send(req, cancel)))?
    } else {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| NetError::Transport(e.to_string()))?;
        rt.block_on(transport.send(req, cancel))?
    };

    for (k, v) in &resp.headers {
        if k.eq_ignore_ascii_case("set-cookie") {
            let _ = cookies.set_from_header(&target_url, v);
        }
    }

    Ok(resp)
}

fn native_fetch(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let url = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();

    let mut method = "GET".to_string();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut body: Option<Vec<u8>> = None;

    if let Ok(init_obj) = v8::Local::<v8::Object>::try_from(args.get(1)) {
        if let Some(mk) = v8::String::new(scope, "method") {
            if let Some(mv) = init_obj.get(scope, mk.into()) {
                if !mv.is_undefined() && !mv.is_null() {
                    if let Some(ms) = mv.to_string(scope) {
                        method = ms.to_rust_string_lossy(scope).to_uppercase();
                    }
                }
            }
        }
        if let Some(bk) = v8::String::new(scope, "body") {
            if let Some(bv) = init_obj.get(scope, bk.into()) {
                if !bv.is_undefined() && !bv.is_null() {
                    if let Some(bs) = bv.to_string(scope) {
                        body = Some(bs.to_rust_string_lossy(scope).into_bytes());
                    }
                }
            }
        }
        if let Some(hk) = v8::String::new(scope, "headers") {
            if let Some(hv) = init_obj.get(scope, hk.into()) {
                if let Ok(hobj) = v8::Local::<v8::Object>::try_from(hv) {
                    if let Some(names) = hobj.get_own_property_names(scope, Default::default()) {
                        for i in 0..names.length() {
                            if let Some(kn) = names.get_index(scope, i) {
                                if let Some(val) = hobj.get(scope, kn) {
                                    let ks = kn
                                        .to_string(scope)
                                        .map(|s| s.to_rust_string_lossy(scope))
                                        .unwrap_or_default();
                                    let vs = val
                                        .to_string(scope)
                                        .map(|s| s.to_rust_string_lossy(scope))
                                        .unwrap_or_default();
                                    headers.push((ks, vs));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let Some((transport, cookies, ua, wd_opt)) = scope.get_slot::<SessionState>().map(|s| {
        (
            Arc::clone(&s.transport),
            Arc::clone(&s.cookies),
            s.profile.user_agent.clone(),
            s.watchdog_state.clone(),
        )
    }) else {
        return;
    };

    let _io_guard = wd_opt.as_ref().map(|w| IoSuspendGuard::new(Arc::clone(w)));
    let req = NetRequest {
        method,
        url,
        headers,
        body,
    };

    match execute_transport_blocking(transport, cookies, req, &ua) {
        Ok(resp) => {
            if let Some(resp_obj) = build_fetch_response_obj(scope, &resp) {
                let _ = resolver.resolve(scope, resp_obj.into());
            }
        }
        Err(err) => {
            if let Some(msg) = v8::String::new(scope, &err.to_string()) {
                let err_val = v8::Exception::type_error(scope, msg);
                let _ = resolver.reject(scope, err_val);
            }
        }
    }
}

fn build_fetch_response_obj<'s>(
    scope: &mut v8::HandleScope<'s>,
    resp: &NetResponse,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = v8::Object::new(scope);
    let status_val = v8::Integer::new(scope, resp.status as i32);
    if let Some(k) = v8::String::new(scope, "status") {
        let _ = obj.set(scope, k.into(), status_val.into());
    }
    let ok_val = v8::Boolean::new(scope, (200..300).contains(&resp.status));
    if let Some(k) = v8::String::new(scope, "ok") {
        let _ = obj.set(scope, k.into(), ok_val.into());
    }

    let body_text = String::from_utf8_lossy(&resp.body);
    let body_str = v8::String::new(scope, &body_text)?;

    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "text"),
        v8::Function::builder(resp_text)
            .data(body_str.into())
            .build(scope),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "json"),
        v8::Function::builder(resp_json)
            .data(body_str.into())
            .build(scope),
    ) {
        let _ = obj.set(scope, k.into(), f.into());
    }
    Some(obj)
}

fn resp_text(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if let Some(resolver) = v8::PromiseResolver::new(scope) {
        let _ = resolver.resolve(scope, args.data());
        rv.set(resolver.get_promise(scope).into());
    }
}

fn resp_json(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if let Some(resolver) = v8::PromiseResolver::new(scope) {
        if let Some(s) = args.data().to_string(scope) {
            if let Some(parsed) = v8::json::parse(scope, s) {
                let _ = resolver.resolve(scope, parsed);
            }
        }
        rv.set(resolver.get_promise(scope).into());
    }
}

fn xhr_constructor(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    if args.new_target().is_undefined() {
        throw_type_error(
            scope,
            "Failed to construct 'XMLHttpRequest': Please use the 'new' operator.",
        );
        return;
    }
    let this = args.this();
    set_obj_str(scope, this, "_method", "GET");
    set_obj_str(scope, this, "_url", "");
    set_obj_str(scope, this, "responseText", "");
    if let Some(k) = v8::String::new(scope, "status") {
        let zero = v8::Integer::new(scope, 0).into();
        let _ = this.set(scope, k.into(), zero);
    }
    if let Some(k) = v8::String::new(scope, "_async") {
        let t = v8::Boolean::new(scope, true).into();
        let _ = this.set(scope, k.into(), t);
    }
    if let Some(k) = v8::String::new(scope, "_headers") {
        let empty = v8::Object::new(scope).into();
        let _ = this.set(scope, k.into(), empty);
    }
    if let (Some(k), Some(f)) = (v8::String::new(scope, "open"), v8::Function::new(scope, xhr_open))
    {
        let _ = this.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8::String::new(scope, "setRequestHeader"),
        v8::Function::new(scope, xhr_set_header),
    ) {
        let _ = this.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (v8::String::new(scope, "send"), v8::Function::new(scope, xhr_send))
    {
        let _ = this.set(scope, k.into(), f.into());
    }
}

fn xhr_open(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let method = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope).to_uppercase())
        .unwrap_or_else(|| "GET".to_string());
    let url = args
        .get(1)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let is_async = if args.length() >= 3 {
        args.get(2).boolean_value(scope)
    } else {
        true
    };
    set_obj_str(scope, this, "_method", &method);
    set_obj_str(scope, this, "_url", &url);
    if let Some(k) = v8::String::new(scope, "_async") {
        let val = v8::Boolean::new(scope, is_async).into();
        let _ = this.set(scope, k.into(), val);
    }
}

fn xhr_set_header(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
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
    if let Some(hk) = v8::String::new(scope, "_headers") {
        if let Some(hv) = this.get(scope, hk.into()) {
            if let Ok(hobj) = v8::Local::<v8::Object>::try_from(hv) {
                set_obj_str(scope, hobj, &name, &val);
            }
        }
    }
}

fn xhr_send(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let method = get_obj_str(scope, this, "_method");
    let url = get_obj_str(scope, this, "_url");
    let is_async = v8::String::new(scope, "_async")
        .and_then(|k| this.get(scope, k.into()))
        .map(|v| v.boolean_value(scope))
        .unwrap_or(true);

    let body = if !args.get(0).is_undefined() && !args.get(0).is_null() {
        args.get(0)
            .to_string(scope)
            .map(|s| s.to_rust_string_lossy(scope).into_bytes())
    } else {
        None
    };

    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(hk) = v8::String::new(scope, "_headers") {
        if let Some(hv) = this.get(scope, hk.into()) {
            if let Ok(hobj) = v8::Local::<v8::Object>::try_from(hv) {
                if let Some(names) = hobj.get_own_property_names(scope, Default::default()) {
                    for i in 0..names.length() {
                        if let Some(kn) = names.get_index(scope, i) {
                            if let Some(val) = hobj.get(scope, kn) {
                                let ks = kn
                                    .to_string(scope)
                                    .map(|s| s.to_rust_string_lossy(scope))
                                    .unwrap_or_default();
                                let vs = val
                                    .to_string(scope)
                                    .map(|s| s.to_rust_string_lossy(scope))
                                    .unwrap_or_default();
                                headers.push((ks, vs));
                            }
                        }
                    }
                }
            }
        }
    }

    let Some((transport, cookies, ua, wd_opt, sem)) = scope.get_slot::<SessionState>().map(|s| {
        (
            Arc::clone(&s.transport),
            Arc::clone(&s.cookies),
            s.profile.user_agent.clone(),
            s.watchdog_state.clone(),
            Arc::clone(&s.sync_xhr_sem),
        )
    }) else {
        return;
    };

    // Sync XHR acquires a permit from `sync_xhr_sem` + enters `IoSuspendGuard`
    // so Watchdog deducts I/O wait time from CPU budget.
    let _permit = if !is_async {
        sem.try_acquire().ok()
    } else {
        None
    };
    let _io_guard = wd_opt.as_ref().map(|w| IoSuspendGuard::new(Arc::clone(w)));

    let req = NetRequest {
        method,
        url,
        headers,
        body,
    };

    match execute_transport_blocking(transport, cookies, req, &ua) {
        Ok(resp) => {
            if let Some(k) = v8::String::new(scope, "status") {
                let status_val = v8::Integer::new(scope, resp.status as i32).into();
                let _ = this.set(scope, k.into(), status_val);
            }
            let text = String::from_utf8_lossy(&resp.body);
            set_obj_str(scope, this, "responseText", &text);
            if let Some(k) = v8::String::new(scope, "onload") {
                if let Some(cb_val) = this.get(scope, k.into()) {
                    if let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) {
                        let _ = cb_fn.call(scope, this.into(), &[]);
                    }
                }
            }
        }
        Err(err) => {
            throw_type_error(scope, &err.to_string());
        }
    }
}

fn set_obj_str(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>, key: &str, val: &str) {
    if let (Some(k), Some(v)) = (v8::String::new(scope, key), v8::String::new(scope, val)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
}

fn get_obj_str(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>, key: &str) -> String {
    v8::String::new(scope, key)
        .and_then(|k| obj.get(scope, k.into()))
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default()
}
