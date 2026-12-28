//! JSON-driven WebIDL property binder + `atob`/`btoa` + `kNonMasking` missing-API probe.

use std::collections::HashMap;

use base64_mini::{b64_decode, b64_encode};
use serde::Deserialize;

use crate::runtime::trampoline::throw_type_error;
use crate::runtime::webidl::SessionState;

const EMBEDDED_SCHEMA: &str = include_str!("../../../../profiles/schema/webidl_schema.json");

#[derive(Debug, Deserialize)]
pub struct WebIdlSchema {
    pub interfaces: HashMap<String, InterfaceSchema>,
}

#[derive(Debug, Deserialize)]
pub struct InterfaceSchema {
    #[serde(default)]
    pub readonly_props: HashMap<String, serde_json::Value>,
}

/// Loads the embedded WebIDL schema JSON.
pub fn load_embedded_schema() -> Option<WebIdlSchema> {
    serde_json::from_str(EMBEDDED_SCHEMA).ok()
}

/// Installs schema-driven readonly properties onto interface prototypes.
pub fn apply_schema_to_prototype(
    scope: &mut v8::HandleScope,
    iface_name: &str,
    proto: v8::Local<v8::Object>,
) {
    let Some(schema) = load_embedded_schema() else {
        return;
    };
    let Some(iface) = schema.interfaces.get(iface_name) else {
        return;
    };
    for (k, v) in &iface.readonly_props {
        let Some(key) = v8::String::new(scope, k) else {
            continue;
        };
        if let Some(val) = json_to_v8(scope, v) {
            proto.define_own_property(
                scope,
                key.into(),
                val,
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
    }
}

fn json_to_v8<'s>(
    scope: &mut v8::HandleScope<'s>,
    val: &serde_json::Value,
) -> Option<v8::Local<'s, v8::Value>> {
    match val {
        serde_json::Value::Bool(b) => Some(v8::Boolean::new(scope, *b).into()),
        serde_json::Value::Number(n) => n.as_f64().map(|f| v8::Number::new(scope, f).into()),
        serde_json::Value::String(s) => v8::String::new(scope, s).map(Into::into),
        serde_json::Value::Null => Some(v8::null(scope).into()),
        _ => None,
    }
}

/// `btoa(str)` native implementation.
pub fn native_btoa(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let input = args.get(0).to_rust_string_lossy(scope);
    let mut bytes = Vec::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        if code > 0xFF {
            throw_type_error(scope, "InvalidCharacterError: The string to be encoded contains characters outside of the Latin1 range.");
            return;
        }
        bytes.push(code as u8);
    }
    let encoded = b64_encode(&bytes);
    if let Some(s) = v8::String::new(scope, &encoded) {
        rv.set(s.into());
    }
}

/// `atob(b64)` native implementation.
pub fn native_atob(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    let input = args.get(0).to_rust_string_lossy(scope);
    let Ok(bytes) = b64_decode(&input) else {
        throw_type_error(scope, "InvalidCharacterError: The string to be decoded is not correctly encoded.");
        return;
    };
    let latin1: String = bytes.into_iter().map(|b| b as char).collect();
    if let Some(s) = v8::String::new(scope, &latin1) {
        rv.set(s.into());
    }
}

/// Non-masking named property getter for `mode="trace"` missing-API discovery.
/// Only fires when neither the object nor its prototype chain defines `property`.
pub fn trace_non_masking_getter<'s>(
    scope: &mut v8::HandleScope<'s>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) -> v8::Intercepted {
    if let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) {
        let name = prop_str.to_rust_string_lossy(scope);
        let prefix = args
            .data()
            .to_rust_string_lossy(scope);
        let full = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}.{name}")
        };
        if let Some(state) = scope.get_slot_mut::<SessionState>() {
            if state.missing_apis.len() < 10_000 && !state.missing_apis.contains(&full) {
                state.missing_apis.push(full);
            }
        }
    }
    v8::Intercepted::No
}

/// Attaches a `NON_MASKING | ONLY_INTERCEPT_STRINGS` probe on an `ObjectTemplate`.
pub fn attach_trace_probe<'s>(
    scope: &mut v8::HandleScope<'s>,
    tpl: v8::Local<'s, v8::ObjectTemplate>,
    prefix: &str,
) {
    let Some(data) = v8::String::new(scope, prefix) else {
        return;
    };
    let cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(trace_non_masking_getter)
        .flags(v8::PropertyHandlerFlags::NON_MASKING | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS)
        .data(data.into());
    tpl.set_named_property_handler(cfg);
}

mod base64_mini {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn b64_encode(input: &[u8]) -> String {
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    pub fn b64_decode(input: &str) -> Result<Vec<u8>, ()> {
        let clean: Vec<u8> = input
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        if clean.len() % 4 != 0 {
            return Err(());
        }
        let mut out = Vec::with_capacity((clean.len() / 4) * 3);
        for chunk in clean.as_chunks::<4>().0 {
            let v = |c: u8| -> Result<u32, ()> {
                match c {
                    b'A'..=b'Z' => Ok((c - b'A') as u32),
                    b'a'..=b'z' => Ok((c - b'a' + 26) as u32),
                    b'0'..=b'9' => Ok((c - b'0' + 52) as u32),
                    b'+' => Ok(62),
                    b'/' => Ok(63),
                    _ => Err(()),
                }
            };
            let a = v(chunk[0])?;
            let b = v(chunk[1])?;
            let c = if chunk[2] == b'=' { 0 } else { v(chunk[2])? };
            let d = if chunk[3] == b'=' { 0 } else { v(chunk[3])? };
            let n = (a << 18) | (b << 12) | (c << 6) | d;
            out.push((n >> 16) as u8);
            if chunk[2] != b'=' {
                out.push(((n >> 8) & 0xFF) as u8);
            }
            if chunk[3] != b'=' {
                out.push((n & 0xFF) as u8);
            }
        }
        Ok(out)
    }
}
