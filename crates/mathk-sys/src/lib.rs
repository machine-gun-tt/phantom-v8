//! FFI bindings to glibc dbl-64 deterministic math functions (`glibc_sin`, `glibc_cos`).

extern "C" {
    /// Deterministic IEEE-754 `sin(x)` matching glibc dbl-64.
    pub fn glibc_sin(x: f64) -> f64;
    /// Deterministic IEEE-754 `cos(x)` matching glibc dbl-64.
    pub fn glibc_cos(x: f64) -> f64;
}

/// Safe wrapper for deterministic `sin(x)`.
#[inline]
pub fn usin(x: f64) -> f64 {
    // SAFETY: `glibc_sin` is a pure C math function taking and returning `f64`.
    unsafe { glibc_sin(x) }
}

/// Safe wrapper for deterministic `cos(x)`.
#[inline]
pub fn ucos(x: f64) -> f64 {
    // SAFETY: `glibc_cos` is a pure C math function taking and returning `f64`.
    unsafe { glibc_cos(x) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_usin_ucos_deterministic() {
        let s0 = usin(0.0);
        let c0 = ucos(0.0);
        assert_eq!(s0, 0.0);
        assert_eq!(c0, 1.0);

        let s1 = usin(1.0);
        let c1 = ucos(1.0);
        assert!((s1 - 0.8414709848078965).abs() < 1e-15);
        assert!((c1 - 0.5403023058681398).abs() < 1e-15);
    }
}
