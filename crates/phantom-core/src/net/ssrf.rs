//! Anti-SSRF URL scheme, DNS resolution, and IP address validation.

use std::net::{IpAddr, ToSocketAddrs};

use url::Url;

use super::transport::NetError;

/// Validates that a URL uses `http` or `https`, and optionally blocks private/loopback/metadata IPs.
pub fn validate_http_url(url_str: &str, allow_private_ip: bool) -> Result<Url, NetError> {
    let url = Url::parse(url_str).map_err(|e| NetError::InvalidUrl(e.to_string()))?;
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(NetError::SsrfBlocked(format!(
                "unsupported scheme: {other}"
            )));
        }
    }

    if !allow_private_ip {
        let Some(host) = url.host_str() else {
            return Err(NetError::InvalidUrl("missing host".to_string()));
        };
        if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
            return Err(NetError::SsrfBlocked(format!("blocked host: {host}")));
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            if is_restricted_ip(ip) {
                return Err(NetError::SsrfBlocked(format!("blocked IP: {ip}")));
            }
        } else {
            let port = url.port_or_known_default().unwrap_or(80);
            if let Ok(addrs) = (host, port).to_socket_addrs() {
                for addr in addrs {
                    if is_restricted_ip(addr.ip()) {
                        return Err(NetError::SsrfBlocked(format!(
                            "DNS resolved to restricted IP: {}",
                            addr.ip()
                        )));
                    }
                }
            }
        }
    }

    Ok(url)
}

/// Returns `true` if `ip` is a loopback, private, link-local, or CGNAT address.
pub fn is_restricted_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ((v6.segments()[0] & 0xFE00) == 0xFC00)
                || ((v6.segments()[0] & 0xFFC0) == 0xFE80)
        }
    }
}
