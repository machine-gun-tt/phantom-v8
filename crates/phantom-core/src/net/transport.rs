use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::ssrf::validate_http_url;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("request cancelled")]
    Cancelled,
    #[error("invalid url: {0}")]
    InvalidUrl(String),
    #[error("ssrf blocked: {0}")]
    SsrfBlocked(String),
    #[error("response body exceeds limit of {limit} bytes")]
    ResponseTooLarge { limit: usize },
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
    async fn send(
        &self,
        req: NetRequest,
        cancel: CancellationToken,
    ) -> Result<NetResponse, NetError>;
}

/// Deterministic offline cassette transport for replay and testing.
#[derive(Debug, Default, Clone)]
pub struct CassetteTransport {
    entries: Arc<Mutex<HashMap<(String, String), NetResponse>>>,
    allow_private_ip: bool,
}

impl CassetteTransport {
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            allow_private_ip: false,
        }
    }

    pub fn allow_private_ip(mut self, allow: bool) -> Self {
        self.allow_private_ip = allow;
        self
    }

    pub fn insert(&self, method: impl Into<String>, url: impl Into<String>, resp: NetResponse) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.insert((method.into().to_uppercase(), url.into()), resp);
        }
    }
}

#[async_trait]
impl Transport for CassetteTransport {
    async fn send(
        &self,
        req: NetRequest,
        cancel: CancellationToken,
    ) -> Result<NetResponse, NetError> {
        if cancel.is_cancelled() {
            return Err(NetError::Cancelled);
        }
        let _ = validate_http_url(&req.url, self.allow_private_ip)?;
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

/// Pure-Rust TLS transport backed by `reqwest` + `rustls`, with SSRF hop checks
/// and 16 MiB streaming decompression body cap.
#[derive(Debug, Clone)]
pub struct RustlsTransport {
    client: reqwest::Client,
    max_response_bytes: usize,
    allow_private_ip: bool,
}

impl RustlsTransport {
    pub fn new() -> Result<Self, NetError> {
        Self::with_limits(16 * 1024 * 1024, false)
    }

    pub fn with_limits(max_response_bytes: usize, allow_private_ip: bool) -> Result<Self, NetError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| NetError::Transport(e.to_string()))?;
        Ok(Self {
            client,
            max_response_bytes,
            allow_private_ip,
        })
    }
}

#[async_trait]
impl Transport for RustlsTransport {
    async fn send(
        &self,
        req: NetRequest,
        cancel: CancellationToken,
    ) -> Result<NetResponse, NetError> {
        let mut current_url = validate_http_url(&req.url, self.allow_private_ip)?;
        let method = reqwest::Method::from_bytes(req.method.as_bytes())
            .map_err(|e| NetError::Transport(e.to_string()))?;

        let mut hops = 0u8;
        let mut resp = loop {
            let mut builder = self.client.request(method.clone(), current_url.as_str());
            for (k, v) in &req.headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
            if hops == 0 {
                if let Some(body) = &req.body {
                    builder = builder.body(body.clone());
                }
            }

            let r = tokio::select! {
                _ = cancel.cancelled() => return Err(NetError::Cancelled),
                res = builder.send() => res.map_err(|e| NetError::Transport(e.to_string()))?,
            };

            if r.status().is_redirection() && hops < 5 {
                if let Some(loc) = r.headers().get("location").and_then(|v| v.to_str().ok()) {
                    let next = current_url
                        .join(loc)
                        .map_err(|e| NetError::InvalidUrl(e.to_string()))?;
                    current_url = validate_http_url(next.as_str(), self.allow_private_ip)?;
                    hops += 1;
                    continue;
                }
            }
            break r;
        };

        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();

        let mut buf = BytesMut::new();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(NetError::Cancelled),
                res = resp.chunk() => res.map_err(|e| NetError::Transport(e.to_string()))?,
            };
            let Some(chunk) = chunk else {
                break;
            };
            if buf.len().saturating_add(chunk.len()) > self.max_response_bytes {
                return Err(NetError::ResponseTooLarge {
                    limit: self.max_response_bytes,
                });
            }
            buf.extend_from_slice(&chunk);
        }

        Ok(NetResponse {
            status,
            headers,
            body: buf.freeze(),
        })
    }
}
