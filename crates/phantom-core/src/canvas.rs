use base64::Engine;
use tiny_skia::{Color, Paint, Pixmap, Rect, Transform};
use xxhash_rust::xxh3::xxh3_64_with_seed;

use crate::error::{EngineError, Result};

/// Abstract Canvas 2D backend for deterministic fingerprint generation.
pub trait CanvasBackend: Send + Sync {
    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, style: &str);
    fn fill_text(&mut self, text: &str, x: f64, y: f64, font: &str);
    fn measure_text_width(&self, text: &str, font: &str) -> f64;
    fn to_data_url(&self, mime: &str) -> String;
    fn get_image_data(&self, width: u32, height: u32) -> Vec<u8>;
}

/// Real `tiny-skia` Canvas 2D backend with 4096px / 32MB guardrails,
/// deterministic `±1 LSB` edge perturbation (`10 <= alpha <= 245`), and valid PNG output.
pub struct DeterministicCanvas {
    seed: u64,
    pixmap: Pixmap,
    width: u32,
    height: u32,
}

impl DeterministicCanvas {
    /// Creates a bounded `tiny-skia` canvas, enforcing `max_dim` (4096px) and `max_bytes` (32MB).
    pub fn try_new(
        seed: u64,
        width: u32,
        height: u32,
        max_dim: u32,
        max_bytes: usize,
    ) -> Result<Self> {
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            return Err(EngineError::LimitExceeded(format!(
                "Canvas dimensions {width}x{height} exceed limit {max_dim}"
            )));
        }
        let byte_len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if byte_len > max_bytes {
            return Err(EngineError::LimitExceeded(format!(
                "Canvas buffer {byte_len} bytes exceeds limit {max_bytes}"
            )));
        }
        let pixmap = Pixmap::new(width, height)
            .ok_or_else(|| EngineError::Internal("Failed to allocate tiny-skia Pixmap".into()))?;
        Ok(Self {
            seed,
            pixmap,
            width,
            height,
        })
    }

    /// Convenience constructor with default `4096px` / `32MB` limits.
    pub fn new(seed: u64, width: u32, height: u32) -> Self {
        let w = width.clamp(1, 4096);
        let h = height.clamp(1, 4096);
        let pixmap = Pixmap::new(w, h).unwrap_or_else(|| {
            // 1x1 fallback is guaranteed non-zero and valid.
            #[allow(clippy::expect_used)]
            Pixmap::new(1, 1).expect("1x1 pixmap")
        });
        Self {
            seed,
            pixmap,
            width: w,
            height: h,
        }
    }

    fn apply_edge_perturbation(&self, raw: &mut [u8]) {
        for (idx, px) in raw.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let alpha = px[3];
            if (10..=245).contains(&alpha) {
                let h = xxh3_64_with_seed(&(idx as u64).to_le_bytes(), self.seed);
                let delta = if (h & 1) == 0 { 1i16 } else { -1i16 };
                px[0] = (px[0] as i16 + delta).clamp(0, 255) as u8;
            }
        }
    }
}

fn parse_hex_color(style: &str) -> Color {
    let s = style.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return Color::from_rgba8(r, g, b, 255);
            }
        }
    }
    Color::from_rgba8(0, 0, 0, 255)
}

impl CanvasBackend for DeterministicCanvas {
    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, style: &str) {
        if let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) {
            let mut paint = Paint::default();
            paint.set_color(parse_hex_color(style));
            paint.anti_alias = true;
            self.pixmap
                .fill_rect(rect, &paint, Transform::identity(), None);
        }
    }

    fn fill_text(&mut self, text: &str, x: f64, y: f64, _font: &str) {
        // Draw deterministic anti-aliased glyph blocks so edge pixels carry 10<=alpha<=245.
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(32, 32, 32, 200));
        paint.anti_alias = true;
        for (i, ch) in text.chars().take(64).enumerate() {
            let gx = x as f32 + (i as f32) * 7.25 + 0.35;
            let gy = (y as f32 - 10.0).max(0.0) + 0.25;
            let gh = 10.0 + ((ch as u32 % 3) as f32);
            if let Some(rect) = Rect::from_xywh(gx, gy, 5.5, gh) {
                self.pixmap
                    .fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
    }

    fn measure_text_width(&self, text: &str, font: &str) -> f64 {
        let base = text.chars().count() as f64 * 7.25;
        let subpixel = (xxh3_64_with_seed(font.as_bytes(), self.seed) % 100) as f64 * 0.001;
        base + subpixel
    }

    fn to_data_url(&self, mime: &str) -> String {
        let mime = if mime.is_empty() { "image/png" } else { mime };
        let mut cloned = self.pixmap.clone();
        self.apply_edge_perturbation(cloned.data_mut());
        let png = cloned.encode_png().unwrap_or_default();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        format!("data:{mime};base64,{b64}")
    }

    fn get_image_data(&self, width: u32, height: u32) -> Vec<u8> {
        let req_len = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        let mut out = self.pixmap.data().to_vec();
        self.apply_edge_perturbation(&mut out);
        out.resize(req_len.min(self.width as usize * self.height as usize * 4), 0);
        out
    }
}
