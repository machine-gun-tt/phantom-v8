#![allow(clippy::unwrap_used)]

use phantom_core::profile::DeviceProfile;
use phantom_core::runtime::pool::RuntimePool;

#[tokio::test]
async fn test_step4_streaming_script_pause_rawdata_and_wrapper_cache() {
    let pool = RuntimePool::new(1, 2).unwrap();
    let profile = DeviceProfile::default();

    let html = r#"
        <html>
        <body>
            <div id="box">
                <script>
                    if (1 < 2 && "<div>") {
                        window.__rs_during = document.readyState;
                        window.__has_cur = document.currentScript !== null;
                        window.__tail_during = document.getElementById("tail") !== null;
                        document.write('<span class="w" data-val="a, b">written</span>');
                    }
                </script>
                </span>
                <p id="tail" class="item">after</p>
            </div>
        </body>
        </html>
    "#;

    let after_js = r##"
        (() => {
            const rsAfter = document.readyState;
            const curAfter = document.currentScript === null;
            const el1 = document.getElementById("box");
            el1._expando = 42;
            const el2 = document.querySelector("#box");
            const sameWrapper = el1 === el2 && el2._expando === 42;
            const written = document.querySelector('div#box > span.w[data-val="a, b"]:not(.skip)');
            const writtenText = written ? written.textContent : null;
            const tail = document.querySelector("span.w ~ p#tail.item");
            const tailText = tail ? tail.textContent : null;

            localStorage.setItem("k", "v");
            const ls = localStorage.getItem("k");
            let quotaErr = false;
            try {
                localStorage.setItem("huge", "x".repeat(6 * 1024 * 1024));
            } catch (e) {
                quotaErr = String(e).includes("QuotaExceededError");
            }

            return JSON.stringify({
                rsDuring: window.__rs_during,
                hasCur: window.__has_cur,
                tailDuring: window.__tail_during,
                rsAfter,
                curAfter,
                sameWrapper,
                writtenText,
                tailText,
                ls,
                quotaErr
            });
        })()
    "##;

    let out = pool
        .load_html_async(html.to_string(), Some(after_js.to_string()), profile)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["rsDuring"], "loading");
    assert_eq!(v["hasCur"], true);
    assert_eq!(v["tailDuring"], false);
    assert_eq!(v["rsAfter"], "complete");
    assert_eq!(v["curAfter"], true);
    assert_eq!(v["sameWrapper"], true);
    assert_eq!(v["writtenText"], "written");
    assert_eq!(v["tailText"], "after");
    assert_eq!(v["ls"], "v");
    assert_eq!(v["quotaErr"], true);
}
