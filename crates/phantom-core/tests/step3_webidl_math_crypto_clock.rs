#![allow(clippy::unwrap_used, clippy::field_reassign_with_default)]

use phantom_core::clock::ClockMode;
use phantom_core::profile::DeviceProfile;
use phantom_core::runtime::pool::RuntimePool;

#[tokio::test]
async fn test_step3_webidl_compliance_and_schema() {
    let pool = RuntimePool::new(1, 2).unwrap();
    let profile = DeviceProfile::default();

    let js = r#"
        (() => {
            const bareDpr = devicePixelRatio;
            const winDpr = window.devicePixelRatio;
            const langsSame = navigator.languages === navigator.languages;
            const langsFrozen = Object.isFrozen(navigator.languages);
            const wpHidden = typeof WindowProperties === 'undefined';
            const wpProto = Object.getPrototypeOf(Window.prototype);
            const chainOk = Object.getPrototypeOf(wpProto) === EventTarget.prototype;
            const navTag = Object.prototype.toString.call(navigator);
            const scrTag = Object.prototype.toString.call(screen);
            const perfTag = Object.prototype.toString.call(performance);
            const b64 = btoa("hello");
            const dec = atob(b64);
            const cookieEnabled = navigator.cookieEnabled;
            const webdriver = navigator.webdriver;
            return JSON.stringify({
                bareDpr, winDpr, langsSame, langsFrozen, wpHidden, chainOk,
                navTag, scrTag, perfTag, b64, dec, cookieEnabled, webdriver
            });
        })()
    "#;

    let out = pool.eval_async(js.to_string(), profile).await.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["bareDpr"], 1.0);
    assert_eq!(v["winDpr"], 1.0);
    assert_eq!(v["langsSame"], true);
    assert_eq!(v["langsFrozen"], true);
    assert_eq!(v["wpHidden"], true);
    assert_eq!(v["chainOk"], true);
    assert_eq!(v["navTag"], "[object Navigator]");
    assert_eq!(v["scrTag"], "[object Screen]");
    assert_eq!(v["perfTag"], "[object Performance]");
    assert_eq!(v["b64"], "aGVsbG8=");
    assert_eq!(v["dec"], "hello");
    assert_eq!(v["cookieEnabled"], true);
    assert_eq!(v["webdriver"], false);
}

#[tokio::test]
async fn test_step3_mathk_and_deterministic_clock_and_timezone_isolation() {
    let pool = RuntimePool::new(2, 2).unwrap();

    let mut ny = DeviceProfile::default();
    ny.timezone = "America/New_York".to_string();
    ny.clock_mode = ClockMode::DeterministicVirtual {
        start_epoch_ms: 1_700_000_000_000,
        seed: 99,
    };

    let mut sh = DeviceProfile::default();
    sh.timezone = "Asia/Shanghai".to_string();
    sh.clock_mode = ClockMode::DeterministicVirtual {
        start_epoch_ms: 1_700_000_000_000,
        seed: 99,
    };

    let js = r#"
        (() => {
            const sin1 = Math.sin(1.0);
            const cos1 = Math.cos(1.0);
            const r1 = Math.random();
            const d1 = Date.now();
            const off = new Date().getTimezoneOffset();
            const intlTz = Intl.DateTimeFormat().resolvedOptions().timeZone;
            return JSON.stringify({ sin1, cos1, r1, d1, off, intlTz });
        })()
    "#;

    let (r_ny, r_sh) = tokio::join!(
        pool.eval_async(js.to_string(), ny),
        pool.eval_async(js.to_string(), sh),
    );
    let ny_v: serde_json::Value = serde_json::from_str(&r_ny.unwrap()).unwrap();
    let sh_v: serde_json::Value = serde_json::from_str(&r_sh.unwrap()).unwrap();

    assert_eq!(ny_v["intlTz"], "America/New_York");
    assert_eq!(sh_v["intlTz"], "Asia/Shanghai");
    assert_ne!(ny_v["off"], sh_v["off"]);
    assert_eq!(ny_v["sin1"].as_f64().unwrap(), mathk_sys::usin(1.0));
    assert_eq!(ny_v["cos1"].as_f64().unwrap(), mathk_sys::ucos(1.0));
    assert_eq!(ny_v["r1"], sh_v["r1"]);
}

#[tokio::test]
async fn test_step3_crypto_and_subtle_digest_and_hmac() {
    let pool = RuntimePool::new(1, 2).unwrap();
    let profile = DeviceProfile::default();

    let js = r#"
        (async () => {
            const buf = new Uint8Array(16);
            crypto.getRandomValues(buf);
            const uuid = crypto.randomUUID();

            const data = new TextEncoder ? new TextEncoder().encode("abc") : new Uint8Array([97, 98, 99]);
            const digest = await crypto.subtle.digest("SHA-256", data);
            const hex = Array.from(new Uint8Array(digest))
                .map(b => b.toString(16).padStart(2, '0'))
                .join('');

            const key = await crypto.subtle.importKey("raw", new Uint8Array([1, 2, 3, 4]), { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"]);
            const sig = await crypto.subtle.sign("HMAC", key, data);
            const valid = await crypto.subtle.verify("HMAC", key, sig, data);

            return JSON.stringify({ bufLen: buf.length, uuidLen: uuid.length, hex, valid });
        })()
    "#;

    let out = pool.eval_async(js.to_string(), profile).await.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["bufLen"], 16);
    assert_eq!(v["uuidLen"], 36);
    assert_eq!(
        v["hex"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(v["valid"], true);
}
