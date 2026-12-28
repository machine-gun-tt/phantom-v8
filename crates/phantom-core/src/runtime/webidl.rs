//! WebIDL-compliant V8 bindings:
//! 1. Prototype-level Accessor (`get <prop>`, no `.prototype`)
//! 2. `Illegal constructor` on non-constructible interfaces
//! 3. `Illegal invocation` on wrong `this` receiver
//! 4. `Window -> WindowProperties -> EventTarget` inheritance chain
//! 5. `O(1)` dynamic identity reading from `DeviceProfile` stored in `Isolate` slot.

use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::profile::{ClockMode, DeviceProfile};

/// Brand tags stored in internal field 0 of WebIDL interface instances.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrandTag {
    Window = 1,
    Navigator = 2,
    Screen = 3,
    Performance = 4,
    EventTarget = 5,
    Document = 6,
}

/// Active per-slot profile stored in `v8::Isolate` slot for `O(1)` getter access.
pub struct ActiveProfile(pub DeviceProfile);

/// Helper to throw a V8 `TypeError` with a static message.
fn throw_type_error(scope: &mut v8::HandleScope, msg: &str) {
    if let Some(s) = v8::String::new(scope, msg) {
        let err = v8::Exception::type_error(scope, s);
        scope.throw_exception(err);
    }
}

/// Wraps a V8 callback body in `catch_unwind` so Rust panics never unwind across FFI.
fn with_catch_unwind<F>(scope: &mut v8::HandleScope, f: F)
where
    F: FnOnce(&mut v8::HandleScope),
{
    if catch_unwind(AssertUnwindSafe(|| f(scope))).is_err() {
        throw_type_error(scope, "Internal engine panic in native binding");
    }
}

/// Constructor callback that unconditionally throws `TypeError: Illegal constructor`.
pub fn illegal_constructor(
    scope: &mut v8::HandleScope,
    _args: v8::FunctionCallbackArguments,
    _rv: v8::ReturnValue,
) {
    with_catch_unwind(scope, |s| {
        throw_type_error(s, "Illegal constructor");
    });
}

/// Verifies that `this` is an object with internal field 0 matching `expected`.
fn check_brand(
    scope: &mut v8::HandleScope,
    this: v8::Local<v8::Object>,
    expected: BrandTag,
) -> bool {
    if this.internal_field_count() < 1 {
        throw_type_error(scope, "Illegal invocation");
        return false;
    }
    let Some(val) = this.get_internal_field(scope, 0) else {
        throw_type_error(scope, "Illegal invocation");
        return false;
    };
    let Some(tag) = v8::Local::<v8::Value>::try_from(val)
        .ok()
        .and_then(|v| v.int32_value(scope))
    else {
        throw_type_error(scope, "Illegal invocation");
        return false;
    };
    if tag != expected as i32 {
        throw_type_error(scope, "Illegal invocation");
        return false;
    }
    true
}

/// Macro to define a branded prototype-level getter reading `DeviceProfile` in `O(1)`.
macro_rules! define_profile_getter {
    ($fn_name:ident, $brand:expr, $body:expr) => {
        pub fn $fn_name(
            scope: &mut v8::HandleScope,
            args: v8::FunctionCallbackArguments,
            mut rv: v8::ReturnValue,
        ) {
            with_catch_unwind(scope, |s| {
                if !check_brand(s, args.this(), $brand) {
                    return;
                }
                let Some(profile) = s.get_slot::<ActiveProfile>().map(|p| p.0.clone()) else {
                    throw_type_error(s, "Missing ActiveProfile in Isolate slot");
                    return;
                };
                let handler: fn(&mut v8::HandleScope, &DeviceProfile, &mut v8::ReturnValue) = $body;
                handler(s, &profile, &mut rv);
            });
        }
    };
}

define_profile_getter!(nav_user_agent, BrandTag::Navigator, |s, p, rv| {
    if let Some(v) = v8::String::new(s, &p.user_agent) {
        rv.set(v.into());
    }
});

define_profile_getter!(nav_platform, BrandTag::Navigator, |s, p, rv| {
    if let Some(v) = v8::String::new(s, &p.platform) {
        rv.set(v.into());
    }
});

define_profile_getter!(nav_language, BrandTag::Navigator, |s, p, rv| {
    if let Some(v) = v8::String::new(s, &p.language) {
        rv.set(v.into());
    }
});

define_profile_getter!(nav_languages, BrandTag::Navigator, |s, p, rv| {
    let arr = v8::Array::new(s, p.languages.len() as i32);
    for (i, lang) in p.languages.iter().enumerate() {
        if let Some(v) = v8::String::new(s, lang) {
            arr.set_index(s, i as u32, v.into());
        }
    }
    rv.set(arr.into());
});

define_profile_getter!(nav_hardware_concurrency, BrandTag::Navigator, |s, p, rv| {
    rv.set(v8::Integer::new_from_unsigned(s, p.hardware_concurrency).into());
});

define_profile_getter!(nav_device_memory, BrandTag::Navigator, |s, p, rv| {
    rv.set(v8::Number::new(s, p.device_memory).into());
});

define_profile_getter!(screen_width, BrandTag::Screen, |s, p, rv| {
    rv.set(v8::Integer::new_from_unsigned(s, p.screen_width).into());
});

define_profile_getter!(screen_height, BrandTag::Screen, |s, p, rv| {
    rv.set(v8::Integer::new_from_unsigned(s, p.screen_height).into());
});

define_profile_getter!(screen_color_depth, BrandTag::Screen, |s, p, rv| {
    rv.set(v8::Integer::new_from_unsigned(s, p.color_depth).into());
});

define_profile_getter!(win_device_pixel_ratio, BrandTag::Window, |s, p, rv| {
    rv.set(v8::Number::new(s, p.device_pixel_ratio).into());
});

pub fn perf_now(
    scope: &mut v8::HandleScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
) {
    with_catch_unwind(scope, |s| {
        if !check_brand(s, args.this(), BrandTag::Performance) {
            return;
        }
        let ms = match s.get_slot::<ActiveProfile>().map(|p| p.0.clock_mode) {
            Some(ClockMode::Virtual { base_epoch_ms }) => (base_epoch_ms % 1_000_000) as f64,
            _ => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| (d.as_secs_f64() * 1000.0) % 1_000_000.0)
                .unwrap_or(0.0),
        };
        rv.set(v8::Number::new(s, ms).into());
    });
}

/// Attaches a WebIDL prototype-level getter (`set_accessor_property`) with
/// `remove_prototype()` so `Object.getOwnPropertyDescriptor(Proto, prop).get.prototype === undefined`
/// and `.name === "get <prop>"`.
fn add_proto_getter(
    scope: &mut v8::HandleScope,
    proto: v8::Local<v8::ObjectTemplate>,
    prop_name: &str,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(name) = v8::String::new(scope, prop_name) else {
        return;
    };
    let getter = v8::FunctionTemplate::new(scope, callback);
    getter.remove_prototype();
    let getter_name = format!("get {prop_name}");
    if let Some(gn) = v8::String::new(scope, &getter_name) {
        getter.set_class_name(gn);
    }
    proto.set_accessor_property(
        name.into(),
        Some(getter),
        None,
        v8::PropertyAttribute::NONE,
    );
}

/// Installs the WebIDL-compliant `Window -> WindowProperties -> EventTarget` chain,
/// `Navigator`, `Screen`, `Performance`, and `Document` onto a fresh `v8::Context`.
pub fn install_webidl_globals(scope: &mut v8::ContextScope<v8::HandleScope>) {
    let global = scope.get_current_context().global(scope);

    // 1. EventTarget -> WindowProperties -> Window
    let event_target_ctor = v8::FunctionTemplate::new(scope, illegal_constructor);
    if let Some(n) = v8::String::new(scope, "EventTarget") {
        event_target_ctor.set_class_name(n);
    }

    let win_props_ctor = v8::FunctionTemplate::new(scope, illegal_constructor);
    if let Some(n) = v8::String::new(scope, "WindowProperties") {
        win_props_ctor.set_class_name(n);
    }
    win_props_ctor.inherit(event_target_ctor);

    let window_ctor = v8::FunctionTemplate::new(scope, illegal_constructor);
    if let Some(n) = v8::String::new(scope, "Window") {
        window_ctor.set_class_name(n);
    }
    window_ctor.inherit(win_props_ctor);
    let window_proto = window_ctor.prototype_template(scope);
    add_proto_getter(scope, window_proto, "devicePixelRatio", win_device_pixel_ratio);

    // 2. Navigator
    let nav_ctor = v8::FunctionTemplate::new(scope, illegal_constructor);
    if let Some(n) = v8::String::new(scope, "Navigator") {
        nav_ctor.set_class_name(n);
    }
    nav_ctor.instance_template(scope).set_internal_field_count(1);
    let nav_proto = nav_ctor.prototype_template(scope);
    add_proto_getter(scope, nav_proto, "userAgent", nav_user_agent);
    add_proto_getter(scope, nav_proto, "platform", nav_platform);
    add_proto_getter(scope, nav_proto, "language", nav_language);
    add_proto_getter(scope, nav_proto, "languages", nav_languages);
    add_proto_getter(scope, nav_proto, "hardwareConcurrency", nav_hardware_concurrency);
    add_proto_getter(scope, nav_proto, "deviceMemory", nav_device_memory);

    // 3. Screen
    let screen_ctor = v8::FunctionTemplate::new(scope, illegal_constructor);
    if let Some(n) = v8::String::new(scope, "Screen") {
        screen_ctor.set_class_name(n);
    }
    screen_ctor.instance_template(scope).set_internal_field_count(1);
    let screen_proto = screen_ctor.prototype_template(scope);
    add_proto_getter(scope, screen_proto, "width", screen_width);
    add_proto_getter(scope, screen_proto, "height", screen_height);
    add_proto_getter(scope, screen_proto, "colorDepth", screen_color_depth);

    // 4. Performance
    let perf_ctor = v8::FunctionTemplate::new(scope, illegal_constructor);
    if let Some(n) = v8::String::new(scope, "Performance") {
        perf_ctor.set_class_name(n);
    }
    perf_ctor.instance_template(scope).set_internal_field_count(1);
    let perf_proto = perf_ctor.prototype_template(scope);
    if let Some(now_name) = v8::String::new(scope, "now") {
        let now_fn = v8::FunctionTemplate::new(scope, perf_now);
        now_fn.remove_prototype();
        perf_proto.set(now_name.into(), now_fn.into());
    }

    // Expose constructors on globalThis
    let ctors: [(&str, v8::Local<v8::FunctionTemplate>); 6] = [
        ("EventTarget", event_target_ctor),
        ("WindowProperties", win_props_ctor),
        ("Window", window_ctor),
        ("Navigator", nav_ctor),
        ("Screen", screen_ctor),
        ("Performance", perf_ctor),
    ];
    for (name, tpl) in ctors {
        if let (Some(k), Some(f)) = (v8::String::new(scope, name), tpl.get_function(scope)) {
            global.set(scope, k.into(), f.into());
        }
    }

    // Set Window prototype chain on globalThis
    if let Some(win_fn) = window_ctor.get_function(scope) {
        if let Some(proto_k) = v8::String::new(scope, "prototype") {
            if let Some(win_proto_obj) = win_fn.get(scope, proto_k.into()) {
                global.set_prototype(scope, win_proto_obj);
            }
        }
    }

    // Instantiate branded singletons: navigator, screen, performance
    let instantiate = |s: &mut v8::ContextScope<v8::HandleScope>,
                       tpl: v8::Local<v8::FunctionTemplate>,
                       brand: BrandTag,
                       prop: &str| {
        if let Some(inst) = tpl.instance_template(s).new_instance(s) {
            let tag_val = v8::Integer::new(s, brand as i32);
            inst.set_internal_field(0, tag_val.into());
            if let Some(fn_obj) = tpl.get_function(s) {
                if let Some(pk) = v8::String::new(s, "prototype") {
                    if let Some(proto_obj) = fn_obj.get(s, pk.into()) {
                        inst.set_prototype(s, proto_obj);
                    }
                }
            }
            if let Some(k) = v8::String::new(s, prop) {
                global.set(s, k.into(), inst.into());
            }
        }
    };

    instantiate(scope, nav_ctor, BrandTag::Navigator, "navigator");
    instantiate(scope, screen_ctor, BrandTag::Screen, "screen");
    instantiate(scope, perf_ctor, BrandTag::Performance, "performance");
}
