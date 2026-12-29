#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use phantom_core::crypto::{
    subtle_aes_cbc_decrypt, subtle_aes_cbc_encrypt, subtle_aes_ctr_crypt,
    subtle_aes_gcm_decrypt, subtle_aes_gcm_encrypt, subtle_ecdsa_p256_generate,
    subtle_ecdsa_p256_sign, subtle_ecdsa_p256_verify, subtle_hkdf_sha256, subtle_pbkdf2_sha256,
    subtle_rsa_generate, subtle_rsa_oaep_decrypt, subtle_rsa_oaep_encrypt, subtle_rsa_pkcs1_sign,
    subtle_rsa_pkcs1_verify,
};
use phantom_core::dom::behavior::BehaviorSynthesizer;
use phantom_core::net::{CassetteTransport, CookieJar};
use phantom_core::profile::{Archetype, DeviceProfile, OsKind, SeededMutator};
use phantom_core::render::{
    audio_buffer_fingerprint, compute_dom_layout, render_offline_audio_buffer, CanvasBackend,
    DeterministicCanvas, FontRegistry, WebGlProfile,
};
use phantom_core::runtime::canary::CanaryMonitor;
use phantom_core::runtime::pool::RuntimePool;
use std::sync::Arc;

#[test]
fn test_full_subtle_crypto_suite() {
    let key16 = [0x42u8; 16];
    let iv12 = [0x11u8; 12];
    let iv16 = [0x22u8; 16];
    let pt = b"phantom-v8 subtle crypto payload";

    let gcm_ct = subtle_aes_gcm_encrypt(&key16, &iv12, b"aad", pt).unwrap();
    assert_eq!(subtle_aes_gcm_decrypt(&key16, &iv12, b"aad", &gcm_ct).unwrap(), pt);

    let cbc_ct = subtle_aes_cbc_encrypt(&key16, &iv16, pt).unwrap();
    assert_eq!(subtle_aes_cbc_decrypt(&key16, &iv16, &cbc_ct).unwrap(), pt);

    let ctr_ct = subtle_aes_ctr_crypt(&key16, &iv16, pt).unwrap();
    assert_eq!(subtle_aes_ctr_crypt(&key16, &iv16, &ctr_ct).unwrap(), pt);

    assert_eq!(subtle_pbkdf2_sha256(b"pass", b"salt", 1000, 32).unwrap().len(), 32);
    assert_eq!(subtle_hkdf_sha256(b"ikm", b"salt", b"info", 32).unwrap().len(), 32);

    let (ec_priv, ec_pub) = subtle_ecdsa_p256_generate().unwrap();
    let ec_sig = subtle_ecdsa_p256_sign(&ec_priv, pt).unwrap();
    assert!(subtle_ecdsa_p256_verify(&ec_pub, pt, &ec_sig));

    let (rsa_priv, rsa_pub) = subtle_rsa_generate(2048).unwrap();
    let rsa_ct = subtle_rsa_oaep_encrypt(&rsa_pub, pt).unwrap();
    assert_eq!(subtle_rsa_oaep_decrypt(&rsa_priv, &rsa_ct).unwrap(), pt);
    let rsa_sig = subtle_rsa_pkcs1_sign(&rsa_priv, "SHA-256", pt).unwrap();
    assert!(subtle_rsa_pkcs1_verify(&rsa_pub, "SHA-256", pt, &rsa_sig).unwrap());
}

#[test]
fn test_m3_render_fonts_layout_webgl_audio_and_archetype() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().unwrap().parent().unwrap();

    let arch = Archetype::from_file(&root.join("profiles/archetypes/win11_chrome135.json")).unwrap();
    let p1 = SeededMutator::derive(&arch, "203.0.113.10");
    let p2 = SeededMutator::derive(&arch, "203.0.113.10");
    assert_eq!(p1.seed, p2.seed);
    assert_eq!(p1.hardware_concurrency, p2.hardware_concurrency);

    // Isolated font registry (never calls load_system_fonts)
    let fonts = FontRegistry::load_isolated(&root.join("assets/fonts"), OsKind::Windows);
    assert_eq!(fonts.os_dir_name(), "win11");
    let has_local_fonts = std::fs::read_dir(root.join("assets/fonts/win11"))
        .ok()
        .map(|rd| {
            rd.flatten().any(|e| {
                matches!(
                    e.path().extension().and_then(|s| s.to_str()),
                    Some("ttf" | "otf" | "ttc")
                )
            })
        })
        .unwrap_or(false);
    if has_local_fonts {
        assert!(fonts.face_count() > 0);
    }

    // WebGL 150+ params
    let gl = WebGlProfile::for_os(OsKind::Windows);
    assert!(gl.params.len() >= 150);
    assert_eq!(gl.get_parameter(0x0D33), Some(16384));

    // Deterministic audio DSP
    let a1 = render_offline_audio_buffer(48_000, 128, 440.0);
    let a2 = render_offline_audio_buffer(48_000, 128, 440.0);
    assert_eq!(audio_buffer_fingerprint(&a1), audio_buffer_fingerprint(&a2));

    // Canvas size guard & deterministic PNG
    assert!(DeterministicCanvas::try_new(p1.seed, 65535, 65535, 4096, 32 * 1024 * 1024).is_err());
    let mut c = DeterministicCanvas::try_new(p1.seed, 64, 64, 4096, 32 * 1024 * 1024).unwrap();
    c.fill_rect(4.0, 4.0, 32.0, 32.0, "#ff0000");
    let png1 = c.to_data_url("image/png");
    let png2 = c.to_data_url("image/png");
    assert!(png1.starts_with("data:image/png;base64,"));
    assert_eq!(png1, png2);

    // Taffy layout
    let mut dom = phantom_core::dom::DomArena::new();
    let div = dom.create_element("div", vec![("width".into(), "120".into()), ("height".into(), "40".into())]);
    dom.append_child(dom.document, div);
    let boxes = compute_dom_layout(&dom, 1920.0, 1080.0);
    let b = boxes.get(&div).unwrap();
    assert!((b.width - 120.0).abs() < 0.1);
    assert!((b.height - 40.0).abs() < 0.1);
}

#[test]
fn test_behavior_synthesizer_minimum_jerk() {
    let evts = BehaviorSynthesizer::synthesize_drag((10.0, 20.0), (210.0, 25.0), 12, 300.0, 1000.0, 42);
    assert!(evts.len() >= 15);
    assert!(evts.iter().all(|e| e.is_trusted));
    for w in evts.windows(2) {
        assert!(w[1].timestamp_ms >= w[0].timestamp_ms);
    }
}

#[tokio::test]
async fn test_m4_shadow_iframe_blob_import_worker_and_canary() {
    let pool = RuntimePool::new(1, 2).unwrap();
    let profile = DeviceProfile::default();

    // 1. Shadow DOM (open vs closed) + iframe contentWindow + taffy getBoundingClientRect
    let js_dom = r#"
        (() => {
            const host1 = document.createElement('div');
            const srOpen = host1.attachShadow({ mode: 'open' });
            const host2 = document.createElement('div');
            host2.attachShadow({ mode: 'closed' });
            const ifr = document.createElement('iframe');
            const cw = ifr.contentWindow;
            host1.setAttribute('width', '200');
            host1.setAttribute('height', '50');
            document.body.appendChild(host1);
            const rect = host1.getBoundingClientRect();
            return JSON.stringify({
                openOk: host1.shadowRoot === srOpen,
                closedNull: host2.shadowRoot === null,
                iframeOk: cw !== null && typeof cw === 'object',
                rectW: rect.width,
                rectH: rect.height
            });
        })()
    "#;
    let out = pool
        .load_html_async(
            "<html><body></body></html>".to_string(),
            Some(js_dom.to_string()),
            profile.clone(),
        )
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["openOk"], true);
    assert_eq!(v["closedNull"], true);
    assert_eq!(v["iframeOk"], true);
    assert_eq!(v["rectW"], 200.0);
    assert_eq!(v["rectH"], 50.0);

    // 2. Blob + URL.createObjectURL + dynamic import()
    let js_import = r#"
        (async () => {
            const b = new Blob(['export const ans = 42;'], { type: 'application/javascript' });
            const u = URL.createObjectURL(b);
            const mod = await import(u);
            URL.revokeObjectURL(u);
            return String(mod.ans);
        })()
    "#;
    let mod_out = pool.eval_async(js_import.to_string(), profile.clone()).await.unwrap();
    assert_eq!(mod_out, "42");

    // 3. Web Worker with WASM support
    let js_worker = r#"
        (() => {
            const w = new Worker("postMessage('pong:' + typeof WebAssembly.instantiate);");
            const start = Date.now();
            let msgs = [];
            while (msgs.length === 0 && Date.now() - start < 1000) {
                msgs = w.pollMessages();
            }
            w.terminate();
            return msgs[0] || '';
        })()
    "#;
    let w_out = pool.eval_async(js_worker.to_string(), profile.clone()).await.unwrap();
    assert_eq!(w_out, "pong:function");

    // 4. Manifest export + Canary drift detection
    let (_, manifest) = pool
        .eval_with_manifest("navigator.userAgent".to_string(), profile.clone())
        .await
        .unwrap();
    let (canary, rx) = CanaryMonitor::new(manifest.bitmap_words, 16);
    pool.set_canary(Some(Arc::new(canary)));
    let _ = pool
        .eval_async("navigator.platform".to_string(), profile)
        .await
        .unwrap();
    let alert = rx.try_recv().expect("Canary alert should fire on new API touch");
    assert!(!alert.newly_touched_ids.is_empty());
    pool.set_canary(None);
}

#[test]
fn test_ruishu_fixture_cassette_valid_and_httponly_isolated() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().unwrap().parent().unwrap();
    let raw = std::fs::read_to_string(root.join("fixtures/ruishu_challenge.cassette.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let entries = v["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);

    let jar = CookieJar::new();
    jar.set_from_header("https://fixture.local/api/token", "__rs_ck=verified_tok; Path=/; HttpOnly").unwrap();
    assert_eq!(jar.document_cookie_for_url("https://fixture.local/challenge").unwrap(), "");
    assert_eq!(jar.header_for_url("https://fixture.local/api/token").unwrap().as_deref(), Some("__rs_ck=verified_tok"));
    let _t = CassetteTransport::new();
}

#[tokio::test]
async fn test_v8_webgl_audio_subtle_location_lifecycle_and_trusted_drag() {
    let pool = RuntimePool::new(1, 2).unwrap();
    let profile = DeviceProfile::default();

    // 1. WebGL + OfflineAudioContext + location/history + trusted drag
    let html = r#"<!doctype html><html><head><script>
        window.__events = [];
        document.addEventListener('DOMContentLoaded', e => window.__events.push('dcl:' + e.isTrusted));
        window.addEventListener('load', e => window.__events.push('load:' + e.isTrusted));
        window.addEventListener('pageshow', e => window.__events.push('pageshow:' + e.isTrusted));
    </script><script defer>window.__events.push('defer');</script></head><body><div id="btn"></div></body></html>"#;

    let after_js = r#"
        (async () => {
            const c = document.createElement('canvas');
            const gl = c.getContext('webgl');
            const maxTex = gl.getParameter(0x0D33);
            const dbg = gl.getExtension('WEBGL_debug_renderer_info');
            const renderer = gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL);

            const ac = new OfflineAudioContext(1, 32, 48000);
            const abuf = await ac.startRendering();
            const ch0 = abuf.getChannelData(0);

            const locSame = window.location === document.location;
            history.pushState(null, '', '/pushed');
            const pushedPath = window.location.pathname;

            const btn = document.getElementById('btn');
            let trustedMoves = 0;
            btn.addEventListener('pointermove', e => { if (e.isTrusted === true) trustedMoves++; });
            __phantomDispatchTrustedDrag(btn, 0, 0, 100, 10, 6);

            const rawKey = new Uint8Array(16).fill(7);
            const key = await crypto.subtle.importKey('raw', rawKey, { name: 'AES-GCM' }, false, ['encrypt', 'decrypt']);
            const iv = new Uint8Array(12).fill(3);
            const plain = new TextEncoder().encode('hello-gcm');
            const ct = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, key, plain);
            const dec = await crypto.subtle.decrypt({ name: 'AES-GCM', iv }, key, ct);
            const decText = new TextDecoder().decode(new Uint8Array(dec));

            return JSON.stringify({
                maxTex,
                hasRenderer: renderer.length > 0,
                audioLen: ch0.length,
                locSame,
                pushedPath,
                trustedMoves,
                decText,
                events: window.__events
            });
        })()
    "#;

    let out = pool
        .load_html_async(html.to_string(), Some(after_js.to_string()), profile)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["maxTex"], 16384.0);
    assert_eq!(v["hasRenderer"], true);
    assert_eq!(v["audioLen"], 32);
    assert_eq!(v["locSame"], true);
    assert_eq!(v["pushedPath"], "/pushed");
    assert_eq!(v["trustedMoves"], 6);
    assert_eq!(v["decText"], "hello-gcm");
    assert_eq!(
        v["events"],
        serde_json::json!(["defer", "dcl:true", "load:true", "pageshow:true"])
    );

    let r1 = phantom_core::runtime::snapshot::get_recipe_snapshot(OsKind::Windows, "demo_recipe").unwrap();
    let r2 = phantom_core::runtime::snapshot::get_recipe_snapshot(OsKind::Windows, "demo_recipe").unwrap();
    assert_eq!(r1.len(), r2.len());
}
