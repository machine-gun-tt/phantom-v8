import asyncio
import json
import time
from phantom_v8 import (
    PhantomEngine,
    derive_profile_from_archetype,
    engine_version,
    synthesize_drag_json,
)


def test_sync_and_version():
    ver = engine_version()
    assert ver == "0.1.0", f"Unexpected version: {ver}"
    engine = PhantomEngine(workers=2, slots_per_worker=4)

    res = engine.eval_sync("1 + 2 * 3")
    assert res == "7", f"eval_sync failed: {res}"

    html_res = engine.load_html_sync(
        "<!doctype html><html><body><div id='x'>hi</div><script>window.__v = document.getElementById('x').textContent + '_ok';</script></body></html>",
        after_js="window.__v",
    )
    assert html_res == "hi_ok", f"load_html_sync failed: {html_res}"
    print("[PASS] sync eval_sync & load_html_sync")


def test_webidl_five_items(engine: PhantomEngine):
    js = """
    (() => {
        const own = Object.hasOwn(navigator, 'userAgent');
        const desc = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent');
        const getterName = desc.get.name;
        const getterProto = String(desc.get.prototype);
        let ctorErr = '';
        try { new Navigator(); } catch (e) { ctorErr = e.message; }
        let invErr = '';
        try { desc.get.call({}); } catch (e) { invErr = e.message; }
        const wpHidden = typeof WindowProperties === 'undefined';
        const wpProto = Object.getPrototypeOf(Window.prototype);
        const chain =
            wpProto !== null &&
            wpProto[Symbol.toStringTag] === 'WindowProperties' &&
            Object.getPrototypeOf(wpProto) === EventTarget.prototype;
        return JSON.stringify({ own, getterName, getterProto, ctorErr, invErr, wpHidden, chain });
    })()
    """
    data = json.loads(engine.eval_sync(js))
    assert data["own"] is False, data
    assert data["getterName"] == "get userAgent", data
    assert data["getterProto"] == "undefined", data
    assert data["ctorErr"] == "Illegal constructor", data
    assert data["invErr"] == "Illegal invocation", data
    assert data["wpHidden"] is True, data
    assert data["chain"] is True, data
    print("[PASS] WebIDL 5-item compliance")


def test_security_gates(engine: PhantomEngine):
    # 1. Infinite loop hard-kill (~100ms)
    t0 = time.perf_counter()
    try:
        engine.eval_sync("while (true) {}", timeout_ms=100)
        raise AssertionError("Infinite loop should have been terminated")
    except RuntimeError as e:
        dt = time.perf_counter() - t0
        assert dt < 1.0, f"Timeout took too long: {dt:.3f}s"
        print(f"[PASS] Infinite loop hard-kill in {dt*1000:.1f}ms ({e})")

    # 2. 512MB ArrayBuffer RangeError
    res = engine.eval_sync(
        "(() => { try { new ArrayBuffer(512 * 1024 * 1024); return 'NO_ERR'; } catch (e) { return e.name + ':' + e.message; } })()"
    )
    assert res.startswith("RangeError:"), f"Expected RangeError, got: {res}"
    print(f"[PASS] 512MB ArrayBuffer RangeError: {res}")

    # 3. +32MB GC escape hatch / 16MB Heap Limit OOM
    try:
        engine.eval_sync("const arr = []; while (true) { arr.push(new Array(10000).fill(1)); }")
        raise AssertionError("Heap OOM should have been triggered")
    except RuntimeError as e:
        print(f"[PASS] Heap limit OOM without process crash ({e})")

    # 4. Subsequent eval still works cleanly
    assert engine.eval_sync("40 + 2") == "42"
    print("[PASS] Pool remains healthy after OOM & timeout kills")


async def test_async_tier0_qps_and_tz():
    engine = PhantomEngine(workers=4, slots_per_worker=4)
    # Warmup
    await asyncio.gather(*(engine.eval_async("1 + 1") for _ in range(16)))

    # Timezone isolation concurrently
    ny_task = engine.eval_async(
        "new Intl.DateTimeFormat('en-US', { timeZoneName: 'short' }).resolvedOptions().timeZone",
        timezone="America/New_York",
    )
    tokyo_task = engine.eval_async(
        "new Intl.DateTimeFormat('en-US', { timeZoneName: 'short' }).resolvedOptions().timeZone",
        timezone="Asia/Tokyo",
    )
    ny_tz, tokyo_tz = await asyncio.gather(ny_task, tokyo_task)
    assert ny_tz == "America/New_York", f"Expected America/New_York, got {ny_tz}"
    assert tokyo_tz == "Asia/Tokyo", f"Expected Asia/Tokyo, got {tokyo_tz}"
    print(f"[PASS] Concurrent timezone isolation: {ny_tz} vs {tokyo_tz}")

    # Load HTML async
    html_res = await engine.load_html_async(
        "<html><body><script>window.x = navigator.userAgent;</script></body></html>",
        after_js="window.x",
        user_agent="Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
    )
    assert "Macintosh" in html_res, f"Unexpected UA: {html_res}"
    print("[PASS] load_html_async")

    # Tier-0 QPS (> 500 QPS)
    n = 1000
    t0 = time.perf_counter()
    results = await asyncio.gather(*(engine.eval_async("1 + 2") for _ in range(n)))
    dt = time.perf_counter() - t0
    assert all(r == "3" for r in results)
    qps = n / dt
    print(f"[PASS] Tier-0 QPS: {qps:.1f} req/s ({n} evals in {dt:.3f}s)")
    assert qps > 500.0, f"Tier-0 QPS below 500: {qps:.1f}"

    # Snapshot / Context restore latency (< 1.0 ms median)
    latencies_ms = []
    for _ in range(50):
        ts = time.perf_counter()
        assert engine.eval_sync("1 + 1") == "2"
        latencies_ms.append((time.perf_counter() - ts) * 1000.0)
    latencies_ms.sort()
    p50_ms = latencies_ms[len(latencies_ms) // 2]
    print(f"[PASS] Context restore p50 latency: {p50_ms:.3f} ms (< 1.0 ms SLA)")
    assert p50_ms < 1.0, f"Context restore p50 {p50_ms:.3f} ms >= 1.0 ms"

    # M4 100-concurrency sustained stress test (10 rounds x 100 concurrent tasks)
    for _ in range(10):
        batch = await asyncio.gather(*(engine.eval_async("navigator.hardwareConcurrency") for _ in range(100)))
        assert len(batch) == 100 and all(x == "8" for x in batch)
    print("[PASS] M4 100-concurrency sustained stress test (1000/1000 ok)")


def test_m4_python_apis(engine: PhantomEngine):
    _, manifest_json = engine.eval_with_manifest_sync("navigator.userAgent")
    manifest = json.loads(manifest_json)
    assert len(manifest["touched_api_ids"]) >= 1, manifest

    engine.enable_canary_from_manifest(manifest_json)
    engine.eval_sync("navigator.platform")
    alerts = engine.poll_canary_alerts()
    assert len(alerts) >= 1, "Expected Canary alert on newly touched API"

    evts = json.loads(synthesize_drag_json(0.0, 0.0, 120.0, 10.0, steps=10, duration_ms=200.0, seed=7))
    assert len(evts) >= 15 and all(e["is_trusted"] for e in evts)

    ua, seed = derive_profile_from_archetype("profiles/archetypes/win11_chrome135.json", "198.51.100.1")
    assert "Windows" in ua and seed > 0
    print("[PASS] M4 Python APIs (manifest, canary, behavior synthesizer, archetype)")


def main():
    test_sync_and_version()
    engine = PhantomEngine(workers=2, slots_per_worker=4)
    test_webidl_five_items(engine)
    test_security_gates(engine)
    test_m4_python_apis(engine)
    asyncio.run(test_async_tier0_qps_and_tz())
    print("\nALL STEP 6 SLA & SECURITY GATES PASSED!")


if __name__ == "__main__":
    main()
