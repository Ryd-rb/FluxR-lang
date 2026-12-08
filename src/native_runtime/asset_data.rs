//! CPU import contracts. No file I/O or device initialization occurs here.
use super::mesh::{CpuModel, Model};
use macroquad::prelude::Texture2D;
use serde::{Deserialize, Serialize};
use std::io::Cursor;

type Result<T> = std::result::Result<T, String>;
thread_local! { static COUNTS: std::cell::Cell<(u64,u64)> = const { std::cell::Cell::new((0,0)) }; }
/// Current-thread instrumentation: file reads and CPU imports, independent of timings.
pub fn stage_counts() -> (u64, u64) {
    COUNTS.with(|c| c.get())
}
pub fn record_source_access() {
    COUNTS.with(|c| {
        let (a, b) = c.get();
        c.set((a + 1, b));
    });
}
pub(super) fn record_decode() {
    COUNTS.with(|c| {
        let (a, b) = c.get();
        c.set((a, b + 1));
    });
}
pub const IMPORTER: &str = "fluxr-assets-v1:gltf-1.4.1:image-0.24.9:audrey-0.3.0:macroquad-0.4.16";
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Format {
    Glb,
    Texture,
    Audio,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Charge {
    pub source: usize,
    pub cpu: usize,
    pub device: usize,
}
impl Charge {
    pub fn fits(self, cap: Self) -> bool {
        self.source <= cap.source && self.cpu <= cap.cpu && self.device <= cap.device
    }
    pub fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            source: self.source.checked_add(other.source)?,
            cpu: self.cpu.checked_add(other.cpu)?,
            device: self.device.checked_add(other.device)?,
        })
    }
}
#[derive(Clone)]
pub struct CpuImage {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
}
impl CpuImage {
    pub fn upload(&self) -> Texture2D {
        Texture2D::from_rgba8(self.width, self.height, &self.rgba)
    }
}
pub enum CpuAsset {
    Mesh(CpuModel),
    Texture(CpuImage),
    Audio(Vec<u8>),
}
pub enum DeviceAsset {
    Mesh(std::rc::Rc<Model>),
    Texture(Texture2D),
    Audio(macroquad::audio::Sound),
}
impl CpuAsset {
    /// Call on the device owner, before frame preparation, with an admitted byte budget.
    /// Audio is normalized PCM: backend registration copies PCM; no compressed codec runs here.
    pub async fn upload(&self) -> Result<DeviceAsset> {
        Ok(match self {
            Self::Mesh(model) => DeviceAsset::Mesh(std::rc::Rc::new(model.upload())),
            Self::Texture(image) => DeviceAsset::Texture(image.upload()),
            Self::Audio(pcm) => DeviceAsset::Audio(
                macroquad::audio::load_sound_from_bytes(pcm)
                    .await
                    .map_err(|e| e.to_string())?,
            ),
        })
    }
}
fn dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
    let (w, h) = image::io::Reader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Err("decoded image dimensions exceed profile".into());
    }
    Ok((w, h))
}
pub(super) fn decode_image(
    bytes: &[u8],
) -> std::result::Result<CpuImage, Box<dyn std::error::Error>> {
    record_decode();
    let (w, h) = dimensions(bytes)?;
    let mut reader = image::io::Reader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::io::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(u64::from(w) * u64::from(h) * 16);
    reader.limits(limits);
    let image = reader.decode()?.to_rgba8();
    Ok(CpuImage {
        width: w as u16,
        height: h as u16,
        rgba: image.into_raw(),
    })
}
fn image_charge(bytes: &[u8]) -> Result<Charge> {
    let (w, h) = dimensions(bytes)?;
    let pixels = w as usize * h as usize;
    // Codec scratch/conversion plus final RGBA and device copy. No mipmaps in this profile.
    Ok(Charge {
        source: 0,
        cpu: pixels * 20,
        device: pixels * 4,
    })
}
/// Inspect headers/counts before allocating decoded images, vertices or samples.
/// Caller must reserve this aggregate charge before `decode`.
pub fn inspect(bytes: &[u8], format: Format) -> Result<Charge> {
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("compressed source limit".into());
    }
    let mut charge = Charge {
        source: bytes.len(),
        ..Charge::default()
    };
    let mut add = |value: Charge| -> Result<()> {
        charge = charge.checked_add(value).ok_or("asset charge overflow")?;
        Ok(())
    };
    match format {
        Format::Texture => add(image_charge(bytes)?)?,
        Format::Audio => {
            let profile = super::asset_audio::profile(bytes)?;
            let normalized = 44100 * 2 * 4 * 10;
            // Source sample Vec growth, normalized PCM, backend copy, bounded setup scratch.
            add(Charge {
                source: 0,
                cpu: profile.rate as usize * profile.channels as usize * 10 * 4 * 2
                    + normalized * 2
                    + (32 << 20),
                device: normalized,
            })?;
        }
        Format::Glb => {
            let file = gltf::Gltf::from_slice(bytes).map_err(|e| e.to_string())?;
            if file.buffers().count() != 1
                || file.nodes().count() > 256
                || file.images().count() > 16
                || file.accessors().any(|a| a.count() > 600_000)
            {
                return Err("GLB count limits".into());
            }
            let data = file.blob.as_deref().ok_or("expected binary GLB")?;
            for image in file.images() {
                let gltf::image::Source::View { view, .. } = image.source() else {
                    return Err("embedded images required".into());
                };
                let end = view
                    .offset()
                    .checked_add(view.length())
                    .ok_or("image bounds overflow")?;
                add(image_charge(
                    data.get(view.offset()..end).ok_or("image bounds")?,
                )?)?;
            }
            let mut indices = 0usize;
            // Count per node instance, including geometry sharing: decoded output is expanded per instance.
            for node in file.nodes() {
                if let Some(mesh) = node.mesh() {
                    for part in mesh.primitives() {
                        let n = part
                            .get(&gltf::Semantic::Positions)
                            .ok_or("position accessor missing")?
                            .count();
                        let count = part.indices().map_or(n, |a| a.count());
                        indices = indices.checked_add(count).ok_or("geometry overflow")?;
                        if indices > 1_500_000 {
                            return Err("geometry index budget".into());
                        }
                        let final_bytes = count
                            .checked_mul(std::mem::size_of::<macroquad::models::Vertex>() + 2)
                            .ok_or("geometry overflow")?;
                        // Source vertices, remap scratch, expanded batches, device-side retained Mesh vectors.
                        add(Charge {
                            source: 0,
                            cpu: (n * std::mem::size_of::<macroquad::models::Vertex>()
                                + final_bytes)
                                * 4,
                            device: final_bytes,
                        })?;
                    }
                }
            }
            // Bounded animation tables and parser scratch, charged even for unselected clips.
            let keys = file
                .accessors()
                .try_fold(0usize, |sum, a| sum.checked_add(a.count()))
                .ok_or("GLB accessor count overflow")?;
            if keys > 4_000_000 {
                return Err("GLB aggregate accessor limit".into());
            }
            add(Charge {
                source: 0,
                cpu: keys
                    .checked_mul(32 * 32)
                    .and_then(|n| n.checked_add(bytes.len() * 8))
                    .ok_or("GLB CPU charge overflow")?,
                device: 0,
            })?;
        }
    }
    Ok(charge)
}
pub fn decode(
    bytes: &[u8],
    format: Format,
    clips: &[String],
    anchors: &[String],
) -> Result<CpuAsset> {
    record_decode();
    Ok(match format {
        Format::Glb => {
            CpuAsset::Mesh(CpuModel::decode(bytes, clips, anchors).map_err(|e| e.to_string())?)
        }
        Format::Texture => CpuAsset::Texture(decode_image(bytes).map_err(|e| e.to_string())?),
        Format::Audio => {
            super::asset_audio::profile(bytes)?;
            let mut reader = audrey::Reader::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
            let d = reader.description();
            let channels = d.channel_count() as usize;
            let max_samples = d.sample_rate() as usize * 10 * channels;
            let samples: Vec<f32> = reader
                .samples::<f32>()
                .take(max_samples + 1)
                .collect::<std::result::Result<_, _>>()
                .map_err(|e| e.to_string())?;
            if samples.is_empty()
                || samples.len() > max_samples
                || !samples.len().is_multiple_of(channels)
                || samples.iter().any(|s| !s.is_finite())
            {
                return Err("invalid/oversized audio samples".into());
            }
            let frames = samples.len() / channels;
            let normalized = frames * 44100 / d.sample_rate() as usize;
            let size = normalized * 2 * 4;
            let mut wav = Vec::with_capacity(size + 44);
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&((size + 36) as u32).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&3u16.to_le_bytes());
            wav.extend_from_slice(&2u16.to_le_bytes());
            wav.extend_from_slice(&44100u32.to_le_bytes());
            wav.extend_from_slice(&(44100u32 * 8).to_le_bytes());
            wav.extend_from_slice(&8u16.to_le_bytes());
            wav.extend_from_slice(&32u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&(size as u32).to_le_bytes());
            for n in 0..normalized {
                let index = (n * d.sample_rate() as usize / 44100).min(frames - 1) * channels;
                for channel in 0..2 {
                    wav.extend_from_slice(
                        &samples[index + channel.min(channels - 1)].to_le_bytes(),
                    );
                }
            }
            CpuAsset::Audio(wav)
        }
    })
}

/// Startup compatibility adapter. One capped worker at a time; the persistent
/// host uses its nonblocking queue instead. Device objects never enter this thread.
pub(super) fn import_file(path: std::path::PathBuf, format: Format) -> Result<(CpuAsset, Charge)> {
    std::thread::spawn(move || {
        let bytes = super::application::read(&path, 32 << 20).map_err(|e| e.to_string())?;
        let charge = inspect(&bytes, format)?;
        if charge.cpu > 128 << 20 || charge.device > 32 << 20 {
            return Err("asset budget".into());
        }
        Ok((decode(&bytes, format, &[], &[])?, charge))
    })
    .join()
    .map_err(|_| "asset worker failed")?
}
