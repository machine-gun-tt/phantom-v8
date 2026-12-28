//! Network transport, cookie vault, and SSRF protection.

pub mod cookie;
pub mod ssrf;
pub mod transport;

pub use cookie::CookieJar;
pub use ssrf::{is_restricted_ip, validate_http_url};
pub use transport::{CassetteTransport, NetError, NetRequest, NetResponse, RustlsTransport, Transport};
