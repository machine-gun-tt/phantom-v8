use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use url::Url;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("request cancelled")]
    Cancelled,
    #[error("invalid url: {0}")]
    InvalidUrl(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("cassette miss for {method} {url}")]
    CassetteMiss { method: String, url: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
}

#[async_trait]
pub trait Transport: Send + Sync {
    async fn send(&self, req: NetRequest, cancel: CancellationToken) -> Result<NetResponse, NetError>;
}

/// Deterministic offline cassette transport for replay and testing.
#[derive(Debug, Default, Clone)]
pub struct CassetteTransport {
    entries: Arc<Mutex<HashMap<(String, String), NetResponse>>>,
}

impl CassetteTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, method: impl Into<String>, url: impl Into<String>, resp: NetResponse) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.insert((method.into().to_uppercase(), url.into()), resp);
        }
    }
}

#[async_trait]
impl Transport for CassetteTransport {
    async fn send(&self, req: NetRequest, cancel: CancellationToken) -> Result<NetResponse, NetError> {
        if cancel.is_cancelled() {
            return Err(NetError::Cancelled);
        }
        let key = (req.method.to_uppercase(), req.url.clone());
        let guard = self
            .entries
            .lock()
            .map_err(|_| NetError::Transport("cassette lock poisoned".to_string()))?;
        guard.get(&key).cloned().ok_or(NetError::CassetteMiss {
            method: key.0,
            url: key.1,
        })
    }
}

/// Pure-Rust TLS transport backed by `reqwest` + `rustls`.
#[derive(Debug, Clone)]
pub struct RustlsTransport {
    client: reqwest::Client,
}

impl RustlsTransport {
    pub fn new() -> Result<Self, NetError> {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|e| NetError::Transport(e.to_string()))?;
        Ok(Self { client })
    }
}

#[async_trait]
impl Transport for RustlsTransport {
    async fn send(&self, req: NetRequest, cancel: CancellationToken) -> Result<NetResponse, NetError> {
        let method = reqwest::Method::from_bytes(req.method.as_bytes())
            .map_err(|e| NetError::Transport(e.to_string()))?;
        let mut builder = self.client.request(method, &req.url);
        for (k, v) in &req.headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        if let Some(body) = req.body {
            builder = builder.body(body);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(NetError::Cancelled),
            res = builder.send() => res.map_err(|e| NetError::Transport(e.to_string()))?,
        };

        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let body = tokio::select! {
            _ = cancel.cancelled() => return Err(NetError::Cancelled),
            res = resp.bytes() => res.map_err(|e| NetError::Transport(e.to_string()))?,
        };

        Ok(NetResponse { status, headers, body })
    }
}

/// Simple domain/path-aware CookieJar for session-isolated HTTP state.
#[derive(Debug, Default, Clone)]
pub struct CookieJar {
    cookies: Arc<Mutex<Vec<StoredCookie>>>,
}

#[derive(Debug, Clone)]
struct StoredCookie {
    name: String,
    value: String,
    domain: String,
    path: String,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_from_header(&self, url_str: &str, set_cookie: &str) -> Result<(), NetError> {
        let url = Url::parse(url_str).map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let default_domain = url.host_str().unwrap_or("").to_ascii_lowercase();
        let mut parts = set_cookie.split(';').map(str::trim);
        let Some(nv) = parts.next() else {
            return Ok(());
        };
        let Some((name, value)) = nv.split_once('=') else {
            return Ok(());
        };
        let mut domain = default_domain;
        let mut path = "/".to_string();
        for attr in parts {
            if let Some((k, v)) = attr.split_once('=') {
                let k_low = k.trim().to_ascii_lowercase();
                if k_low == "domain" {
                    domain = v.trim().trim_start_matches('.').to_ascii_lowercase();
                } else if k_low == "path" {
                    path = v.trim().to_string();
                }
            }
        }
        if let Ok(mut guard) = self.cookies.lock() {
            guard.retain(|c| !(c.name == name.trim() && c.domain == domain && c.path == path));
            guard.push(StoredCookie {
                name: name.trim().to_string(),
                value: value.trim().to_string(),
                domain,
                path,
            });
        }
        Ok(())
    }

    pub fn header_for_url(&self, url_str: &str) -> Result<Option<String>, NetError> {
        let url = Url::parse(url_str).map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        let req_path = url.path();
        let guard = self
            .cookies
            .lock()
            .map_err(|_| NetError::Transport("cookie jar lock poisoned".to_string()))?;
        let pairs: Vec<String> = guard
            .iter()
            .filter(|c| (host == c.domain || host.ends_with(&format!(".{}", c.domain))) && req_path.starts_with(&c.path))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        if pairs.is_empty() {
            Ok(None)
        } else {
            Ok(Some(pairs.join("; ")))
        }
    }
}

/// RAII guard that tracks synchronous I/O suspension time so the Watchdog
/// can exclude blocking network I/O from CPU execution budget.
pub struct IoSuspendGuard<'a> {
    started: Instant,
    accumulated_ms: &'a mut u64,
}

impl<'a> IoSuspendGuard<'a> {
    pub fn new(accumulated_ms: &'a mut u64) -> Self {
        Self {
            started: Instant::now(),
            accumulated_ms,
        }
    }
}

impl Drop for IoSuspendGuard<'_> {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed().as_millis() as u64;
        *self.accumulated_ms = self.accumulated_ms.saturating_add(elapsed);
    }
}
