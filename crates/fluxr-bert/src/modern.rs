//! Fixed GLiClass-style uni-encoder. This is a separate graph from the
//! original BERT feature worker. There is no model-driven operator dispatch.
use crate::model::{fixed_weights, pair};
use crate::network::{dot, finite, gelu, scaled, windowed};
use crate::pieces::Pieces;
use anyhow::{Result, ensure};
use serde_json::json;
use std::{collections::BTreeMap, ffi::OsStr, fs::File, time::Instant};

const W: usize = 384;
const FF: usize = 576;
const HEADS: usize = 6;
const LAYERS: usize = 10;
const EMB: &str = "model.encoder_model.embeddings.tok_embeddings.weight";
const INITIAL: &str = "model.encoder_model.embeddings.norm.weight";
const FINAL: &str = "model.encoder_model.final_norm.weight";

fn shapes() -> BTreeMap<String, Vec<usize>> {
    let mut result = BTreeMap::from([
        (EMB.to_owned(), vec![50370, W]),
        (INITIAL.to_owned(), vec![W]),
        (FINAL.to_owned(), vec![W]),
        // This profile neither normalizes features nor scales logits.
        ("model.logit_scale".to_owned(), vec![]),
    ]);
    for l in 0..LAYERS {
        let p = format!("model.encoder_model.layers.{l}");
        if l > 0 {
            result.insert(format!("{p}.attn_norm.weight"), vec![W]);
        }
        for (name, dims) in [
            ("attn.Wqkv", vec![W * 3, W]),
            ("attn.Wo", vec![W, W]),
            ("mlp_norm", vec![W]),
            ("mlp.Wi", vec![FF * 2, W]),
            ("mlp.Wo", vec![W, FF]),
        ] {
            result.insert(format!("{p}.{name}.weight"), dims);
        }
    }
    for kind in ["text", "classes"] {
        for i in [1, 2] {
            pair(
                &mut result,
                &format!("model.{kind}_projector.linear_{i}"),
                &[W, W],
            );
        }
    }
    for (i, dims) in [(0, [256, W * 2]), (2, [128, 256]), (4, [1, 128])] {
        pair(&mut result, &format!("model.scorer.mlp.{i}"), &dims);
    }
    result
}

fn normalize(x: &[f32], gain: &[f32]) -> Result<Vec<f32>> {
    let mut y = Vec::with_capacity(x.len());
    for row in x.chunks_exact(W) {
        let mu = row.iter().sum::<f32>() / W as f32;
        let s = row.iter().map(|&v| (v - mu) * (v - mu)).sum::<f32>() / W as f32;
        ensure!(s.is_finite(), "normalization overflow");
        let inv = (s + 1e-5).sqrt().recip();
        for j in 0..W {
            y.push((row[j] - mu) * inv * gain[j]);
        }
    }
    finite(&y)?;
    Ok(y)
}

fn rotate(row: &mut [f32], pos: usize) {
    let d = W / HEADS;
    for i in 0..d / 2 {
        let angle = pos as f32 / 160000f32.powf((i * 2) as f32 / d as f32);
        let (sin, cos) = angle.sin_cos();
        for a in row.chunks_exact_mut(d) {
            let first = a[i];
            let second = a[i + d / 2];
            a[i] = first * cos - second * sin;
            a[i + d / 2] = second * cos + first * sin;
        }
    }
}

fn mix(qkv: &[f32], layer: usize) -> Result<Vec<f32>> {
    let mut q = Vec::new();
    let mut k = Vec::new();
    let mut v = Vec::new();
    for (pos, row) in qkv.chunks_exact(3 * W).enumerate() {
        q.extend_from_slice(&row[..W]);
        k.extend_from_slice(&row[W..2 * W]);
        v.extend_from_slice(&row[2 * W..]);
        rotate(&mut q[pos * W..], pos);
        rotate(&mut k[pos * W..], pos);
    }
    let radius = if layer % 3 == 0 { q.len() / W } else { 64 };
    windowed(&q, &k, &v, W, HEADS, radius)
}

fn residual(dst: &mut [f32], delta: &[f32]) -> Result<()> {
    for (x, y) in dst.iter_mut().zip(delta) {
        *x += y;
    }
    finite(dst)
}

fn gated(x: &[f32]) -> Vec<f32> {
    let mut y = Vec::with_capacity(x.len() / 2);
    for row in x.chunks_exact(FF * 2) {
        for i in 0..FF {
            y.push(gelu(row[i]) * row[i + FF]);
        }
    }
    y
}

struct Graph(BTreeMap<String, Vec<f32>>);
impl Graph {
    fn linear(&self, x: &[f32], prefix: &str, input: usize) -> Result<Vec<f32>> {
        let weights = &self.0[&format!("{prefix}.weight")];
        let bias = self.0.get(&format!("{prefix}.bias"));
        let mut y = Vec::with_capacity(x.len() / input * (weights.len() / input));
        for row in x.chunks_exact(input) {
            for (j, coef) in weights.chunks_exact(input).enumerate() {
                y.push(dot(row, coef) + bias.map_or(0., |b| b[j]));
            }
        }
        finite(&y)?;
        Ok(y)
    }

    fn project(&self, x: &[f32], kind: &str) -> Result<Vec<f32>> {
        let mut a = self.linear(x, &format!("model.{kind}_projector.linear_1"), W)?;
        for v in &mut a {
            *v = gelu(*v);
        }
        self.linear(&a, &format!("model.{kind}_projector.linear_2"), W)
    }

    fn logits(&self, x: &[f32], markers: &[usize]) -> Result<Vec<f32>> {
        let cls = self.project(&x[..W], "text")?;
        let mut joined = Vec::new();
        for &i in markers {
            joined.extend_from_slice(&cls);
            joined.extend(self.project(&x[i * W..(i + 1) * W], "classes")?);
        }
        for (stage, size) in [(0, W * 2), (2, 256), (4, 128)] {
            joined = self.linear(&joined, &format!("model.scorer.mlp.{stage}"), size)?;
            if stage != 4 {
                for v in &mut joined {
                    *v = v.max(0.);
                }
            }
        }
        Ok(joined)
    }

    fn score(&self, ids: &[usize], markers: &[usize]) -> Result<(Vec<i64>, Vec<Vec<i64>>)> {
        let table = &self.0[EMB];
        let mut embedded = Vec::new();
        for &id in ids {
            embedded.extend_from_slice(&table[id * W..(id + 1) * W]);
        }
        let mut x = normalize(&embedded, &self.0[INITIAL])?;
        let mut trace = vec![scaled(&x[..8])?];
        for i in 0..LAYERS {
            let p = format!("model.encoder_model.layers.{i}");
            let normalized;
            let source = if i == 0 {
                &x
            } else {
                normalized = normalize(&x, &self.0[&format!("{p}.attn_norm.weight")])?;
                &normalized
            };
            let qkv = self.linear(source, &format!("{p}.attn.Wqkv"), W)?;
            let mix = mix(&qkv, i)?;
            residual(&mut x, &self.linear(&mix, &format!("{p}.attn.Wo"), W)?)?;
            let mid = normalize(&x, &self.0[&format!("{p}.mlp_norm.weight")])?;
            let packed = self.linear(&mid, &format!("{p}.mlp.Wi"), W)?;
            residual(
                &mut x,
                &self.linear(&gated(&packed), &format!("{p}.mlp.Wo"), FF)?,
            )?;
            trace.push(scaled(&x[..8])?);
        }
        let x = normalize(&x, &self.0[FINAL])?;
        trace.push(scaled(&x[..8])?);
        Ok((scaled(&self.logits(&x, markers)?)?, trace))
    }
}

pub(super) fn run(model: &OsStr, tokenizer: &OsStr) -> Result<()> {
    let start = Instant::now();
    let (ids, markers) = Pieces::read(File::open(tokenizer)?)?.request(std::io::stdin().lock())?;
    let tokenize_us = start.elapsed().as_micros();
    let load = Instant::now();
    let graph = Graph(fixed_weights(File::open(model)?, shapes())?);
    let load_us = load.elapsed().as_micros();
    let run = Instant::now();
    let (logits, trace) = graph.score(&ids, &markers)?;
    let forward_us = run.elapsed().as_micros();
    println!(
        "{}",
        json!({"format":"modern-labels-v1","ids":ids,"markers":markers,"logits_e7":logits,
        "trace_e7":trace,"tokenize_us":tokenize_us,"load_us":load_us,"forward_us":forward_us})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_graph() {
        let s = shapes();
        assert_eq!(s.len(), 77);
        assert!(s["model.logit_scale"].is_empty());
        assert_eq!(
            s.values()
                .map(|d| d.iter().product::<usize>())
                .sum::<usize>(),
            32_705_154
        );
        assert!(!s.contains_key("model.encoder_model.layers.0.attn_norm.weight"));
    }

    #[test]
    fn split_half_rotation_and_gate() {
        let mut x = vec![0.; W];
        x[0] = 1.;
        x[64 + 32] = 1.;
        rotate(&mut x, 1);
        assert!((x[32] - 1f32.sin()).abs() < 1e-6);
        assert!((x[64] + 1f32.sin()).abs() < 1e-6);
        assert_eq!(x[1], 0.);
        let mut arr = vec![0.; 2 * FF];
        arr[0] = 1.;
        arr[FF] = -2.;
        assert!((gated(&arr)[0] + 1.6826895).abs() < 2e-6);
    }

    #[test]
    fn local_radius_includes_64_and_excludes_65() {
        let mut qkv = vec![0.; 66 * W * 3];
        qkv[64 * W * 3 + 2 * W] = 65.;
        qkv[65 * W * 3 + 2 * W] = 67.;
        for i in 0..10 {
            let out = mix(&qkv, i).unwrap();
            let expected = if [0, 3, 6, 9].contains(&i) { 2. } else { 1. };
            assert!((out[0] - expected).abs() < 1e-5);
            assert!((out[W] - 2.).abs() < 1e-5);
        }
    }

    #[test]
    fn small_variance_and_gain() {
        let mut x = vec![0.; W];
        for a in x[..W / 2].iter_mut() {
            *a = 0.001;
        }
        let y = normalize(&x, &[2.; W]).unwrap();
        assert!((y[0] - 0.31234753).abs() < 2e-6);
        assert!((y[W - 1] + 0.31234753).abs() < 2e-6);
    }
}
