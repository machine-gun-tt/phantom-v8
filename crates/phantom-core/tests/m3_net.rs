#![allow(clippy::expect_used)]

use bytes::Bytes;
use phantom_core::net::{CassetteTransport, CookieJar, NetError, NetRequest, NetResponse, Transport};
use phantom_core::runtime::watchdog::{IoSuspendGuard, WatchdogState};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn test_cassette_transport_hit_miss_and_cancel() {
    let transport = CassetteTransport::new();
    transport.insert(
        "GET",
        "https://example.com/api",
        NetResponse {
            status: 200,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: Bytes::from_static(b"{\"ok\":true}"),
        },
    );

    let cancel = CancellationToken::new();
    let ok = transport
        .send(
            NetRequest {
                method: "get".to_string(),
                url: "https://example.com/api".to_string(),
                headers: vec![],
                body: None,
            },
            cancel.clone(),
        )
        .await
        .expect("cassette hit");
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body.as_ref(), b"{\"ok\":true}");

    let miss = transport
        .send(
            NetRequest {
                method: "GET".to_string(),
                url: "https://example.com/missing".to_string(),
                headers: vec![],
                body: None,
            },
            cancel.clone(),
        )
        .await;
    assert!(matches!(miss, Err(NetError::CassetteMiss { .. })));

    cancel.cancel();
    let cancelled = transport
        .send(
            NetRequest {
                method: "GET".to_string(),
                url: "https://example.com/api".to_string(),
                headers: vec![],
                body: None,
            },
            cancel,
        )
        .await;
    assert!(matches!(cancelled, Err(NetError::Cancelled)));
}

#[test]
fn test_cookie_jar_domain_and_path() {
    let jar = CookieJar::new();
    jar.set_from_header(
        "https://sub.example.com/app/login",
        "sid=abc123; Domain=example.com; Path=/app",
    )
    .expect("set cookie");
    jar.set_from_header(
        "https://sub.example.com/app/login",
        "sid=xyz789; Domain=example.com; Path=/app",
    )
    .expect("overwrite cookie");

    let hdr = jar
        .header_for_url("https://api.example.com/app/data")
        .expect("header")
        .expect("some cookie");
    assert_eq!(hdr, "sid=xyz789");

    let none = jar
        .header_for_url("https://api.example.com/other")
        .expect("header");
    assert!(none.is_none());
}

#[test]
fn test_io_suspend_guard_pauses_watchdog_elapsed() {
    let state = WatchdogState::new();
    state.begin_exec(std::time::Duration::from_secs(5));
    {
        let _guard = IoSuspendGuard::new(std::sync::Arc::clone(&state));
        std::thread::sleep(std::time::Duration::from_millis(25));
        assert_eq!(state.active_elapsed(), std::time::Duration::ZERO);
    }
    assert!(state.active_elapsed() < std::time::Duration::from_millis(15));
    state.end_exec();
}
