//! WebIDL-compliant V8 bindings driven by the 4 fixed static trampolines
//! and `SessionState` stored in `v8::Isolate` slot for O(1) dynamic identity.

use std::sync::Arc;

use slotmap::SecondaryMap;

use crate::canvas::DeterministicCanvas;
use crate::clock::SessionClock;
use crate::dom::{DomArena, NodeKey};
use crate::net::{CassetteTransport, CookieJar, Transport};
use crate::profile::DeviceProfile;
use crate::runtime::blob::BlobURLStore;
use crate::runtime::canary::SharedCanary;
use crate::runtime::trampoline::{
    throw_type_error, trampoline_ctor, trampoline_getter, trampoline_method, ApiId, TouchBitmap,
    TrampolineKind,
};
use crate::runtime::watchdog::WatchdogState;
use crate::runtime::worker::WorkerManager;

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
    Crypto = 7,
    SubtleCrypto = 8,
}

impl BrandTag {
    pub fn as_usize(self) -> usize {
        self as usize
    }
}

/// Per-session state stored in `v8::Isolate` slot for O(1) native binding access.
pub struct SessionState {
    pub profile: Arc<DeviceProfile>,
    pub clock: Arc<SessionClock>,
    pub touch_bits: TouchBitmap,
    pub missing_apis: Vec<String>,
    pub languages_cached: Option<v8::Global<v8::Array>>,
    pub dom: DomArena,
    pub pending_writes: Vec<String>,
    pub canvases: SecondaryMap<NodeKey, DeterministicCanvas>,
    pub transport: Arc<dyn Transport>,
    pub cookies: Arc<CookieJar>,
    pub current_url: String,
    pub sync_xhr_sem: Arc<tokio::sync::Semaphore>,
    pub watchdog_state: Option<Arc<WatchdogState>>,
    pub blobs: BlobURLStore,
    pub workers: WorkerManager,
    pub iframe_contexts: Vec<(NodeKey, v8::Global<v8::Context>)>,
    pub iframe_microtask_queues: Vec<v8::UniqueRef<v8::MicrotaskQueue>>,
    pub canary: Option<SharedCanary>,
}

impl SessionState {
    pub fn new(profile: Arc<DeviceProfile>) -> Self {
        let clock = Arc::new(SessionClock::new(profile.clock_mode));
        let max_sync = profile.limits.max_sync_xhr_concurrency.max(1);
        let max_blobs = profile.limits.max_blob_store_bytes;
        let max_workers = profile.limits.max_workers_per_session;
        Self {
            profile,
            clock,
            touch_bits: TouchBitmap::default(),
            missing_apis: Vec::new(),
            languages_cached: None,
            dom: DomArena::new(),
            pending_writes: Vec::new(),
            canvases: SecondaryMap::new(),
            transport: Arc::new(CassetteTransport::new()),
            cookies: Arc::new(CookieJar::new()),
            current_url: "https://example.com/".to_string(),
            sync_xhr_sem: Arc::new(tokio::sync::Semaphore::new(max_sync)),
            watchdog_state: None,
            blobs: BlobURLStore::new(max_blobs),
            workers: WorkerManager::new(max_workers),
            iframe_contexts: Vec::new(),
            iframe_microtask_queues: Vec::new(),
            canary: None,
        }
    }
}

/// Numeric API IDs encoded in `FunctionTemplate` `data` slot.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownApi {
    IllegalCtor = 0,
    NavUserAgent = 1,
    NavPlatform = 2,
    NavLanguage = 3,
    NavLanguages = 4,
    NavHardwareConcurrency = 5,
    NavDeviceMemory = 6,
    ScreenWidth = 7,
    ScreenHeight = 8,
    ScreenColorDepth = 9,
    WinDevicePixelRatio = 10,
    PerfNow = 11,
}

/// Central O(1) dispatcher invoked by the 4 fixed static trampolines.
pub fn dispatch_api(
    kind: TrampolineKind,
    api_id: ApiId,
    scope: &mut v8::HandleScope,
    args: &v8::FunctionCallbackArguments,
    rv: &mut v8::ReturnValue,
) {
    if let Some(state) = scope.get_slot_mut::<SessionState>() {
        state.touch_bits.record(api_id);
    }

    if kind == TrampolineKind::Ctor && api_id.0 == KnownApi::IllegalCtor as u32 {
        throw_type_error(scope, "Illegal constructor");
        return;
    }

    match api_id.0 {
        1 => with_profile_getter(scope, args, rv, BrandTag::Navigator, |s, p, r| {
            if let Some(v) = v8::String::new(s, &p.user_agent) {
                r.set(v.into());
            }
        }),
        2 => with_profile_getter(scope, args, rv, BrandTag::Navigator, |s, p, r| {
            if let Some(v) = v8::String::new(s, &p.platform) {
                r.set(v.into());
            }
        }),
        3 => with_profile_getter(scope, args, rv, BrandTag::Navigator, |s, p, r| {
            if let Some(v) = v8::String::new(s, &p.language) {
                r.set(v.into());
            }
        }),
        4 => {
            if !check_brand(scope, args.this(), BrandTag::Navigator) {
                return;
            }
            let cached_opt = scope
                .get_slot::<SessionState>()
                .and_then(|st| st.languages_cached.clone());
            if let Some(g) = cached_opt {
                let cached = v8::Local::new(scope, &g);
                rv.set(cached.into());
                return;
            }
            let langs = scope
                .get_slot::<SessionState>()
                .map(|st| st.profile.languages.clone())
                .unwrap_or_default();
            let arr = v8::Array::new(scope, langs.len() as i32);
            for (i, lang) in langs.iter().enumerate() {
                if let Some(v) = v8::String::new(scope, lang) {
                    arr.set_index(scope, i as u32, v.into());
                }
            }
            arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
            let global_arr = v8::Global::new(scope, arr);
            if let Some(st) = scope.get_slot_mut::<SessionState>() {
                st.languages_cached = Some(global_arr);
            }
            rv.set(arr.into());
        }
        5 => with_profile_getter(scope, args, rv, BrandTag::Navigator, |s, p, r| {
            r.set(v8::Integer::new_from_unsigned(s, p.hardware_concurrency).into());
        }),
        6 => with_profile_getter(scope, args, rv, BrandTag::Navigator, |s, p, r| {
            r.set(v8::Number::new(s, p.device_memory).into());
        }),
        7 => with_profile_getter(scope, args, rv, BrandTag::Screen, |s, p, r| {
            r.set(v8::Integer::new_from_unsigned(s, p.screen_width).into());
        }),
        8 => with_profile_getter(scope, args, rv, BrandTag::Screen, |s, p, r| {
            r.set(v8::Integer::new_from_unsigned(s, p.screen_height).into());
        }),
        9 => with_profile_getter(scope, args, rv, BrandTag::Screen, |s, p, r| {
            r.set(v8::Integer::new_from_unsigned(s, p.color_depth).into());
        }),
        10 => with_profile_getter(scope, args, rv, BrandTag::Window, |s, p, r| {
            r.set(v8::Number::new(s, p.device_pixel_ratio).into());
        }),
        11 => {
            if !check_brand(scope, args.this(), BrandTag::Performance) {
                return;
            }
            let ms = scope
                .get_slot::<SessionState>()
                .map(|st| st.clock.performance_now_ms())
                .unwrap_or(0.0);
            rv.set(v8::Number::new(scope, ms).into());
        }
        _ => throw_type_error(scope, "Unknown native API"),
    }
}

pub fn check_brand(
    scope: &mut v8::HandleScope,
    this: v8::Local<v8::Object>,
    expected: BrandTag,
) -> bool {
    if expected == BrandTag::Window {
        let global = scope.get_current_context().global(scope);
        if this.strict_equals(global.into()) {
            return true;
        }
    }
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

fn with_profile_getter(
    scope: &mut v8::HandleScope,
    args: &v8::FunctionCallbackArguments,
    rv: &mut v8::ReturnValue,
    brand: BrandTag,
    f: fn(&mut v8::HandleScope, &DeviceProfile, &mut v8::ReturnValue),
) {
    if !check_brand(scope, args.this(), brand) {
        return;
    }
    let Some(profile) = scope
        .get_slot::<SessionState>()
        .map(|st| Arc::clone(&st.profile))
    else {
        throw_type_error(scope, "Missing SessionState in Isolate slot");
        return;
    };
    f(scope, &profile, rv);
}

fn make_trampoline_fn<'s>(
    scope: &mut v8::HandleScope<'s>,
    kind: TrampolineKind,
    api_id: KnownApi,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let data = v8::Integer::new_from_unsigned(scope, api_id as u32);
    let tpl = match kind {
        TrampolineKind::Ctor => {
            v8::FunctionTemplate::builder(trampoline_ctor)
                .data(data.into())
                .build(scope)
        }
        TrampolineKind::Getter => {
            v8::FunctionTemplate::builder(trampoline_getter)
                .data(data.into())
                .build(scope)
        }
        TrampolineKind::Setter => {
            v8::FunctionTemplate::builder(crate::runtime::trampoline::trampoline_setter)
                .data(data.into())
                .build(scope)
        }
        TrampolineKind::Method => {
            v8::FunctionTemplate::builder(trampoline_method)
                .data(data.into())
                .build(scope)
        }
    };
    if kind != TrampolineKind::Ctor {
        tpl.remove_prototype();
    }
    tpl
}

fn add_proto_getter(
    scope: &mut v8::HandleScope,
    proto: v8::Local<v8::ObjectTemplate>,
    prop_name: &str,
    api_id: KnownApi,
) {
    let Some(name) = v8::String::new(scope, prop_name) else {
        return;
    };
    let getter = make_trampoline_fn(scope, TrampolineKind::Getter, api_id);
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

/// Builds the global `ObjectTemplate` with `internal_field_count(1)` for `Window`.
pub fn build_window_global_template<'s>(
    scope: &mut v8::HandleScope<'s, ()>,
) -> v8::Local<'s, v8::ObjectTemplate> {
    let global_tpl = v8::ObjectTemplate::new(scope);
    global_tpl.set_internal_field_count(1);
    global_tpl
}

/// Installs WebIDL globals and prototype chains into the snapshot context.
pub fn install_webidl_snapshot_templates(scope: &mut v8::ContextScope<v8::HandleScope>) {
    let global = scope.get_current_context().global(scope);
    if global.internal_field_count() >= 1 {
        let tag = v8::Integer::new(scope, BrandTag::Window as i32);
        global.set_internal_field(0, tag.into());
    }

    let event_target_ctor = make_trampoline_fn(scope, TrampolineKind::Ctor, KnownApi::IllegalCtor);
    if let Some(n) = v8::String::new(scope, "EventTarget") {
        event_target_ctor.set_class_name(n);
    }

    let win_props_ctor = make_trampoline_fn(scope, TrampolineKind::Ctor, KnownApi::IllegalCtor);
    if let Some(n) = v8::String::new(scope, "WindowProperties") {
        win_props_ctor.set_class_name(n);
    }
    win_props_ctor.inherit(event_target_ctor);

    let window_ctor = make_trampoline_fn(scope, TrampolineKind::Ctor, KnownApi::IllegalCtor);
    if let Some(n) = v8::String::new(scope, "Window") {
        window_ctor.set_class_name(n);
    }
    window_ctor.inherit(win_props_ctor);
    let window_proto = window_ctor.prototype_template(scope);
    add_proto_getter(
        scope,
        window_proto,
        "devicePixelRatio",
        KnownApi::WinDevicePixelRatio,
    );

    let nav_ctor = make_trampoline_fn(scope, TrampolineKind::Ctor, KnownApi::IllegalCtor);
    if let Some(n) = v8::String::new(scope, "Navigator") {
        nav_ctor.set_class_name(n);
    }
    nav_ctor.instance_template(scope).set_internal_field_count(1);
    let nav_proto = nav_ctor.prototype_template(scope);
    add_proto_getter(scope, nav_proto, "userAgent", KnownApi::NavUserAgent);
    add_proto_getter(scope, nav_proto, "platform", KnownApi::NavPlatform);
    add_proto_getter(scope, nav_proto, "language", KnownApi::NavLanguage);
    add_proto_getter(scope, nav_proto, "languages", KnownApi::NavLanguages);
    add_proto_getter(
        scope,
        nav_proto,
        "hardwareConcurrency",
        KnownApi::NavHardwareConcurrency,
    );
    add_proto_getter(scope, nav_proto, "deviceMemory", KnownApi::NavDeviceMemory);

    let screen_ctor = make_trampoline_fn(scope, TrampolineKind::Ctor, KnownApi::IllegalCtor);
    if let Some(n) = v8::String::new(scope, "Screen") {
        screen_ctor.set_class_name(n);
    }
    screen_ctor
        .instance_template(scope)
        .set_internal_field_count(1);
    let screen_proto = screen_ctor.prototype_template(scope);
    add_proto_getter(scope, screen_proto, "width", KnownApi::ScreenWidth);
    add_proto_getter(scope, screen_proto, "height", KnownApi::ScreenHeight);
    add_proto_getter(scope, screen_proto, "colorDepth", KnownApi::ScreenColorDepth);

    let perf_ctor = make_trampoline_fn(scope, TrampolineKind::Ctor, KnownApi::IllegalCtor);
    if let Some(n) = v8::String::new(scope, "Performance") {
        perf_ctor.set_class_name(n);
    }
    perf_ctor
        .instance_template(scope)
        .set_internal_field_count(1);
    let perf_proto = perf_ctor.prototype_template(scope);
    if let Some(now_name) = v8::String::new(scope, "now") {
        let now_fn = make_trampoline_fn(scope, TrampolineKind::Method, KnownApi::PerfNow);
        perf_proto.set(now_name.into(), now_fn.into());
    }

    // Expose constructors (note: WindowProperties is NOT exposed on globalThis in Step 3,
    // keeping it here only until Step 3 or removing it now — let's remove WindowProperties from globalThis now?
    // Wait: existing test_m1_webidl_compliance_matrix checks `WindowProperties.prototype`!
    // In Step 3 we will update that test and hide WindowProperties from globalThis.)
    let ctors: [(&str, v8::Local<v8::FunctionTemplate>); 5] = [
        ("EventTarget", event_target_ctor),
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

    // Note: `global` inside `SnapshotCreator` is a `JSGlobalProxy` stripped during
    // `create_blob()`; `Window.prototype` and branded singletons (`navigator`, `screen`,
    // `performance`) are attached in `attach_webidl_context_instances` on `Context` creation.
}

fn new_branded_instance<'s>(
    scope: &mut v8::HandleScope<'s>,
    proto_obj: v8::Local<'s, v8::Value>,
    brand: BrandTag,
    trace_prefix: Option<&str>,
) -> Option<v8::Local<'s, v8::Object>> {
    let tpl = v8::ObjectTemplate::new(scope);
    tpl.set_internal_field_count(1);
    if let Some(prefix) = trace_prefix {
        crate::runtime::webidl_binder::attach_trace_probe(scope, tpl, prefix);
    }
    let inst = tpl.new_instance(scope)?;
    let tag_val = v8::Integer::new(scope, brand as i32);
    inst.set_internal_field(0, tag_val.into());
    inst.set_prototype(scope, proto_obj);
    Some(inst)
}

fn get_ctor_proto<'s>(
    scope: &mut v8::HandleScope<'s>,
    global: v8::Local<'s, v8::Object>,
    proto_key: v8::Local<'s, v8::String>,
    ctor_name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let k = v8::String::new(scope, ctor_name)?;
    let ctor_val = global.get(scope, k.into())?;
    let ctor_obj = v8::Local::<v8::Object>::try_from(ctor_val).ok()?;
    ctor_obj.get(scope, proto_key.into())
}

fn set_to_string_tag(scope: &mut v8::HandleScope, obj: v8::Local<v8::Object>, tag: &str) {
    let sym = v8::Symbol::get_to_string_tag(scope);
    if let Some(val) = v8::String::new(scope, tag) {
        obj.define_own_property(
            scope,
            sym.into(),
            val.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

/// Attaches `Window.prototype` to `globalThis`, instantiates branded singletons
/// (`navigator`, `screen`, `performance`), applies schema properties, `Symbol.toStringTag`,
/// `atob`/`btoa`, and `mathk`/`SessionClock`/`Crypto` bridges.
pub fn attach_webidl_context_instances(scope: &mut v8::HandleScope) {
    let global = scope.get_current_context().global(scope);
    let Some(proto_key) = v8::String::new(scope, "prototype") else {
        return;
    };

    if let Some(win_proto_val) = get_ctor_proto(scope, global, proto_key, "Window") {
        global.set_prototype(scope, win_proto_val);
        if let Ok(win_proto) = v8::Local::<v8::Object>::try_from(win_proto_val) {
            set_to_string_tag(scope, win_proto, "Window");
            crate::runtime::webidl_binder::apply_schema_to_prototype(scope, "Window", win_proto);
            if let Some(wp_val) = win_proto.get_prototype(scope) {
                if let Ok(wp_obj) = v8::Local::<v8::Object>::try_from(wp_val) {
                    set_to_string_tag(scope, wp_obj, "WindowProperties");
                }
            }
        }
    }
    if let Some(et_proto_val) = get_ctor_proto(scope, global, proto_key, "EventTarget") {
        if let Ok(et_proto) = v8::Local::<v8::Object>::try_from(et_proto_val) {
            set_to_string_tag(scope, et_proto, "EventTarget");
        }
    }

    for alias in ["window", "self", "top", "parent", "frames"] {
        if let Some(k) = v8::String::new(scope, alias) {
            global.set(scope, k.into(), global.into());
        }
    }

    let trace_mode = scope
        .get_slot::<SessionState>()
        .is_some_and(|s| s.profile.trace_mode);

    for (ctor_name, brand, prop_name) in [
        ("Navigator", BrandTag::Navigator, "navigator"),
        ("Screen", BrandTag::Screen, "screen"),
        ("Performance", BrandTag::Performance, "performance"),
    ] {
        if let Some(proto_val) = get_ctor_proto(scope, global, proto_key, ctor_name) {
            if let Ok(proto_obj) = v8::Local::<v8::Object>::try_from(proto_val) {
                set_to_string_tag(scope, proto_obj, ctor_name);
                crate::runtime::webidl_binder::apply_schema_to_prototype(
                    scope,
                    ctor_name,
                    proto_obj,
                );
            }
            let prefix = if trace_mode { Some(prop_name) } else { None };
            if let Some(inst) = new_branded_instance(scope, proto_val, brand, prefix) {
                if let Some(k) = v8::String::new(scope, prop_name) {
                    global.set(scope, k.into(), inst.into());
                }
            }
        }
    }

    fn bind_global_fn(
        s: &mut v8::HandleScope,
        global: v8::Local<v8::Object>,
        name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
    ) {
        if let Some(k) = v8::String::new(s, name) {
            let tpl = v8::FunctionTemplate::builder(cb).build(s);
            tpl.remove_prototype();
            if let Some(f) = tpl.get_function(s) {
                global.set(s, k.into(), f.into());
            }
        }
    }
    bind_global_fn(scope, global, "btoa", crate::runtime::webidl_binder::native_btoa);
    bind_global_fn(scope, global, "atob", crate::runtime::webidl_binder::native_atob);

    crate::runtime::v8_bridges::install_runtime_bridges(scope, global);
    crate::runtime::v8_m4::install_m4_globals(scope, global);
}
