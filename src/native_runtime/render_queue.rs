//! CPU-only, bounded scene submission plan. No GPU/resource owners are retained.
use super::transform_math::DrawTransform;
use macroquad::prelude::*;

pub(super) const MAX_QUEUE_ITEMS: usize = 65_536;

#[derive(Clone, Copy, Debug)]
pub(super) struct ModelDraw {
    pub asset: usize,
    pub part: usize,
    pub transform: DrawTransform,
    pub light: Vec3,
    pub eye: Vec3,
    pub surface: Vec4,
    pub emission: Vec3,
    pub coverage: f32,
    pub reveal: Vec4,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Submission {
    Model(ModelDraw),
    Command(usize),
    Shadow(usize),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Item {
    pub submission: Submission,
    pub blended: bool,
    pub depth: f64,
    pub sequence: usize,
}

// Camera-forward depth, evaluated in f64 so large finite world positions do not
// overflow the sorting key. Equal depths keep source command/part order.
pub(super) fn depth(center: Vec3, eye: Vec3, forward: Vec3) -> Result<f64, &'static str> {
    if !center.is_finite() {
        return Err("non-finite queue depth proxy");
    }
    Ok((0..3)
        .map(|i| (center[i] as f64 - eye[i] as f64) * forward[i] as f64)
        .sum())
}

pub(super) struct Plan {
    pub batches: Vec<Vec<Item>>,
    pending: Vec<Item>,
    count: usize,
}

impl Plan {
    pub fn new(commands: usize) -> Self {
        Self {
            batches: (0..=commands).map(|_| Vec::new()).collect(),
            pending: Vec::new(),
            count: 0,
        }
    }

    pub fn push(
        &mut self,
        submission: Submission,
        blended: bool,
        depth: f64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.count == MAX_QUEUE_ITEMS || !depth.is_finite() {
            return Err("scene queue item/depth admission limit exceeded".into());
        }
        self.pending.try_reserve(1)?;
        self.pending.push(Item {
            submission,
            blended,
            depth,
            sequence: self.count,
        });
        self.count += 1;
        Ok(())
    }

    pub fn barrier(&mut self, command: usize) {
        if self.pending.is_empty() {
            return;
        }
        // Unstable sort needs no scratch allocation; sequence makes ties unique.
        self.pending.sort_unstable_by(|a, b| {
            a.blended
                .cmp(&b.blended)
                .then_with(|| {
                    if a.blended {
                        b.depth.total_cmp(&a.depth)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then(a.sequence.cmp(&b.sequence))
        });
        self.batches[command] = std::mem::take(&mut self.pending);
    }
}
