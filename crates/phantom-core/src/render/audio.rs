//! Deterministic `OfflineAudioContext` mathematical DSP using `mathk_bridge`
//! so audio fingerprints are bit-identical between Windows and Linux.

use xxhash_rust::xxh3::xxh3_64;

use crate::mathk_bridge::sin as ieee754_sin;

/// Renders a deterministic `OfflineAudioContext` oscillator + dynamics compressor buffer.
pub fn render_offline_audio_buffer(sample_rate: u32, length: usize, freq_hz: f64) -> Vec<f32> {
    let sr = sample_rate.max(8_000) as f64;
    let mut buf = Vec::with_capacity(length);
    let two_pi_f = 2.0 * std::f64::consts::PI * freq_hz;
    for i in 0..length {
        let t = (i as f64) / sr;
        let sample = ieee754_sin(two_pi_f * t);
        // Deterministic soft-knee compressor curve
        let compressed = if sample.abs() > 0.5 {
            sample.signum() * (0.5 + (sample.abs() - 0.5) * 0.25)
        } else {
            sample
        };
        buf.push(compressed as f32);
    }
    buf
}

/// Computes a bit-exact fingerprint hash of a rendered audio buffer.
pub fn audio_buffer_fingerprint(samples: &[f32]) -> u64 {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for &s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    xxh3_64(&bytes)
}
