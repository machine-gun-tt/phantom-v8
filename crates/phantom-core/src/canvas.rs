use xxhash_rust::xxh3::xxh3_64_with_seed;

/// Abstract Canvas 2D / WebGL backend for deterministic fingerprint generation.
pub trait CanvasBackend: Send + Sync {
    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, style: &str);
    fn fill_text(&mut self, text: &str, x: f64, y: f64, font: &str);
    fn measure_text_width(&self, text: &str, font: &str) -> f64;
    fn to_data_url(&self, mime: &str) -> String;
    fn get_image_data(&self, width: u32, height: u32) -> Vec<u8>;
}

/// Deterministic, zero-GPU Canvas backend seeded by `DeviceProfile`.
#[derive(Debug, Clone)]
pub struct DeterministicCanvas {
    seed: u64,
    ops_digest: u64,
    width: u32,
    height: u32,
}

impl DeterministicCanvas {
    pub fn new(seed: u64, width: u32, height: u32) -> Self {
        Self {
            seed,
            ops_digest: seed,
            width,
            height,
        }
    }

    fn mix(&mut self, bytes: &[u8]) {
        self.ops_digest = xxh3_64_with_seed(bytes, self.ops_digest);
    }
}

impl CanvasBackend for DeterministicCanvas {
    fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64, style: &str) {
        self.mix(&x.to_le_bytes());
        self.mix(&y.to_le_bytes());
        self.mix(&w.to_le_bytes());
        self.mix(&h.to_le_bytes());
        self.mix(style.as_bytes());
    }

    fn fill_text(&mut self, text: &str, x: f64, y: f64, font: &str) {
        self.mix(text.as_bytes());
        self.mix(&x.to_le_bytes());
        self.mix(&y.to_le_bytes());
        self.mix(font.as_bytes());
    }

    fn measure_text_width(&self, text: &str, font: &str) -> f64 {
        let base = text.chars().count() as f64 * 7.25;
        let subpixel = (xxh3_64_with_seed(font.as_bytes(), self.seed) % 100) as f64 * 0.001;
        base + subpixel
    }

    fn to_data_url(&self, mime: &str) -> String {
        let mime = if mime.is_empty() { "image/png" } else { mime };
        format!(
            "data:{};base64,PHANTOMV8_{:016x}_{}x{}",
            mime, self.ops_digest, self.width, self.height
        )
    }

    fn get_image_data(&self, width: u32, height: u32) -> Vec<u8> {
        let len = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        let capped = len.min(1024 * 1024);
        let mut out = vec![0u8; capped];
        for (i, chunk) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let h = xxh3_64_with_seed(&(i as u64).to_le_bytes(), self.ops_digest);
            chunk.copy_from_slice(&h.to_le_bytes());
        }
        out
    }
}
