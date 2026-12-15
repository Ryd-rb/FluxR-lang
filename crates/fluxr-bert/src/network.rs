use crate::model::Model;
use anyhow::{Result, ensure};
use std::f32::consts::FRAC_1_SQRT_2;

// Rows are contiguous. The final scalar tail supports non-multiples of eight.
pub(super) fn dot(x: &[f32], y: &[f32]) -> f32 {
    let (a, rest) = x.as_chunks::<8>();
    let (b, tail) = y.as_chunks::<8>();
    let mut acc = [0f32; 8];
    for (u, v) in a.iter().zip(b) {
        for j in 0..8 {
            acc[j] += u[j] * v[j];
        }
    }
    acc.into_iter().sum::<f32>() + rest.iter().zip(tail).map(|(u, v)| u * v).sum::<f32>()
}

pub(super) fn finite(v: &[f32]) -> Result<()> {
    ensure!(v.iter().all(|x| x.is_finite()), "nonfinite intermediate");
    Ok(())
}

pub(super) fn attention(
    q: &[f32],
    k: &[f32],
    v: &[f32],
    w: usize,
    heads: usize,
) -> Result<Vec<f32>> {
    windowed(q, k, v, w, heads, q.len() / w)
}

pub(super) fn windowed(
    q: &[f32],
    k: &[f32],
    v: &[f32],
    w: usize,
    heads: usize,
    radius: usize,
) -> Result<Vec<f32>> {
    let head = w / heads;
    let scale = (head as f32).sqrt().recip();
    let mut out = vec![0f32; q.len()];
    let mut scores = vec![0f32; q.len() / w];
    for (position, (query, row)) in q.chunks_exact(w).zip(out.chunks_exact_mut(w)).enumerate() {
        let left = position.saturating_sub(radius);
        let right = (position + radius + 1).min(q.len() / w);
        let scores = &mut scores[..right - left];
        let k = &k[left * w..right * w];
        let v = &v[left * w..right * w];
        for start in (0..w).step_by(head) {
            let span = start..start + head;
            for (s, key) in scores.iter_mut().zip(k.chunks_exact(w)) {
                *s = dot(&query[span.clone()], &key[span.clone()]) * scale;
            }
            finite(scores)?;
            let m = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let mut total = 0f32;
            for s in scores.iter_mut() {
                *s = (*s - m).exp();
                total += *s;
            }
            for (s, value) in scores.iter().zip(v.chunks_exact(w)) {
                let p = s / total;
                for j in span.clone() {
                    row[j] += p * value[j];
                }
            }
        }
    }
    finite(&out)?;
    Ok(out)
}

pub(super) fn scaled(values: &[f32]) -> Result<Vec<i64>> {
    values
        .iter()
        .map(|&x| {
            ensure!(x.is_finite() && x.abs() <= 1e6, "output scale");
            Ok((f64::from(x) * 10_000_000.).round() as i64)
        })
        .collect()
}

pub(super) fn gelu(x: f32) -> f32 {
    0.5 * x * (1. + libm::erff(x * FRAC_1_SQRT_2))
}

impl Model {
    fn linear(&self, x: &[f32], name: &str, input: usize) -> Result<Vec<f32>> {
        let matrix = &self.weights[&format!("{name}.weight")];
        let bias = &self.weights[&format!("{name}.bias")];
        let mut y = Vec::with_capacity(x.len() / input * bias.len());
        for row in x.chunks_exact(input) {
            for (coef, b) in matrix.chunks_exact(input).zip(bias) {
                y.push(dot(coef, row) + b);
            }
        }
        finite(&y)?;
        Ok(y)
    }

    fn norm(&self, x: &mut [f32], residual: Option<&[f32]>, name: &str) -> Result<()> {
        let gain = &self.weights[&format!("{name}.weight")];
        let bias = &self.weights[&format!("{name}.bias")];
        if let Some(skip) = residual {
            for (a, b) in x.iter_mut().zip(skip) {
                *a += b;
            }
        }
        for row in x.chunks_exact_mut(self.w) {
            let mean = row.iter().sum::<f32>() / self.w as f32;
            let var = row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / self.w as f32;
            ensure!(var.is_finite(), "invalid variance");
            let inv = (var + 1e-12).sqrt().recip();
            for j in 0..self.w {
                row[j] = (row[j] - mean) * inv * gain[j] + bias[j];
            }
        }
        finite(x)
    }

    pub fn encode(&self, ids: &[usize]) -> Result<(Vec<i64>, Vec<Vec<i64>>)> {
        let w = self.w;
        let table = &self.weights["embeddings.word_embeddings.weight"];
        let pos = &self.weights["embeddings.position_embeddings.weight"];
        let kind = &self.weights["embeddings.token_type_embeddings.weight"];
        ensure!(
            (3..=128).contains(&ids.len()) && ids.len() <= self.positions,
            "position limit"
        );
        let mut x = Vec::with_capacity(ids.len() * w);
        for (i, &id) in ids.iter().enumerate() {
            ensure!(id < table.len() / w, "token range");
            for j in 0..w {
                x.push(table[id * w + j] + kind[j] + pos[i * w + j]);
            }
        }
        self.norm(&mut x, None, "embeddings.LayerNorm")?;
        let mut trace = vec![scaled(&x[..8])?];
        for i in 0..self.layers {
            let p = format!("encoder.layer.{i}");
            let project = |which: &str| self.linear(&x, &format!("{p}.attention.self.{which}"), w);
            let mixed = attention(
                &project("query")?,
                &project("key")?,
                &project("value")?,
                w,
                self.heads,
            )?;
            let mut y = self.linear(&mixed, &format!("{p}.attention.output.dense"), w)?;
            self.norm(&mut y, Some(&x), &format!("{p}.attention.output.LayerNorm"))?;
            let mut inner = self.linear(&y, &format!("{p}.intermediate.dense"), w)?;
            for v in &mut inner {
                *v = gelu(*v);
            }
            x = self.linear(&inner, &format!("{p}.output.dense"), self.ff)?;
            self.norm(&mut x, Some(&y), &format!("{p}.output.LayerNorm"))?;
            trace.push(scaled(&x[..8])?);
        }
        let mut mean = vec![0f32; w];
        for row in x.chunks_exact(w) {
            for j in 0..w {
                mean[j] += row[j];
            }
        }
        for v in &mut mean {
            *v /= ids.len() as f32;
        }
        let norm = dot(&mean, &mean).sqrt();
        ensure!(norm.is_finite() && norm > 1e-12, "degenerate embedding");
        for v in &mut mean {
            *v /= norm;
        }
        Ok((scaled(&mean)?, trace))
    }
}

#[cfg(test)]
#[test]
fn gaussian_gelu() {
    for (x, y) in [
        (-1., -0.15865526),
        (0., 0.),
        (1., 0.8413447),
        (3., 2.9959502),
    ] {
        assert!((gelu(x) - y).abs() < 3e-7);
    }
    assert_eq!(dot(&[2.; 11], &[3.; 11]), 66.);
}
