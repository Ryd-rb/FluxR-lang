//! Independent scalar f64 control for one bounded ModernBERT uni-encoder graph.
//!
//! Interface: modern_reference WEIGHTS LOWERCASE_SHA256 TOKEN_IDS_COMMA_SEPARATED
//! Reads one local regular safetensors file <=192 MiB, never model code, a
//! tokenizer, configuration, subprocess or network. The complete named F32
//! architecture is fixed below, including one required unused logit_scale scalar.
//! Optional metadata is exactly {"format":"pt"}. This is not a generic loader.
//!
//! The caller supplies 1..25 nonempty label spans and nonempty text, all ordinary
//! IDs 0..50279: [50281,(50368 label_ids)+,50369,text_ids,50282]. At most 128
//! all-visible tokens; no padding, truncation or tokenization. Label markers are
//! scored in input order. No feature/logit normalization, sigmoid or scale.
//!
//! Architecture: width384, FF576, 6 heads x64, 10 pre-norm residual blocks;
//! attention norm is identity in layer0. QKV is packed [Q,K,V], split-half RoPE
//! theta160000 at zero-based positions for every layer. Layers0,3,6,9 attend
//! globally; others use inclusive distance<=64. All norms have gain only,
//! population variance, epsilon1e-5. MLP is GELU(first576)*second576. Final norm
//! precedes separate biased 384->384->384 erf-GELU projectors for first CLS and
//! class markers; concatenated [CLS,marker] goes to 768->256 ReLU->128 ReLU->1.
//!
//! All numerical loops use scalar f64 after exact promotion of F32 weights.
//! GELU uses an independently derived convergent erf series, with |x/sqrt(2)|>=8
//! saturation (erfc<1.2e-29), not a tanh approximation. This remains a floating
//! control, not an exact-real or cross-platform bitwise oracle. No src/ code is
//! shared. JSON gives raw logits_e7 and 12x8 trace_e7 (embedding norm, each block,
//! final norm), rounded after multiplication by 1e7. Preparation includes SHA,
//! file/shape/value checks; execution includes trace collection, excludes JSON.
//! This trusted reference program does not establish hostile-code isolation.

use anyhow::{Context, Result, ensure};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Instant;

const MAX_FILE: usize = 192 * 1024 * 1024;
const MAX_HEADER: usize = 2 * 1024 * 1024;
const MAX_TENSORS: usize = 128;
const MAX_MACS: u64 = 2_000_000_000;
const H: usize = 384;
const FF: usize = 576;
const HEADS: usize = 6;
const D: usize = 64;
const LAYERS: usize = 10;
const EPS: f64 = 1e-5;

// Reject duplicate keys at every nesting depth before interpreting the header.
struct UniqueJson(Value);
impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<S: Deserializer<'de>>(deserializer: S) -> Result<Self, S::Error> {
        struct JsonVisitor;
        impl<'de> Visitor<'de> for JsonVisitor {
            type Value = UniqueJson;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("JSON with unique object keys")
            }
            fn visit_bool<E: de::Error>(self, x: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Bool(x)))
            }
            fn visit_i64<E: de::Error>(self, x: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Number(x.into())))
            }
            fn visit_u64<E: de::Error>(self, x: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Number(x.into())))
            }
            fn visit_f64<E: de::Error>(self, x: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(x)
                    .map(|n| UniqueJson(Value::Number(n)))
                    .ok_or_else(|| E::custom("nonfinite JSON number"))
            }
            fn visit_str<E: de::Error>(self, x: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(x.to_owned())))
            }
            fn visit_string<E: de::Error>(self, x: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::String(x)))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(Value::Null))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                self.visit_unit()
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(UniqueJson(value)) = seq.next_element()? {
                    values.push(value);
                }
                Ok(UniqueJson(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = Map::new();
                while let Some((key, UniqueJson(value))) = map.next_entry::<String, UniqueJson>()? {
                    if values.insert(key.clone(), value).is_some() {
                        return Err(de::Error::custom(format!("duplicate JSON key {key}")));
                    }
                }
                Ok(UniqueJson(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(JsonVisitor)
    }
}

#[derive(Clone)]
struct Tensor<'a> {
    shape: Vec<usize>,
    bytes: &'a [u8],
}
impl Tensor<'_> {
    #[inline]
    fn at(&self, index: usize) -> f64 {
        let p = index * 4;
        f32::from_le_bytes(self.bytes[p..p + 4].try_into().unwrap()) as f64
    }
}

fn integer(value: &Value, label: &str) -> Result<usize> {
    usize::try_from(value.as_u64().with_context(|| format!("invalid {label}"))?)
        .with_context(|| format!("oversized {label}"))
}

fn parse_file(bytes: &[u8]) -> Result<BTreeMap<String, Tensor<'_>>> {
    ensure!(
        bytes.len() >= 10 && bytes.len() <= MAX_FILE,
        "file size limit"
    );
    let header_len = usize::try_from(u64::from_le_bytes(bytes[..8].try_into().unwrap()))
        .context("oversized header")?;
    ensure!((2..=MAX_HEADER).contains(&header_len), "header size limit");
    let start = 8usize.checked_add(header_len).context("header overflow")?;
    ensure!(
        start <= bytes.len() && bytes[8] == b'{',
        "invalid/truncated header"
    );
    let UniqueJson(header) = serde_json::from_slice(&bytes[8..start])?;
    let header = header.as_object().context("header must be an object")?;
    ensure!(header.len() <= MAX_TENSORS + 1, "tensor count limit");
    let data = &bytes[start..];
    let mut tensors = BTreeMap::new();
    let mut spans = Vec::new();
    for (name, spec) in header {
        if name == "__metadata__" {
            ensure!(*spec == json!({"format":"pt"}), "unsupported metadata");
            continue;
        }
        ensure!(name.len() <= 160 && name.is_ascii(), "invalid tensor name");
        let spec = spec.as_object().context("tensor must be an object")?;
        ensure!(
            spec.len() == 3,
            "tensor requires dtype, shape, data_offsets"
        );
        ensure!(
            spec.get("dtype").and_then(Value::as_str) == Some("F32"),
            "only F32 supported"
        );
        let shape_json = spec
            .get("shape")
            .and_then(Value::as_array)
            .context("missing shape")?;
        ensure!(shape_json.len() <= 2, "rank limit");
        ensure!(
            !shape_json.is_empty() || name == "model.logit_scale",
            "only logit_scale may be scalar"
        );
        let mut shape = Vec::new();
        let mut count = 1usize;
        for dim in shape_json {
            let dim = integer(dim, "dimension")?;
            ensure!((1..=131_072).contains(&dim), "dimension limit");
            count = count.checked_mul(dim).context("element count overflow")?;
            shape.push(dim);
        }
        let offsets = spec
            .get("data_offsets")
            .and_then(Value::as_array)
            .context("missing offsets")?;
        ensure!(offsets.len() == 2, "invalid offsets");
        let begin = integer(&offsets[0], "offset")?;
        let end = integer(&offsets[1], "offset")?;
        let length = count.checked_mul(4).context("tensor length overflow")?;
        ensure!(
            begin <= end && end <= data.len(),
            "out-of-bounds tensor {name}"
        );
        ensure!(
            begin % 4 == 0 && end - begin == length,
            "tensor layout mismatch for {name}"
        );
        spans.push((begin, end));
        tensors.insert(
            name.clone(),
            Tensor {
                shape,
                bytes: &data[begin..end],
            },
        );
    }
    spans.sort_unstable();
    let mut cursor = 0;
    for (begin, end) in spans {
        ensure!(begin == cursor, "overlap or hole in tensor data");
        cursor = end;
    }
    ensure!(cursor == data.len(), "unclaimed tensor data");
    ensure!(tensors.len() <= MAX_TENSORS, "tensor count limit");
    for (name, tensor) in &tensors {
        for bytes in tensor.bytes.chunks_exact(4) {
            let value = f32::from_le_bytes(bytes.try_into().unwrap());
            ensure!(
                value.is_finite() && value.abs() <= 1e6,
                "invalid weight in {name}"
            );
        }
    }
    Ok(tensors)
}

fn take<'a>(
    tensors: &mut BTreeMap<String, Tensor<'a>>,
    name: &str,
    shape: &[usize],
) -> Result<Tensor<'a>> {
    let tensor = tensors
        .remove(name)
        .with_context(|| format!("missing {name}"))?;
    ensure!(tensor.shape == shape, "shape mismatch for {name}");
    Ok(tensor)
}

struct Dense<'a> {
    weight: Tensor<'a>,
    bias: Option<Tensor<'a>>,
    input: usize,
    output: usize,
}
impl<'a> Dense<'a> {
    fn load(
        tensors: &mut BTreeMap<String, Tensor<'a>>,
        name: &str,
        input: usize,
        output: usize,
        biased: bool,
    ) -> Result<Self> {
        Ok(Self {
            weight: take(tensors, &format!("{name}.weight"), &[output, input])?,
            bias: if biased {
                Some(take(tensors, &format!("{name}.bias"), &[output])?)
            } else {
                None
            },
            input,
            output,
        })
    }
    fn apply(&self, x: &[f64]) -> Result<Vec<f64>> {
        ensure!(x.len() % self.input == 0, "internal dense shape mismatch");
        let mut out = vec![0.0; x.len() / self.input * self.output];
        for (row, dst) in x
            .chunks_exact(self.input)
            .zip(out.chunks_exact_mut(self.output))
        {
            for (o, value) in dst.iter_mut().enumerate() {
                let mut sum = self.bias.as_ref().map_or(0.0, |bias| bias.at(o));
                for (i, &v) in row.iter().enumerate() {
                    sum += v * self.weight.at(o * self.input + i);
                }
                ensure!(sum.is_finite(), "nonfinite dense output");
                *value = sum;
            }
        }
        Ok(out)
    }
}

struct Norm<'a>(Tensor<'a>);
impl<'a> Norm<'a> {
    fn load(tensors: &mut BTreeMap<String, Tensor<'a>>, name: &str) -> Result<Self> {
        Ok(Self(take(tensors, &format!("{name}.weight"), &[H])?))
    }
    fn apply(&self, x: &mut [f64]) -> Result<()> {
        ensure!(x.len() % H == 0, "internal norm shape mismatch");
        for row in x.chunks_exact_mut(H) {
            let mean = row.iter().copied().sum::<f64>() / H as f64;
            let variance = row.iter().map(|&v| (v - mean) * (v - mean)).sum::<f64>() / H as f64;
            let denominator = (variance + EPS).sqrt();
            ensure!(
                denominator.is_finite() && denominator > 0.0,
                "invalid norm variance"
            );
            for (i, value) in row.iter_mut().enumerate() {
                *value = (*value - mean) / denominator * self.0.at(i);
                ensure!(value.is_finite(), "nonfinite normalized value");
            }
        }
        Ok(())
    }
}

struct Layer<'a> {
    attention_norm: Option<Norm<'a>>,
    qkv: Dense<'a>,
    attention_out: Dense<'a>,
    mlp_norm: Norm<'a>,
    mlp_in: Dense<'a>,
    mlp_out: Dense<'a>,
}
struct Projector<'a>(Dense<'a>, Dense<'a>);
impl<'a> Projector<'a> {
    fn load(tensors: &mut BTreeMap<String, Tensor<'a>>, name: &str) -> Result<Self> {
        Ok(Self(
            Dense::load(tensors, &format!("{name}.linear_1"), H, H, true)?,
            Dense::load(tensors, &format!("{name}.linear_2"), H, H, true)?,
        ))
    }
    fn apply(&self, x: &[f64]) -> Result<Vec<f64>> {
        let mut hidden = self.0.apply(x)?;
        for value in &mut hidden {
            *value = gelu(*value)?;
        }
        self.1.apply(&hidden)
    }
}

struct Modern<'a> {
    word: Tensor<'a>,
    embedding_norm: Norm<'a>,
    layers: Vec<Layer<'a>>,
    final_norm: Norm<'a>,
    text: Projector<'a>,
    classes: Projector<'a>,
    scorer: [Dense<'a>; 3],
}
impl<'a> Modern<'a> {
    fn load(mut tensors: BTreeMap<String, Tensor<'a>>) -> Result<Self> {
        let encoder = "model.encoder_model";
        let word = take(
            &mut tensors,
            &format!("{encoder}.embeddings.tok_embeddings.weight"),
            &[50370, H],
        )?;
        let embedding_norm = Norm::load(&mut tensors, &format!("{encoder}.embeddings.norm"))?;
        let final_norm = Norm::load(&mut tensors, &format!("{encoder}.final_norm"))?;
        let mut layers = Vec::new();
        for i in 0..LAYERS {
            let name = format!("{encoder}.layers.{i}");
            layers.push(Layer {
                attention_norm: if i == 0 {
                    None
                } else {
                    Some(Norm::load(&mut tensors, &format!("{name}.attn_norm"))?)
                },
                qkv: Dense::load(&mut tensors, &format!("{name}.attn.Wqkv"), H, 3 * H, false)?,
                attention_out: Dense::load(&mut tensors, &format!("{name}.attn.Wo"), H, H, false)?,
                mlp_norm: Norm::load(&mut tensors, &format!("{name}.mlp_norm"))?,
                mlp_in: Dense::load(&mut tensors, &format!("{name}.mlp.Wi"), H, 2 * FF, false)?,
                mlp_out: Dense::load(&mut tensors, &format!("{name}.mlp.Wo"), FF, H, false)?,
            });
        }
        let text = Projector::load(&mut tensors, "model.text_projector")?;
        let classes = Projector::load(&mut tensors, "model.classes_projector")?;
        let scorer = [
            Dense::load(&mut tensors, "model.scorer.mlp.0", 2 * H, 256, true)?,
            Dense::load(&mut tensors, "model.scorer.mlp.2", 256, 128, true)?,
            Dense::load(&mut tensors, "model.scorer.mlp.4", 128, 1, true)?,
        ];
        // Required even though this graph's scorer never consumes it.
        take(&mut tensors, "model.logit_scale", &[])?;
        ensure!(
            tensors.is_empty(),
            "unsupported tensors: {:?}",
            tensors.keys().collect::<Vec<_>>()
        );
        Ok(Self {
            word,
            embedding_norm,
            layers,
            final_norm,
            text,
            classes,
            scorer,
        })
    }

    fn run(&self, ids: &[usize], markers: &[usize]) -> Result<(Vec<f64>, Vec<Vec<f64>>)> {
        // Recheck the bounded contract even for non-CLI test callers.
        ensure!(validate_ids(ids)? == markers, "label marker mismatch");
        let n = ids.len();
        let mut state = vec![0.0; n * H];
        for (t, &id) in ids.iter().enumerate() {
            for i in 0..H {
                state[t * H + i] = self.word.at(id * H + i);
            }
        }
        self.embedding_norm.apply(&mut state)?;
        let mut trace = vec![state[..8].to_vec()];
        for (index, layer) in self.layers.iter().enumerate() {
            let mut input = state.clone();
            if let Some(norm) = &layer.attention_norm {
                norm.apply(&mut input)?;
            }
            let mut qkv = layer.qkv.apply(&input)?;
            rope(&mut qkv, n)?;
            let context = attention(&qkv, n, index)?;
            let attended = layer.attention_out.apply(&context)?;
            add_residual(&mut state, &attended)?;
            let mut input = state.clone();
            layer.mlp_norm.apply(&mut input)?;
            let input = gated_mlp(&layer.mlp_in.apply(&input)?)?;
            let output = layer.mlp_out.apply(&input)?;
            add_residual(&mut state, &output)?;
            trace.push(state[..8].to_vec());
        }
        self.final_norm.apply(&mut state)?;
        trace.push(state[..8].to_vec());
        let cls = self.text.apply(&state[..H])?;
        let mut marker_states = Vec::with_capacity(markers.len() * H);
        for &marker in markers {
            marker_states.extend_from_slice(&state[marker * H..(marker + 1) * H]);
        }
        let classes = self.classes.apply(&marker_states)?;
        let mut combined = Vec::with_capacity(markers.len() * 2 * H);
        for row in classes.chunks_exact(H) {
            combined.extend_from_slice(&cls);
            combined.extend_from_slice(row);
        }
        let mut hidden = self.scorer[0].apply(&combined)?;
        for value in &mut hidden {
            *value = value.max(0.0);
        }
        let mut hidden = self.scorer[1].apply(&hidden)?;
        for value in &mut hidden {
            *value = value.max(0.0);
        }
        let logits = self.scorer[2].apply(&hidden)?;
        Ok((logits, trace))
    }
}

fn add_residual(state: &mut [f64], branch: &[f64]) -> Result<()> {
    ensure!(
        state.len() == branch.len(),
        "internal residual shape mismatch"
    );
    for (value, &increment) in state.iter_mut().zip(branch) {
        *value += increment;
        ensure!(value.is_finite(), "nonfinite residual");
    }
    Ok(())
}

fn rope(qkv: &mut [f64], n: usize) -> Result<()> {
    ensure!(qkv.len() == n * 3 * H, "internal RoPE shape mismatch");
    for position in 0..n {
        for half in 0..D / 2 {
            let angle = position as f64 / 160000f64.powf((2 * half) as f64 / D as f64);
            let (sine, cosine) = angle.sin_cos();
            for q_or_k in 0..2 {
                for head in 0..HEADS {
                    let a = position * 3 * H + q_or_k * H + head * D + half;
                    let b = a + D / 2;
                    let x = qkv[a];
                    let y = qkv[b];
                    qkv[a] = x * cosine - y * sine;
                    qkv[b] = y * cosine + x * sine;
                    ensure!(
                        qkv[a].is_finite() && qkv[b].is_finite(),
                        "nonfinite RoPE output"
                    );
                }
            }
        }
    }
    Ok(())
}

fn visible(layer: usize, target: usize, source: usize) -> bool {
    layer % 3 == 0 || target.abs_diff(source) <= 64
}

fn attention(qkv: &[f64], n: usize, layer: usize) -> Result<Vec<f64>> {
    ensure!(
        qkv.len() == n * 3 * H && n > 0,
        "internal attention shape mismatch"
    );
    let mut context = vec![0.0; n * H];
    let mut scores = vec![0.0; n];
    for head in 0..HEADS {
        for target in 0..n {
            let mut maximum = f64::NEG_INFINITY;
            for (source, score) in scores.iter_mut().enumerate() {
                *score = f64::NEG_INFINITY;
                if visible(layer, target, source) {
                    let mut dot = 0.0;
                    for i in 0..D {
                        dot += qkv[target * 3 * H + head * D + i]
                            * qkv[source * 3 * H + H + head * D + i];
                    }
                    *score = dot / 8.0;
                    ensure!(score.is_finite(), "nonfinite attention score");
                    maximum = maximum.max(*score);
                }
            }
            let mut total = 0.0;
            for score in &mut scores {
                *score = (*score - maximum).exp();
                total += *score;
            }
            ensure!(
                total.is_finite() && total > 0.0,
                "invalid attention softmax"
            );
            for score in &mut scores {
                *score /= total;
            }
            for i in 0..D {
                let mut sum = 0.0;
                for (source, &probability) in scores.iter().enumerate() {
                    sum += probability * qkv[source * 3 * H + 2 * H + head * D + i];
                }
                ensure!(sum.is_finite(), "nonfinite attention context");
                context[target * H + head * D + i] = sum;
            }
        }
    }
    Ok(context)
}

fn gated_mlp(input: &[f64]) -> Result<Vec<f64>> {
    ensure!(
        input.len() % (2 * FF) == 0,
        "internal gated MLP shape mismatch"
    );
    let mut result = Vec::with_capacity(input.len() / 2);
    for row in input.chunks_exact(2 * FF) {
        for i in 0..FF {
            let value = gelu(row[i])? * row[FF + i];
            ensure!(value.is_finite(), "nonfinite gated MLP output");
            result.push(value);
        }
    }
    Ok(result)
}

fn gelu(x: f64) -> Result<f64> {
    ensure!(x.is_finite(), "nonfinite GELU input");
    let z = x.abs() / std::f64::consts::SQRT_2;
    if z >= 8.0 {
        return Ok(if x >= 0.0 { x } else { 0.0 });
    }
    // erf(z)=(2/sqrt(pi))*exp(-z*z)*sum[2^n*z^(2n+1)/(1*3*...*(2n+1))].
    // Nonnegative terms avoid alternating-series cancellation. Compensate the
    // summation and stop only in the decreasing tail.
    let mut term = z;
    let mut sum = z;
    let mut compensation = 0.0;
    let mut converged = z == 0.0;
    for n in 1..=512 {
        term *= 2.0 * z * z / (2 * n + 1) as f64;
        let adjusted = term - compensation;
        let next = sum + adjusted;
        compensation = (next - sum) - adjusted;
        sum = next;
        if term <= sum * f64::EPSILON * 0.25 && (2 * n + 3) as f64 > 2.0 * z * z {
            converged = true;
            break;
        }
    }
    ensure!(converged, "erf series failed to converge");
    let erf_abs = (2.0 / std::f64::consts::PI.sqrt()) * (-z * z).exp() * sum;
    ensure!(
        erf_abs.is_finite() && erf_abs <= 1.0 + 1e-12,
        "invalid erf result"
    );
    let erf = erf_abs.clamp(0.0, 1.0).copysign(x);
    let out = 0.5 * x * (1.0 + erf);
    ensure!(out.is_finite(), "nonfinite GELU output");
    Ok(out)
}

fn validate_ids(ids: &[usize]) -> Result<Vec<usize>> {
    ensure!(
        (6..=128).contains(&ids.len()),
        "token count must be 6..=128"
    );
    ensure!(
        ids[0] == 50281 && ids[ids.len() - 1] == 50282,
        "CLS/SEP required"
    );
    let mut markers = Vec::new();
    let mut cursor = 1;
    while ids[cursor] == 50368 {
        ensure!(markers.len() < 25, "class count limit");
        markers.push(cursor);
        cursor += 1;
        let begin = cursor;
        while cursor < ids.len() - 1 && ids[cursor] <= 50279 {
            cursor += 1;
        }
        ensure!(cursor > begin, "empty class span");
    }
    ensure!(
        !markers.is_empty() && ids[cursor] == 50369,
        "class/text separator required"
    );
    cursor += 1;
    ensure!(cursor < ids.len() - 1, "empty text span");
    ensure!(
        ids[cursor..ids.len() - 1].iter().all(|&id| id <= 50279),
        "invalid text token"
    );
    Ok(markers)
}

fn parse_ids(text: &str) -> Result<(Vec<usize>, Vec<usize>)> {
    ensure!(text.len() <= 1024, "token argument size limit");
    let mut ids = Vec::new();
    for token in text.split(',') {
        ensure!(
            !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()),
            "invalid token ID"
        );
        ids.push(token.parse::<usize>().context("token ID overflow")?);
        ensure!(ids.len() <= 128, "token count limit");
    }
    let markers = validate_ids(&ids)?;
    Ok((ids, markers))
}

fn estimated_macs(tokens: usize, classes: usize) -> u64 {
    let n = tokens as u64;
    let c = classes as u64;
    let h = H as u64;
    let f = FF as u64;
    // Upper-bound all attention as global, plus both projectors and scorer.
    LAYERS as u64 * (n * (4 * h * h + 3 * h * f) + 2 * n * n * h)
        + 2 * h * h * (1 + c)
        + c * (2 * h * 256 + 256 * 128 + 128)
}

fn quantize(value: f64) -> Result<i64> {
    ensure!(
        value.is_finite() && value.abs() <= 1e6,
        "output out of range"
    );
    Ok((value * 1e7).round() as i64)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(
        args.len() == 4,
        "usage: modern_reference WEIGHTS LOWERCASE_SHA256 TOKEN_IDS_COMMA_SEPARATED"
    );
    let expected = args[2].to_str().context("SHA-256 must be ASCII")?;
    ensure!(
        expected.len() == 64
            && expected
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "invalid lowercase SHA-256"
    );
    let (ids, markers) = parse_ids(args[3].to_str().context("token IDs must be ASCII")?)?;
    let macs = estimated_macs(ids.len(), markers.len());
    ensure!(macs <= MAX_MACS, "scalar operation budget exceeded");
    let preparation = Instant::now();
    let path = Path::new(&args[1]);
    ensure!(
        !std::fs::symlink_metadata(path)?.file_type().is_symlink(),
        "model path is a symlink"
    );
    let mut file = File::open(path).context("open model file")?;
    let metadata = file.metadata().context("model metadata")?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_FILE as u64,
        "model must be a regular file <=192 MiB"
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    (&mut file)
        .take((MAX_FILE + 1) as u64)
        .read_to_end(&mut bytes)
        .context("read model file")?;
    ensure!(
        bytes.len() <= MAX_FILE && bytes.len() as u64 == metadata.len(),
        "model size changed or exceeds limit"
    );
    let actual = format!("{:x}", Sha256::digest(&bytes));
    ensure!(actual == expected, "model SHA-256 mismatch");
    let model = Modern::load(parse_file(&bytes)?)?;
    let preparation_us = preparation.elapsed().as_micros();
    let execution = Instant::now();
    let (logits, trace) = model.run(&ids, &markers)?;
    let execution_us = execution.elapsed().as_micros();
    let logits_e7 = logits
        .iter()
        .copied()
        .map(quantize)
        .collect::<Result<Vec<_>>>()?;
    let trace_e7 = trace
        .iter()
        .map(|row| {
            row.iter()
                .copied()
                .map(quantize)
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    println!(
        "{}",
        serde_json::to_string(&json!({
            "schema":"modern-scalar-reference1",
            "sha256":actual,
            "tokens":ids.len(),
            "classes":markers.len(),
            "hidden":H,
            "heads":HEADS,
            "layers":LAYERS,
            "layer_norm_epsilon":EPS,
            "gelu":"erf-defined-f64-positive-series",
            "estimated_multiply_accumulates":macs,
            "logits_e7":logits_e7,
            "trace_e7":trace_e7,
            "preparation_us":u64::try_from(preparation_us).context("preparation timer overflow")?,
            "execution_us":u64::try_from(execution_us).context("execution timer overflow")?
        }))?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(header: Value, data: &[u8]) -> Vec<u8> {
        let header = serde_json::to_vec(&header).unwrap();
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(data);
        bytes
    }

    #[test]
    fn bounded_input_grammar() {
        let (_, markers) = parse_ids("50281,50368,0,50368,42,43,50369,1,2,50282").unwrap();
        assert_eq!(markers, [1, 3]);
        for text in [
            "50281,50368,50369,2,3,50282", // empty label
            "50281,50368,1,50369,50282",   // empty text
            "50281,50368,1,50369,50280,50282",
            "50281,50368,1,50369,50368,50282",
            "50281,1,2,50369,3,50282",
            "50281,50368,1,50369,2,50282,",
            "50281,50368,1,50369,-2,50282",
        ] {
            assert!(parse_ids(text).is_err(), "{text}");
        }
        assert_eq!(parse_ids("50281,50368,1,50369,2,50282").unwrap().1, [1]);
        let mut ids = vec![50281];
        for _ in 0..25 {
            ids.extend_from_slice(&[50368, 0]);
        }
        ids.extend_from_slice(&[50369, 0, 50282]);
        assert_eq!(validate_ids(&ids).unwrap().len(), 25);
        ids.splice(1..1, [50368, 0]);
        assert!(validate_ids(&ids).is_err());
        let mut ids = vec![50281, 50368, 0, 50369];
        ids.resize(127, 0);
        ids.push(50282);
        assert!(validate_ids(&ids).is_ok());
        ids.insert(4, 0);
        assert!(validate_ids(&ids).is_err());
        assert!(estimated_macs(128, 25) <= MAX_MACS);
    }

    #[test]
    fn loader_scalar_coverage_and_metadata() {
        let header = json!({"__metadata__":{"format":"pt"}, "model.logit_scale":{"dtype":"F32", "shape":[], "data_offsets":[0,4]}});
        let bytes = file(header.clone(), &1f32.to_le_bytes());
        let mut tensors = parse_file(&bytes).unwrap();
        assert_eq!(
            take(&mut tensors, "model.logit_scale", &[]).unwrap().at(0),
            1.0
        );
        assert!(tensors.is_empty());
        assert!(Modern::load(parse_file(&bytes).unwrap()).is_err());
        for bad in [
            json!({"x":{"dtype":"F32", "shape":[], "data_offsets":[0,4]}}),
            json!({"model.logit_scale":{"dtype":"F32", "shape":[], "data_offsets":[4,8]}}),
            json!({"model.logit_scale":{"dtype":"F32", "shape":[], "data_offsets":[0,4]}, "x":{"dtype":"F32", "shape":[1], "data_offsets":[0,4]}}),
            json!({"__metadata__":{"format":"np"}, "model.logit_scale":{"dtype":"F32", "shape":[], "data_offsets":[0,4]}}),
            json!({"model.logit_scale":{"dtype":"I64", "shape":[], "data_offsets":[0,8]}}),
        ] {
            assert!(parse_file(&file(bad, &[0; 8])).is_err());
        }
        assert!(parse_file(&file(header.clone(), &f32::NAN.to_le_bytes())).is_err());
        assert!(parse_file(&file(header, &1000001f32.to_le_bytes())).is_err());
        assert!(serde_json::from_str::<UniqueJson>(r#"{"a":{"b":1,"b":2}}"#).is_err());
        assert!(parse_file(&[0; 16]).is_err());
    }

    #[test]
    fn scalar_math_orientation_norm_and_gates() {
        for (x, expected) in [
            (-1., -0.15865525393145707),
            (0., 0.),
            (1., 0.8413447460685429),
            (3., 2.99595030590511),
            (12., 12.),
        ] {
            assert!((gelu(x).unwrap() - expected).abs() < 1e-14);
        }
        assert!(gelu(f64::NAN).is_err());
        assert!(quantize(f64::INFINITY).is_err());
        assert_eq!(quantize(-0.25).unwrap(), -2500000);
        let weights = [1f32, 2., 3., 4., 5., 6.]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>();
        let bias = [7f32, 8.]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>();
        let dense = Dense {
            weight: Tensor {
                shape: vec![2, 3],
                bytes: &weights,
            },
            bias: Some(Tensor {
                shape: vec![2],
                bytes: &bias,
            }),
            input: 3,
            output: 2,
        };
        assert_eq!(dense.apply(&[2., 3., 4.]).unwrap(), [27., 55.]);
        let gains = [1f32; H]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>();
        let norm = Norm(Tensor {
            shape: vec![H],
            bytes: &gains,
        });
        let mut row = vec![3.; H];
        norm.apply(&mut row).unwrap();
        assert!(row.iter().all(|&x| x == 0.));
        let mut row = vec![1.; H];
        row[..H / 2].fill(-1.);
        norm.apply(&mut row).unwrap();
        assert!((row[0] + 1. / (1. + EPS).sqrt()).abs() < 1e-15);
        let mut input = vec![1.; 2 * FF];
        input[FF..].fill(2.);
        let result = gated_mlp(&input).unwrap();
        assert!(
            result
                .iter()
                .all(|&x| (x - 1.6826894921370858).abs() < 1e-14)
        );
    }

    #[test]
    fn rotary_split_halves_and_local_attention_boundary() {
        let mut qkv = vec![0.; 2 * 3 * H];
        qkv[0] = 2.;
        qkv[3 * H] = 1.;
        qkv[3 * H + H] = 3.;
        qkv[3 * H + 2 * H] = 5.;
        rope(&mut qkv, 2).unwrap();
        assert_eq!(qkv[0], 2.);
        assert!((qkv[3 * H] - 1f64.cos()).abs() < 1e-15);
        assert!((qkv[3 * H + D / 2] - 1f64.sin()).abs() < 1e-15);
        assert!((qkv[3 * H + H] - 3. * 1f64.cos()).abs() < 1e-15);
        assert_eq!(qkv[3 * H + 2 * H], 5.);
        assert!(visible(1, 0, 64));
        assert!(!visible(1, 0, 65));
        assert!(visible(1, 65, 1));
        assert!(!visible(2, 65, 0));
        for layer in [0, 3, 6, 9] {
            assert!(visible(layer, 0, 127));
        }
        // Q=K=0: uniform visible attention. A value only at source65 must
        // contribute globally and be excluded locally from target0.
        let n = 66;
        let mut qkv = vec![0.; n * 3 * H];
        qkv[65 * 3 * H + 2 * H] = 66.;
        assert!((attention(&qkv, n, 0).unwrap()[0] - 1.).abs() < 1e-15);
        assert_eq!(attention(&qkv, n, 1).unwrap()[0], 0.);
    }
}

#[cfg(test)]
pub fn compare_input(bytes: &[u8], ids: &[usize]) -> Result<(Vec<f64>, Vec<Vec<f64>>)> {
    let markers = validate_ids(ids)?;
    ensure!(
        estimated_macs(ids.len(), markers.len()) <= MAX_MACS,
        "scalar operation budget exceeded"
    );
    Modern::load(parse_file(bytes)?)?.run(ids, &markers)
}
