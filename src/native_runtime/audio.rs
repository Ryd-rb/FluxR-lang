use super::request;
use crate::structured::{Module, Value};
use macroquad::audio::{
    PlaySoundParams, Sound, load_sound_from_bytes, play_sound, set_sound_volume,
};
use std::{error::Error, io, path::Path};

pub(super) const MAX_FRAME_CUES: usize = 1024;

pub struct Mix {
    levels: Vec<f32>,
    cues: Vec<(usize, f32)>,
}

impl Mix {
    pub fn project(module: &Module, export: &str, args: &[Value]) -> Result<Self, Box<dyn Error>> {
        Self::from_value(&request(module, export, args)?)
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, Box<dyn Error>> {
        let Value::Record(fields) = value else {
            return Err("expected an audio mix record".into());
        };
        let [Value::List(levels), Value::List(cues)] = fields.as_ref() else {
            return Err("expected loop levels and audio cues".into());
        };
        let level = |value: &Value| match value {
            Value::I64(value) if (0..=1000).contains(value) => Ok(*value as f32 / 1000.0),
            _ => Err("audio level must be between 0 and 1000"),
        };
        let levels = levels.iter().map(level).collect::<Result<_, _>>()?;
        let cues = cues
            .iter()
            .map(|cue| {
                if let Value::Record(fields) = cue
                    && let [Value::I64(asset), gain] = fields.as_ref()
                {
                    return Ok((usize::try_from(*asset)?, level(gain)?));
                }
                Err::<_, Box<dyn Error>>("expected an audio cue record".into())
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { levels, cues })
    }

    pub(super) fn validate(&self, loops: usize, cues: usize) -> Result<(), &'static str> {
        if self.levels.len() != loops || self.cues.iter().any(|(asset, _)| *asset >= cues) {
            return Err("audio mix does not match the catalog");
        }
        Ok(())
    }

    pub(super) fn admit(&self, loops: usize, cues: usize) -> Result<(), &'static str> {
        if self.cues.len() > MAX_FRAME_CUES {
            return Err("frame audio cue admission limit exceeded");
        }
        self.validate(loops, cues)
    }

    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    pub fn cues(&self) -> &[(usize, f32)] {
        &self.cues
    }

    pub fn replace_levels(&mut self, next: Self) {
        self.levels = next.levels;
        self.cues.extend(next.cues);
    }
}

pub struct Mixer {
    loops: Vec<Sound>,
    cues: Vec<Sound>,
    levels: Vec<f32>,
    targets: Vec<f32>,
}

impl Mixer {
    pub async fn load(catalog: &Path, assets: &Path) -> Result<Option<Self>, Box<dyn Error>> {
        let catalog = match super::application::read(catalog, 16384)
            .and_then(|b| Ok(String::from_utf8(b)?))
        {
            Ok(catalog) => catalog,
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        let mut charge = super::asset_data::Charge::default();
        let mut loops = Vec::new();
        let mut cues = Vec::new();
        for row in catalog.lines().filter(|row| !row.trim().is_empty()) {
            let (kind, filename) = row.split_once('\t').ok_or("invalid audio catalog row")?;
            if !filename.ends_with(".ogg")
                || !filename
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            {
                return Err("audio catalog expects a filename".into());
            }
            let sounds = match kind {
                "loop" => &mut loops,
                "cue" => &mut cues,
                _ => return Err("unknown audio catalog row type".into()),
            };
            let (cpu, next) = super::asset_data::import_file(
                assets.join(filename),
                super::asset_data::Format::Audio,
            )?;
            charge = charge.checked_add(next).ok_or("audio budget overflow")?;
            if charge.cpu > 512 << 20 || charge.device > 128 << 20 {
                return Err("aggregate audio budget".into());
            }
            let super::asset_data::CpuAsset::Audio(pcm) = cpu else {
                unreachable!()
            };
            sounds.push(load_sound_from_bytes(&pcm).await?);
        }
        let levels = vec![0.0; loops.len()];
        for sound in &loops {
            play_sound(
                sound,
                PlaySoundParams {
                    looped: true,
                    volume: 0.0,
                },
            );
        }
        Ok(Some(Self {
            loops,
            cues,
            targets: levels.clone(),
            levels,
        }))
    }

    pub fn apply(&mut self, mix: Mix) -> Result<(), &'static str> {
        mix.validate(self.loops.len(), self.cues.len())?;
        self.apply_validated(mix);
        Ok(())
    }

    fn apply_validated(&mut self, mix: Mix) {
        self.targets = mix.levels;
        for (asset, volume) in mix.cues {
            play_sound(
                &self.cues[asset],
                PlaySoundParams {
                    looped: false,
                    volume,
                },
            );
        }
    }

    pub fn advance(&mut self, dt: f32) {
        for ((sound, level), &target) in self.loops.iter().zip(&mut self.levels).zip(&self.targets)
        {
            let step = (target - *level).clamp(-dt, dt);
            if step != 0.0 {
                *level += step;
                set_sound_volume(sound, *level);
            }
        }
    }
}

// Holds the catalog exclusively until consumed; no catalog replacement can
// change the meaning of an admitted cue index.
pub(super) struct PreparedMix<'a> {
    mixer: Option<&'a mut Mixer>,
    mix: Mix,
}

pub(super) fn prepare(
    mixer: Option<&mut Mixer>,
    mix: Mix,
) -> Result<PreparedMix<'_>, Box<dyn Error>> {
    let (loops, cues) = mixer
        .as_ref()
        .map_or((0, 0), |m| (m.loops.len(), m.cues.len()));
    mix.admit(loops, cues)?;
    Ok(PreparedMix { mixer, mix })
}

impl PreparedMix<'_> {
    pub fn dispatch(self, dt: f32) {
        if let Some(mixer) = self.mixer {
            mixer.apply_validated(self.mix);
            mixer.advance(dt);
        }
    }
}
