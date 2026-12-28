//! Safe Rust bridge to `mathk-sys` (glibc x86_64 libm).

#[inline]
pub fn sin(x: f64) -> f64 {
    mathk_sys::usin(x)
}

#[inline]
pub fn cos(x: f64) -> f64 {
    mathk_sys::ucos(x)
}
