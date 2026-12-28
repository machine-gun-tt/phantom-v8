//! RFC 6265-compliant `CookieJar` (`CookieVault`) with `HttpOnly` physical isolation,
//! `host_only` vs `Domain` suffix validation, and strict `Path` boundary matching.

use std::sync::{Arc, Mutex};

use url::Url;

use super::transport::NetError;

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
    host_only: bool,
    http_only: bool,
    secure: bool,
    expired: bool,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses and stores a `Set-Cookie` response header (network layer; allows `HttpOnly`).
    pub fn set_from_header(&self, url_str: &str, set_cookie: &str) -> Result<(), NetError> {
        self.insert_cookie(url_str, set_cookie, false)
    }

    /// Parses and stores a cookie written via `document.cookie` (rejects `HttpOnly`).
    pub fn set_from_document_cookie(&self, url_str: &str, raw: &str) -> Result<(), NetError> {
        self.insert_cookie(url_str, raw, true)
    }

    fn insert_cookie(
        &self,
        url_str: &str,
        raw_header: &str,
        from_js: bool,
    ) -> Result<(), NetError> {
        let url = Url::parse(url_str).map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let req_host = url.host_str().unwrap_or("").to_ascii_lowercase();
        let mut parts = raw_header.split(';').map(str::trim);
        let Some(nv) = parts.next() else {
            return Ok(());
        };
        let Some((name, value)) = nv.split_once('=') else {
            return Ok(());
        };
        let name = name.trim().to_string();
        let value = value.trim().to_string();
        if name.is_empty() {
            return Ok(());
        }

        let mut domain = req_host.clone();
        let mut host_only = true;
        let mut path = default_cookie_path(url.path());
        let mut http_only = false;
        let mut secure = false;
        let mut expired = false;

        for attr in parts {
            if attr.eq_ignore_ascii_case("httponly") {
                if from_js {
                    // RFC 6265: JS document.cookie MUST NOT set HttpOnly cookies.
                    return Ok(());
                }
                http_only = true;
            } else if attr.eq_ignore_ascii_case("secure") {
                secure = true;
            } else if let Some((k, v)) = attr.split_once('=') {
                let k_low = k.trim().to_ascii_lowercase();
                let v_trim = v.trim();
                if k_low == "domain" {
                    let candidate = v_trim.trim_start_matches('.').to_ascii_lowercase();
                    if !is_valid_cookie_domain(&req_host, &candidate) {
                        return Ok(());
                    }
                    domain = candidate;
                    host_only = false;
                } else if k_low == "path" {
                    path = if v_trim.starts_with('/') {
                        v_trim.to_string()
                    } else {
                        "/".to_string()
                    };
                } else if k_low == "max-age" {
                    if let Ok(secs) = v_trim.parse::<i64>() {
                        if secs <= 0 {
                            expired = true;
                        }
                    }
                }
            }
        }

        if let Ok(mut guard) = self.cookies.lock() {
            if from_js
                && guard
                    .iter()
                    .any(|c| c.http_only && c.name == name && c.domain == domain && c.path == path)
            {
                // RFC 6265: non-HTTP APIs cannot overwrite an existing HttpOnly cookie.
                return Ok(());
            }
            guard.retain(|c| !(c.name == name && c.domain == domain && c.path == path));
            if !expired {
                guard.push(StoredCookie {
                    name,
                    value,
                    domain,
                    path,
                    host_only,
                    http_only,
                    secure,
                    expired,
                });
            }
        }
        Ok(())
    }

    /// Returns the full `Cookie` header for network requests (includes `HttpOnly`).
    pub fn header_for_url(&self, url_str: &str) -> Result<Option<String>, NetError> {
        self.format_cookies(url_str, true)
    }

    /// Returns `document.cookie` string for JS (physically excludes `HttpOnly`).
    pub fn document_cookie_for_url(&self, url_str: &str) -> Result<String, NetError> {
        Ok(self.format_cookies(url_str, false)?.unwrap_or_default())
    }

    fn format_cookies(
        &self,
        url_str: &str,
        include_http_only: bool,
    ) -> Result<Option<String>, NetError> {
        let url = Url::parse(url_str).map_err(|e| NetError::InvalidUrl(e.to_string()))?;
        let host = url.host_str().unwrap_or("").to_ascii_lowercase();
        let req_path = url.path();
        let is_https = url.scheme() == "https";
        let guard = self
            .cookies
            .lock()
            .map_err(|_| NetError::Transport("cookie jar lock poisoned".to_string()))?;
        let pairs: Vec<String> = guard
            .iter()
            .filter(|c| {
                !c.expired
                    && (include_http_only || !c.http_only)
                    && (!c.secure || is_https)
                    && domain_matches(&host, &c.domain, c.host_only)
                    && path_matches(req_path, &c.path)
            })
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        if pairs.is_empty() {
            Ok(None)
        } else {
            Ok(Some(pairs.join("; ")))
        }
    }
}

fn is_valid_cookie_domain(req_host: &str, cookie_domain: &str) -> bool {
    if cookie_domain.is_empty() || !cookie_domain.contains('.') {
        return false;
    }
    req_host == cookie_domain || req_host.ends_with(&format!(".{cookie_domain}"))
}

fn domain_matches(req_host: &str, cookie_domain: &str, host_only: bool) -> bool {
    if host_only {
        req_host == cookie_domain
    } else {
        req_host == cookie_domain || req_host.ends_with(&format!(".{cookie_domain}"))
    }
}

fn path_matches(req_path: &str, cookie_path: &str) -> bool {
    if req_path == cookie_path {
        return true;
    }
    if req_path.starts_with(cookie_path) {
        return cookie_path.ends_with('/')
            || req_path.as_bytes().get(cookie_path.len()) == Some(&b'/');
    }
    false
}

fn default_cookie_path(uri_path: &str) -> String {
    if !uri_path.starts_with('/') || uri_path == "/" {
        return "/".to_string();
    }
    match uri_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(pos) => uri_path[..pos].to_string(),
    }
}
