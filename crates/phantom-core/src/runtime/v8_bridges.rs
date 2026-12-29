//! V8 native bridges for `mathk-sys`, `SessionClock` (time + timezone), and `Crypto` (`SubtleCrypto`).

use crate::clock::ClockMode;
use crate::crypto;
use crate::runtime::trampoline::throw_type_error;
use crate::runtime::webidl::{check_brand, BrandTag, SessionState};

/// Installs `mathk_sys::usin` / `ucos`, `SessionClock` (`Date.now`, `getTimezoneOffset`, `Intl`), and `Crypto`.
pub fn install_runtime_bridges(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    install_mathk_functions(scope, global);
    install_clock_and_tz_bridges(scope, global);
    install_crypto_bridges(scope, global);
    crate::runtime::v8_dom::install_dom_and_storage_bridges(scope, global);
    crate::runtime::v8_net::install_net_bridges(scope, global);
}

fn install_mathk_functions(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    let Some(math_key) = v8::String::new(scope, "Math") else {
        return;
    };
    let Some(math_val) = global.get(scope, math_key.into()) else {
        return;
    };
    let Ok(math_obj) = v8::Local::<v8::Object>::try_from(math_val) else {
        return;
    };
    set_native_fn(scope, math_obj, "sin", native_math_sin);
    set_native_fn(scope, math_obj, "cos", native_math_cos);

    // Deterministic Math.random when ClockMode::DeterministicVirtual is active.
    let deterministic = scope
        .get_slot::<SessionState>()
        .is_some_and(|s| matches!(s.profile.clock_mode, ClockMode::DeterministicVirtual { .. }));
    if deterministic {
        set_native_fn(scope, math_obj, "random", native_math_random);
    }
}

fn install_clock_and_tz_bridges(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    if let Some(date_key) = v8::String::new(scope, "Date") {
        if let Some(date_val) = global.get(scope, date_key.into()) {
            if let Ok(date_obj) = v8::Local::<v8::Object>::try_from(date_val) {
                set_native_fn(scope, date_obj, "now", native_date_now);
                if let Some(proto_key) = v8::String::new(scope, "prototype") {
                    if let Some(proto_val) = date_obj.get(scope, proto_key.into()) {
                        if let Ok(proto_obj) = v8::Local::<v8::Object>::try_from(proto_val) {
                            set_native_fn(
                                scope,
                                proto_obj,
                                "getTimezoneOffset",
                                native_date_get_timezone_offset,
                            );
                        }
                    }
                }
            }
        }
    }

    // Provide per-session Intl.DateTimeFormat().resolvedOptions() backed by profile.timezone
    // and profile.language without mutating process-global TZ or requiring external icudtl.dat.
    let (tz, lang) = scope
        .get_slot::<SessionState>()
        .map(|s| (s.profile.timezone.clone(), s.profile.language.clone()))
        .unwrap_or_else(|| ("UTC".to_string(), "en-US".to_string()));
    let escaped_tz = tz.replace('\\', "\\\\").replace('"', "\\\"");
    let escaped_lang = lang.replace('\\', "\\\\").replace('"', "\\\"");
    let patch_js = format!(
        r#"(function() {{
            if (typeof Intl === 'undefined') {{ globalThis.Intl = {{}}; }}
            function DateTimeFormat(locales, options) {{
                if (!(this instanceof DateTimeFormat)) return new DateTimeFormat(locales, options);
                this._tz = (options && options.timeZone) ? String(options.timeZone) : "{escaped_tz}";
                this._locale = (typeof locales === 'string' && locales) ? locales : "{escaped_lang}";
            }}
            DateTimeFormat.prototype.resolvedOptions = function resolvedOptions() {{
                return {{
                    locale: this._locale,
                    calendar: "gregory",
                    numberingSystem: "latn",
                    timeZone: this._tz
                }};
            }};
            Intl.DateTimeFormat = DateTimeFormat;
        }})()"#
    );
        if let Some(code) = v8::String::new(scope, &patch_js) {
        if let Some(script) = v8::Script::compile(scope, code, None) {
            let _ = script.run(scope);
        }
    }

    // Native TextEncoder / TextDecoder
    let te_ctor = v8::Function::new(scope, text_encoder_ctor);
    if let (Some(k), Some(f)) = (v8::String::new(scope, "TextEncoder"), te_ctor) {
        let _ = global.set(scope, k.into(), f.into());
    }
    let td_ctor = v8::Function::new(scope, text_decoder_ctor);
    if let (Some(k), Some(f)) = (v8::String::new(scope, "TextDecoder"), td_ctor) {
        let _ = global.set(scope, k.into(), f.into());
    }
}

fn text_encoder_ctor(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let obj = v8::Object::new(scope);
    if let Some(enc_fn) = v8::Function::new(
        scope,
        |scope: &mut v8::HandleScope,
         args: v8::FunctionCallbackArguments,
         mut rv: v8::ReturnValue| {
            let s = args
                .get(0)
                .to_string(scope)
                .map(|v| v.to_rust_string_lossy(scope))
                .unwrap_or_default();
            let bytes = s.into_bytes();
            let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
            let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
            if let Some(u8a) = v8::Uint8Array::new(scope, ab, 0, ab.byte_length()) {
                rv.set(u8a.into());
            }
        },
    ) {
        if let Some(k) = v8::String::new(scope, "encode") {
            let _ = obj.set(scope, k.into(), enc_fn.into());
        }
    }
    if let (Some(k), Some(v)) = (
        v8::String::new(scope, "encoding"),
        v8::String::new(scope, "utf-8"),
    ) {
        let _ = obj.set(scope, k.into(), v.into());
    }
    let _ = args;
    rv.set(obj.into());
}

fn text_decoder_ctor(
    scope: &mut v8::HandleScope,
    _args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let obj = v8::Object::new(scope);
    if let Some(dec_fn) = v8::Function::new(
        scope,
        |scope: &mut v8::HandleScope,
         args: v8::FunctionCallbackArguments,
         mut rv: v8::ReturnValue| {
            let val = args.get(0);
            let bytes = if let Ok(abv) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
                let mut buf = vec![0u8; abv.byte_length()];
                abv.copy_contents(&mut buf);
                buf
            } else if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
                let bs = ab.get_backing_store();
                bs.iter().take(ab.byte_length()).map(|b| b.get()).collect()
            } else {
                Vec::new()
            };
            let s = String::from_utf8_lossy(&bytes);
            if let Some(out) = v8::String::new(scope, &s) {
                rv.set(out.into());
            }
        },
    ) {
        if let Some(k) = v8::String::new(scope, "decode") {
            let _ = obj.set(scope, k.into(), dec_fn.into());
        }
    }
    if let (Some(k), Some(v)) = (
        v8::String::new(scope, "encoding"),
        v8::String::new(scope, "utf-8"),
    ) {
        let _ = obj.set(scope, k.into(), v.into());
    }
    rv.set(obj.into());
}

fn install_crypto_bridges(scope: &mut v8::HandleScope, global: v8::Local<v8::Object>) {
    let Some(crypto_key) = v8::String::new(scope, "crypto") else {
        return;
    };
    let Some(crypto_obj) = create_brand_obj(scope, BrandTag::Crypto) else {
        return;
    };
    set_native_fn(scope, crypto_obj, "getRandomValues", native_get_random_values);
    set_native_fn(scope, crypto_obj, "randomUUID", native_random_uuid);

    if let Some(subtle_obj) = create_brand_obj(scope, BrandTag::SubtleCrypto) {
        set_native_fn(scope, subtle_obj, "digest", native_subtle_digest);
        set_native_fn(scope, subtle_obj, "importKey", native_subtle_import_key);
        set_native_fn(scope, subtle_obj, "sign", native_subtle_sign);
        set_native_fn(scope, subtle_obj, "verify", native_subtle_verify);
        set_native_fn(scope, subtle_obj, "encrypt", native_subtle_encrypt);
        set_native_fn(scope, subtle_obj, "decrypt", native_subtle_decrypt);
        set_native_fn(scope, subtle_obj, "deriveBits", native_subtle_derive_bits);
        if let Some(subtle_key) = v8::String::new(scope, "subtle") {
            crypto_obj.define_own_property(
                scope,
                subtle_key.into(),
                subtle_obj.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
    }

    global.define_own_property(
        scope,
        crypto_key.into(),
        crypto_obj.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
    );
}

fn create_brand_obj<'s>(
    scope: &mut v8::HandleScope<'s>,
    tag: BrandTag,
) -> Option<v8::Local<'s, v8::Object>> {
    let tpl = v8::ObjectTemplate::new(scope);
    tpl.set_internal_field_count(1);
    let obj = tpl.new_instance(scope)?;
    let tag_val = v8::Integer::new(scope, tag as i32);
    obj.set_internal_field(0, tag_val.into());
    Some(obj)
}

fn set_native_fn(
    scope: &mut v8::HandleScope,
    target: v8::Local<v8::Object>,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(key) = v8::String::new(scope, name) else {
        return;
    };
    let builder = v8::FunctionTemplate::builder(cb).build(scope);
    builder.remove_prototype();
    if let Some(func) = builder.get_function(scope) {
        target.define_own_property(
            scope,
            key.into(),
            func.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

fn native_math_sin(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let x = args.get(0).number_value(scope).unwrap_or(f64::NAN);
    rv.set_double(mathk_sys::usin(x));
}

fn native_math_cos(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let x = args.get(0).number_value(scope).unwrap_or(f64::NAN);
    rv.set_double(mathk_sys::ucos(x));
}

fn native_math_random(
    scope: &mut v8::HandleScope,
    _args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let val = scope
        .get_slot_mut::<SessionState>()
        .map(|s| s.clock.next_random_f64())
        .unwrap_or(0.0);
    rv.set_double(val);
}

fn native_date_now(
    scope: &mut v8::HandleScope,
    _args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let now = scope
        .get_slot::<SessionState>()
        .map(|s| s.clock.now_ms() as f64)
        .unwrap_or(0.0);
    rv.set_double(now);
}

fn native_date_get_timezone_offset(
    scope: &mut v8::HandleScope,
    _args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let offset = scope
        .get_slot::<SessionState>()
        .map(|s| s.clock.timezone_offset_minutes(&s.profile.timezone))
        .unwrap_or(0);
    rv.set_int32(offset);
}

fn native_get_random_values(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::Crypto) {
        return;
    }
    let arg = args.get(0);
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(arg) else {
        throw_type_error(scope, "Argument 0 must be an ArrayBufferView");
        return;
    };
    let len = view.byte_length();
    if len > 65_536 {
        throw_type_error(
            scope,
            "QuotaExceededError: The ArrayBufferView's byte length exceeds 65536.",
        );
        return;
    }
    let mut buf = vec![0u8; len];
    let deterministic = scope
        .get_slot::<SessionState>()
        .is_some_and(|s| matches!(s.profile.clock_mode, ClockMode::DeterministicVirtual { .. }));
    if deterministic {
        if let Some(state) = scope.get_slot_mut::<SessionState>() {
            for b in &mut buf {
                *b = (state.clock.next_random_f64() * 256.0) as u8;
            }
        }
    } else if crypto::get_random_values(&mut buf).is_err() {
        throw_type_error(scope, "Failed to generate secure random bytes");
        return;
    }
    if let Some(ab) = view.buffer(scope) {
        let store = ab.get_backing_store();
        let offset = view.byte_offset();
        for (i, byte) in buf.iter().enumerate() {
            if let Some(cell) = store.get(offset + i) {
                cell.set(*byte);
            }
        }
    }
    rv.set(arg);
}

fn native_random_uuid(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::Crypto) {
        return;
    }
    let mut b = [0u8; 16];
    let _ = crypto::get_random_values(&mut b);
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    );
    if let Some(s) = v8::String::new(scope, &uuid) {
        rv.set(s.into());
    }
}

fn extract_bytes(scope: &mut v8::HandleScope, val: v8::Local<v8::Value>) -> Option<Vec<u8>> {
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        let mut out = vec![0u8; view.byte_length()];
        view.copy_contents(&mut out);
        return Some(out);
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        let store = ab.get_backing_store();
        let len = ab.byte_length();
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            out.push(store.get(i).map(|c| c.get()).unwrap_or(0));
        }
        return Some(out);
    }
    let _ = scope;
    None
}

fn make_array_buffer<'s>(
    scope: &mut v8::HandleScope<'s>,
    bytes: &[u8],
) -> Option<v8::Local<'s, v8::ArrayBuffer>> {
    let ab = v8::ArrayBuffer::new(scope, bytes.len());
    let store = ab.get_backing_store();
    for (i, b) in bytes.iter().enumerate() {
        if let Some(cell) = store.get(i) {
            cell.set(*b);
        }
    }
    Some(ab)
}

fn resolve_algorithm_name(scope: &mut v8::HandleScope, val: v8::Local<v8::Value>) -> String {
    if val.is_string() {
        return val.to_rust_string_lossy(scope);
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        if let Some(k) = v8::String::new(scope, "name") {
            if let Some(v) = obj.get(scope, k.into()) {
                return v.to_rust_string_lossy(scope);
            }
        }
    }
    String::new()
}

fn native_subtle_digest(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::SubtleCrypto) {
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let alg = resolve_algorithm_name(scope, args.get(0));
    let Some(data) = extract_bytes(scope, args.get(1)) else {
        if let Some(msg) = v8::String::new(scope, "Data must be BufferSource") {
            let err = v8::Exception::type_error(scope, msg);
            resolver.reject(scope, err);
        }
        rv.set(resolver.get_promise(scope).into());
        return;
    };
    match crypto::subtle_digest(&alg, &data) {
        Ok(out) => {
            if let Some(ab) = make_array_buffer(scope, &out) {
                resolver.resolve(scope, ab.into());
            }
        }
        Err(e) => {
            if let Some(msg) = v8::String::new(scope, &e.to_string()) {
                let err = v8::Exception::type_error(scope, msg);
                resolver.reject(scope, err);
            }
        }
    }
    rv.set(resolver.get_promise(scope).into());
}

fn native_subtle_import_key(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::SubtleCrypto) {
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let format = args.get(0).to_rust_string_lossy(scope);
    if format != "raw" {
        if let Some(msg) = v8::String::new(scope, "Only raw key format is supported") {
            let err = v8::Exception::type_error(scope, msg);
            resolver.reject(scope, err);
        }
        rv.set(resolver.get_promise(scope).into());
        return;
    }
    let Some(key_bytes) = extract_bytes(scope, args.get(1)) else {
        if let Some(msg) = v8::String::new(scope, "KeyData must be BufferSource") {
            let err = v8::Exception::type_error(scope, msg);
            resolver.reject(scope, err);
        }
        rv.set(resolver.get_promise(scope).into());
        return;
    };
    let key_obj = v8::Object::new(scope);
    if let (Some(k), Some(ab)) = (v8::String::new(scope, "_raw"), make_array_buffer(scope, &key_bytes)) {
        key_obj.set(scope, k.into(), ab.into());
    }
    resolver.resolve(scope, key_obj.into());
    rv.set(resolver.get_promise(scope).into());
}

fn native_subtle_sign(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::SubtleCrypto) {
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let key_bytes = extract_raw_key(scope, args.get(1));
    let data = extract_bytes(scope, args.get(2));
    match (key_bytes, data) {
        (Some(k), Some(d)) => {
            let sig = crypto::subtle_hmac_sha256(&k, &d);
            if let Some(ab) = make_array_buffer(scope, &sig) {
                resolver.resolve(scope, ab.into());
            }
        }
        _ => {
            if let Some(msg) = v8::String::new(scope, "Invalid CryptoKey or data") {
                let err = v8::Exception::type_error(scope, msg);
                resolver.reject(scope, err);
            }
        }
    }
    rv.set(resolver.get_promise(scope).into());
}

fn native_subtle_verify(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::SubtleCrypto) {
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let key_bytes = extract_raw_key(scope, args.get(1));
    let sig = extract_bytes(scope, args.get(2));
    let data = extract_bytes(scope, args.get(3));
    match (key_bytes, sig, data) {
        (Some(k), Some(s), Some(d)) => {
            let ok = crypto::subtle_hmac_sha256_verify(&k, &d, &s);
            let b = v8::Boolean::new(scope, ok);
            resolver.resolve(scope, b.into());
        }
        _ => {
            if let Some(msg) = v8::String::new(scope, "Invalid arguments to subtle.verify") {
                let err = v8::Exception::type_error(scope, msg);
                resolver.reject(scope, err);
            }
        }
    }
    rv.set(resolver.get_promise(scope).into());
}

fn extract_raw_key(scope: &mut v8::HandleScope, val: v8::Local<v8::Value>) -> Option<Vec<u8>> {
    let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
    let k = v8::String::new(scope, "_raw")?;
    let v = obj.get(scope, k.into())?;
    extract_bytes(scope, v)
}

fn extract_obj_bytes(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>, prop: &str) -> Option<Vec<u8>> {
    let k = v8::String::new(scope, prop)?;
    let v = obj.get(scope, k.into())?;
    extract_bytes(scope, v)
}

fn native_subtle_encrypt(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::SubtleCrypto) {
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let alg_name = resolve_algorithm_name(scope, args.get(0)).to_ascii_uppercase();
    let alg_obj = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    let key = extract_raw_key(scope, args.get(1));
    let data = extract_bytes(scope, args.get(2));

    let res = match (alg_name.as_str(), alg_obj, key, data) {
        ("AES-GCM", Some(ao), Some(k), Some(d)) => {
            let iv = extract_obj_bytes(scope, ao, "iv").unwrap_or_default();
            let aad = extract_obj_bytes(scope, ao, "additionalData").unwrap_or_default();
            crypto::subtle_aes_gcm_encrypt(&k, &iv, &aad, &d)
        }
        ("AES-CBC", Some(ao), Some(k), Some(d)) => {
            let iv = extract_obj_bytes(scope, ao, "iv").unwrap_or_default();
            crypto::subtle_aes_cbc_encrypt(&k, &iv, &d)
        }
        ("AES-CTR", Some(ao), Some(k), Some(d)) => {
            let ctr = extract_obj_bytes(scope, ao, "counter").unwrap_or_default();
            crypto::subtle_aes_ctr_crypt(&k, &ctr, &d)
        }
        _ => Err(crate::error::EngineError::InvalidArgument(format!(
            "Unsupported or invalid encrypt algorithm: {alg_name}"
        ))),
    };

    match res {
        Ok(ct) => {
            if let Some(ab) = make_array_buffer(scope, &ct) {
                resolver.resolve(scope, ab.into());
            }
        }
        Err(e) => {
            if let Some(msg) = v8::String::new(scope, &e.to_string()) {
                let err = v8::Exception::type_error(scope, msg);
                resolver.reject(scope, err);
            }
        }
    }
    rv.set(resolver.get_promise(scope).into());
}

fn native_subtle_decrypt(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::SubtleCrypto) {
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let alg_name = resolve_algorithm_name(scope, args.get(0)).to_ascii_uppercase();
    let alg_obj = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    let key = extract_raw_key(scope, args.get(1));
    let data = extract_bytes(scope, args.get(2));

    let res = match (alg_name.as_str(), alg_obj, key, data) {
        ("AES-GCM", Some(ao), Some(k), Some(d)) => {
            let iv = extract_obj_bytes(scope, ao, "iv").unwrap_or_default();
            let aad = extract_obj_bytes(scope, ao, "additionalData").unwrap_or_default();
            crypto::subtle_aes_gcm_decrypt(&k, &iv, &aad, &d)
        }
        ("AES-CBC", Some(ao), Some(k), Some(d)) => {
            let iv = extract_obj_bytes(scope, ao, "iv").unwrap_or_default();
            crypto::subtle_aes_cbc_decrypt(&k, &iv, &d)
        }
        ("AES-CTR", Some(ao), Some(k), Some(d)) => {
            let ctr = extract_obj_bytes(scope, ao, "counter").unwrap_or_default();
            crypto::subtle_aes_ctr_crypt(&k, &ctr, &d)
        }
        _ => Err(crate::error::EngineError::InvalidArgument(format!(
            "Unsupported or invalid decrypt algorithm: {alg_name}"
        ))),
    };

    match res {
        Ok(pt) => {
            if let Some(ab) = make_array_buffer(scope, &pt) {
                resolver.resolve(scope, ab.into());
            }
        }
        Err(e) => {
            if let Some(msg) = v8::String::new(scope, &e.to_string()) {
                let err = v8::Exception::type_error(scope, msg);
                resolver.reject(scope, err);
            }
        }
    }
    rv.set(resolver.get_promise(scope).into());
}

fn native_subtle_derive_bits(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    if !check_brand(scope, args.this(), BrandTag::SubtleCrypto) {
        return;
    }
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let alg_name = resolve_algorithm_name(scope, args.get(0)).to_ascii_uppercase();
    let alg_obj = v8::Local::<v8::Object>::try_from(args.get(0)).ok();
    let key = extract_raw_key(scope, args.get(1));
    let length_bits = args.get(2).uint32_value(scope).unwrap_or(256) as usize;
    let out_bytes = length_bits / 8;

    let res = match (alg_name.as_str(), alg_obj, key) {
        ("PBKDF2", Some(ao), Some(k)) => {
            let salt = extract_obj_bytes(scope, ao, "salt").unwrap_or_default();
            let iters = v8::String::new(scope, "iterations")
                .and_then(|ik| ao.get(scope, ik.into()))
                .and_then(|v| v.uint32_value(scope))
                .unwrap_or(1000);
            crypto::subtle_pbkdf2_sha256(&k, &salt, iters, out_bytes)
        }
        ("HKDF", Some(ao), Some(k)) => {
            let salt = extract_obj_bytes(scope, ao, "salt").unwrap_or_default();
            let info = extract_obj_bytes(scope, ao, "info").unwrap_or_default();
            crypto::subtle_hkdf_sha256(&k, &salt, &info, out_bytes)
        }
        _ => Err(crate::error::EngineError::InvalidArgument(format!(
            "Unsupported deriveBits algorithm: {alg_name}"
        ))),
    };

    match res {
        Ok(bits) => {
            if let Some(ab) = make_array_buffer(scope, &bits) {
                resolver.resolve(scope, ab.into());
            }
        }
        Err(e) => {
            if let Some(msg) = v8::String::new(scope, &e.to_string()) {
                let err = v8::Exception::type_error(scope, msg);
                resolver.reject(scope, err);
            }
        }
    }
    rv.set(resolver.get_promise(scope).into());
}
