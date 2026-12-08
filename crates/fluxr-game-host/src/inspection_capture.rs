//! Product capture adapter. It re-presents committed draws with the existing
//! Renderer, then writes a bounded exclusive artifact. No image testing here.
use super::{Json, Result, WorldPin, bounded_json, error};
use image::ImageEncoder;
use serde_json::json;
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

pub const MAX_STORAGE: u64 = 64 * 1024 * 1024;
const MAX_FILE: u64 = 16 * 1024 * 1024;
pub struct Request {
    pub name: String,
    pub width: u32,
    pub height: u32,
}
impl Request {
    pub fn validate(name: String, width: u32, height: u32) -> Result<Self> {
        let upper = name.to_ascii_uppercase();
        let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&upper.as_str())
            || (upper.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && matches!(upper.as_bytes()[3], b'1'..=b'9'));
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || reserved
            || width == 0
            || height == 0
            || width > 1920
            || height > 1080
        {
            return Err(error(
                "invalid_argument",
                "simple capture stem and dimensions 1..1920 x 1..1080 required",
            ));
        }
        Ok(Self {
            name,
            width,
            height,
        })
    }
}
pub struct CaptureStore {
    root: PathBuf,
    count: usize,
    bytes: u64,
}
impl CaptureStore {
    /// Trusted host supplies a dedicated existing directory. Artifacts remain
    /// durable after release/shutdown; a new store refuses existing filenames.
    pub fn open(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .map_err(|e| error("invalid_argument", e.to_string()))?;
        if !root.is_dir() {
            return Err(error("invalid_argument", "capture root directory required"));
        }
        // Existing artifacts consume the actual storage allowance, including
        // files produced by a previous process. Unknown entries cannot be reused.
        let mut count = 0;
        let mut bytes = 0u64;
        for item in
            std::fs::read_dir(&root).map_err(|e| error("invalid_argument", e.to_string()))?
        {
            let item = item.map_err(|e| error("invalid_argument", e.to_string()))?;
            let metadata = std::fs::symlink_metadata(item.path())
                .map_err(|e| error("invalid_argument", e.to_string()))?;
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Err(error(
                    "invalid_argument",
                    "capture store contains non-regular entry",
                ));
            }
            count += 1;
            bytes = bytes.saturating_add(metadata.len());
            if count > 4 || bytes > MAX_STORAGE {
                return Err(error(
                    "capacity",
                    "existing capture storage exceeds allowance",
                ));
            }
        }
        if count > 4 || bytes > MAX_STORAGE {
            return Err(error(
                "capacity",
                "existing capture storage exceeds allowance",
            ));
        }
        Ok(Self { root, count, bytes })
    }
    pub(super) fn admit(&self, request: &Request) -> Result<()> {
        if self.count >= 4 || self.bytes.saturating_add(MAX_FILE) > MAX_STORAGE {
            return Err(error("capacity", "retained capture storage exhausted"));
        }
        let path = self.root.join(format!("{}.png", request.name));
        if path
            .try_exists()
            .map_err(|e| error("invalid_argument", e.to_string()))?
        {
            return Err(error("invalid_argument", "capture filename collision"));
        }
        Ok(())
    }
    pub(super) fn capture(
        &mut self,
        request: &Request,
        pin: &WorldPin,
        present: impl FnOnce() -> Result<()>,
    ) -> Result<Json> {
        self.admit(request)?;
        let (width, height) = macroquad::miniquad::window::screen_size();
        let (width, height) = (width as u32, height as u32);
        if width != request.width || height != request.height {
            return Err(error(
                "invalid_argument",
                "capture dimensions must equal current framebuffer",
            ));
        }
        let path = self.root.join(format!("{}.png", request.name));
        // Exclusive creation handles collision races and links without replacing
        // an existing artifact. All fallible file setup precedes rendering.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| error("capture_failed", e.to_string()))?;
        let result = (|| {
            present()?;
            let image = macroquad::prelude::get_screen_data();
            // Same vertical orientation as the existing app_frame export.
            let stride = width as usize * 4;
            let mut rows = image.bytes;
            for y in 0..height as usize / 2 {
                let opposite = height as usize - y - 1;
                let (top, bottom) = rows.split_at_mut(opposite * stride);
                top[y * stride..(y + 1) * stride].swap_with_slice(&mut bottom[..stride]);
            }
            struct BoundedFile {
                file: File,
                bytes: u64,
            }
            impl Write for BoundedFile {
                fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                    if self.bytes.saturating_add(bytes.len() as u64) > MAX_FILE {
                        return Err(std::io::Error::other("capture storage capacity"));
                    }
                    let n = self.file.write(bytes)?;
                    self.bytes += n as u64;
                    Ok(n)
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    self.file.flush()
                }
            }
            let mut output = BoundedFile { file, bytes: 0 };
            image::codecs::png::PngEncoder::new(&mut output)
                .write_image(&rows, width, height, image::ColorType::Rgba8)
                .map_err(|e| error("capture_failed", e.to_string()))?;
            output
                .file
                .sync_all()
                .map_err(|e| error("capture_failed", e.to_string()))?;
            self.count += 1;
            self.bytes += output.bytes;
            let receipt = json!({"world":pin,"artifact":path,"kind":"png","retained":true});
            bounded_json(&receipt, super::MAX_BYTES)?;
            Ok(receipt)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&path);
        }
        result
    }
}
