#![allow(clippy::unwrap_used)]

use phantom_core::canvas::{CanvasBackend, DeterministicCanvas};
use phantom_core::crypto::{get_random_values, subtle_digest, subtle_hmac_sha256};
use phantom_core::dom::parser::parse_with_scripts;
use phantom_core::dom::selector::{query_selector, query_selector_all};
use phantom_core::dom::{ClockMode, DomArena, SessionClock, StorageQuota};
use phantom_core::mathk_bridge;

#[test]
fn test_streaming_html_script_pause_and_document_write() {
    let html = r#"<html><body><div id="app"><script>doc_write</script><p class="tail">end</p></div></body></html>"#;
    let mut script_count = 0;
    let arena = parse_with_scripts(html, |parser, script_node| {
        script_count += 1;
        let text = parser.with_arena(|a| a.text_content(script_node));
        assert_eq!(text, "doc_write");
        // Inject inline HTML via document.write()
        parser.document_write(r#"<span class="injected">hello</span>"#);
    });
    assert_eq!(script_count, 1);

    let span = query_selector(&arena, arena.document, "div#app > span.injected");
    assert!(span.is_some(), "injected span should be parsed in-stream");
    assert_eq!(arena.text_content(span.unwrap()), "hello");

    let all = query_selector_all(&arena, arena.document, "span.injected, p.tail");
    assert_eq!(all.len(), 2);
}

#[test]
fn test_storage_quota_5mb() {
    let mut storage = StorageQuota::new(5 * 1024 * 1024);
    assert!(storage.set_item("k1".into(), "v1".into()).is_ok());
    assert_eq!(storage.get_item("k1"), Some("v1"));

    let big = "a".repeat(5 * 1024 * 1024);
    let err = storage.set_item("big".into(), big);
    assert_eq!(err, Err("QuotaExceededError"));
}

#[test]
fn test_session_clock_virtual_and_wall() {
    let vclock = SessionClock::new(ClockMode::DeterministicVirtual {
        start_epoch_ms: 1_700_000_000_000,
        seed: 42,
    });
    assert_eq!(vclock.now_ms(), 1_700_000_000_000);
    vclock.advance(250);
    assert_eq!(vclock.now_ms(), 1_700_000_000_250);

    let wclock = SessionClock::new(ClockMode::RealTimeCompensated);
    assert!(wclock.now_ms() > 1_700_000_000_000);
}

#[test]
fn test_mathk_canvas_and_crypto() {
    assert!((mathk_bridge::sin(1.0) - 0.8414709848078965).abs() < 1e-15);
    assert!((mathk_bridge::cos(1.0) - 0.5403023058681398).abs() < 1e-15);

    let mut c1 = DeterministicCanvas::new(42, 300, 150);
    let mut c2 = DeterministicCanvas::new(42, 300, 150);
    c1.fill_rect(0.0, 0.0, 100.0, 50.0, "#ff0000");
    c2.fill_rect(0.0, 0.0, 100.0, 50.0, "#ff0000");
    assert_eq!(c1.to_data_url("image/png"), c2.to_data_url("image/png"));
    assert!(c1.measure_text_width("phantom", "14px Arial") > 50.0);

    let mut rng = [0u8; 32];
    assert!(get_random_values(&mut rng).is_ok());
    let hash = subtle_digest("SHA-256", b"phantom-v8").unwrap();
    assert_eq!(hash.len(), 32);
    let mac = subtle_hmac_sha256(b"secret", b"payload");
    assert_eq!(mac.len(), 32);

    let _arena = DomArena::new();
}
