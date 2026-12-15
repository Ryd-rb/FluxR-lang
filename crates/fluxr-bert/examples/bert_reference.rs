//! Independent, deliberately scalar f64 numerical control for post-norm BERT.
//!
//! Interface: bert_reference FILE LOWERCASE_SHA256 HEADS ID,ID,...
//! FILE is one local regular safetensors file, at most 192 MiB. No model code,
//! configuration, tokenizer, network access, subprocess or runtime is loaded.
//! IDs include caller-supplied CLS/SEP; all 1..=64 positions are visible in
//! bidirectional attention, segment zero, and absolute positions start at zero.
//! Only unprefixed BERT F32 weights, optional pooler weights (not executed), and
//! optional sequential I64 embeddings.position_ids are accepted. Geometry comes
//! from shapes; HEADS is explicit because weights alone do not identify it.
//!
//! Every matrix product, normalization, attention probability and reduction is
//! scalar f64 in explicit loop order, without BLAS, SIMD APIs or f32 arithmetic.
//! GELU uses x*(1+erf(x/sqrt(2)))/2, NOT the tanh approximation. erf is evaluated
//! with an independently derived positive convergent series and compensated
//! summation. This is floating-point evaluation of the erf-defined GELU, not an
//! exact-real oracle: rounding, exp/sqrt and cancellation remain. At |x/sqrt(2)|
//! >= 8, erf saturates to +/-1; the omitted erfc is < 1.2e-29. No cross-platform
//! bitwise claim is made. LayerNorm epsilon is fixed to 1e-12, population variance.
//!
//! One JSON object on stdout gives the complete arithmetic-mean/L2 embedding,
//! the first token's first min(8, hidden_size) coordinates after embedding norm
//! and every encoder output norm, plus preparation and execution microseconds.
//! Preparation includes read, SHA-256, structural/numerical checks and geometry;
//! execution includes trace collection and final pooling, but excludes JSON I/O.
//! This is a trusted reference program, not hostile-code isolation or a tokenizer.

use anyhow::{Context, Result, bail, ensure};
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
const MAX_TENSORS: usize = 512;
const MAX_MACS: u64 = 2_000_000_000;
const EPS: f64 = 1e-12;

// Preserve the familiar JSON representation while rejecting duplicate keys at
// every nesting level. A pinned digest does not justify ambiguous parsing.
struct UniqueJson(Value);

impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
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
    // Keep the bounded file once rather than materializing an f64 weight copy.
    // Each original f32 is promoted exactly to f64 when read in a scalar product.
    bytes: &'a [u8],
    dtype: &'a str,
}

impl Tensor<'_> {
    #[inline]
    fn at(&self, i: usize) -> f64 {
        let p = i * 4;
        f32::from_le_bytes(self.bytes[p..p + 4].try_into().unwrap()) as f64
    }
}

fn integer(value: &Value, label: &str) -> Result<usize> {
    let n = value.as_u64().with_context(|| format!("invalid {label}"))?;
    usize::try_from(n).with_context(|| format!("oversized {label}"))
}

fn parse_file(bytes: &[u8]) -> Result<BTreeMap<String, Tensor<'_>>> {
    ensure!(bytes.len() >= 10, "truncated safetensors file");
    let header_len = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let header_len = usize::try_from(header_len).context("oversized header")?;
    ensure!((2..=MAX_HEADER).contains(&header_len), "header size limit");
    let data_start = 8usize.checked_add(header_len).context("header overflow")?;
    ensure!(data_start <= bytes.len(), "truncated header");
    ensure!(bytes[8] == b'{', "header must start with an object");
    let UniqueJson(header) =
        serde_json::from_slice(&bytes[8..data_start]).context("invalid safetensors header")?;
    let header = header.as_object().context("header is not an object")?;
    ensure!(header.len() <= MAX_TENSORS + 1, "tensor count limit");
    let data = &bytes[data_start..];
    let mut tensors = BTreeMap::new();
    let mut spans = Vec::new();
    for (name, spec) in header {
        if name == "__metadata__" {
            let metadata = spec.as_object().context("metadata must be an object")?;
            ensure!(
                metadata.values().all(Value::is_string),
                "metadata values must be strings"
            );
            continue;
        }
        ensure!(name.len() <= 160 && name.is_ascii(), "invalid tensor name");
        let spec = spec
            .as_object()
            .context("tensor specification must be an object")?;
        ensure!(
            spec.len() == 3,
            "tensor requires exactly dtype, shape, data_offsets"
        );
        let dtype = spec
            .get("dtype")
            .and_then(Value::as_str)
            .context("missing dtype")?;
        // dtype must not borrow the temporary parsed header.
        let dtype = match dtype {
            "F32" => "F32",
            "I64" if name == "embeddings.position_ids" => "I64",
            _ => bail!("unsupported dtype for {name}"),
        };
        let shape_json = spec
            .get("shape")
            .and_then(Value::as_array)
            .context("missing shape")?;
        ensure!(
            (1..=2).contains(&shape_json.len()),
            "only rank one/two tensors are supported"
        );
        let mut shape = Vec::new();
        let mut elements = 1usize;
        for dim in shape_json {
            let dim = integer(dim, "dimension")?;
            ensure!(dim > 0 && dim <= 131_072, "dimension limit");
            elements = elements
                .checked_mul(dim)
                .context("element count overflow")?;
            shape.push(dim);
        }
        let offsets = spec
            .get("data_offsets")
            .and_then(Value::as_array)
            .context("missing offsets")?;
        ensure!(offsets.len() == 2, "invalid offsets");
        let begin = integer(&offsets[0], "offset")?;
        let end = integer(&offsets[1], "offset")?;
        let width = if dtype == "F32" { 4 } else { 8 };
        let length = elements
            .checked_mul(width)
            .context("tensor length overflow")?;
        ensure!(
            begin <= end && end <= data.len(),
            "out-of-bounds tensor {name}"
        );
        ensure!(
            begin % width == 0 && end - begin == length,
            "tensor layout mismatch for {name}"
        );
        let tensor_bytes = &data[begin..end];
        spans.push((begin, end));
        tensors.insert(
            name.clone(),
            Tensor {
                shape,
                bytes: tensor_bytes,
                dtype,
            },
        );
    }
    spans.sort_unstable();
    let mut cursor = 0;
    for (begin, end) in spans {
        ensure!(begin == cursor, "overlap or hole in safetensors data");
        cursor = end;
    }
    ensure!(cursor == data.len(), "unclaimed safetensors data");
    ensure!(tensors.len() <= MAX_TENSORS, "tensor count limit");
    // Validate coverage before touching values, even for overlapping input.
    for (name, t) in &tensors {
        if t.dtype == "F32" {
            for value in t.bytes.chunks_exact(4) {
                let x = f32::from_le_bytes(value.try_into().unwrap());
                ensure!(x.is_finite(), "nonfinite weight in {name}");
                ensure!(x.abs() <= 1e6, "weight magnitude limit in {name}");
            }
        }
    }
    Ok(tensors)
}

fn take<'a>(
    tensors: &mut BTreeMap<String, Tensor<'a>>,
    key: &str,
    shape: &[usize],
) -> Result<Tensor<'a>> {
    let tensor = tensors
        .remove(key)
        .with_context(|| format!("missing {key}"))?;
    ensure!(
        tensor.dtype == "F32" && tensor.shape == shape,
        "shape/dtype mismatch for {key}"
    );
    Ok(tensor)
}

struct Dense<'a> {
    weight: Tensor<'a>,
    bias: Tensor<'a>,
    input: usize,
    output: usize,
}

impl<'a> Dense<'a> {
    fn load(
        tensors: &mut BTreeMap<String, Tensor<'a>>,
        key: &str,
        input: usize,
        output: usize,
    ) -> Result<Self> {
        Ok(Self {
            weight: take(tensors, &format!("{key}.weight"), &[output, input])?,
            bias: take(tensors, &format!("{key}.bias"), &[output])?,
            input,
            output,
        })
    }

    fn apply(&self, x: &[f64]) -> Result<Vec<f64>> {
        ensure!(x.len() % self.input == 0, "internal dense shape mismatch");
        let tokens = x.len() / self.input;
        let mut out = vec![0.0; tokens * self.output];
        for t in 0..tokens {
            for o in 0..self.output {
                let mut sum = self.bias.at(o);
                for i in 0..self.input {
                    sum += x[t * self.input + i] * self.weight.at(o * self.input + i);
                }
                ensure!(sum.is_finite(), "nonfinite dense output");
                out[t * self.output + o] = sum;
            }
        }
        Ok(out)
    }
}

struct Norm<'a> {
    weight: Tensor<'a>,
    bias: Tensor<'a>,
}

impl<'a> Norm<'a> {
    fn load(tensors: &mut BTreeMap<String, Tensor<'a>>, key: &str, hidden: usize) -> Result<Self> {
        Ok(Self {
            weight: take(tensors, &format!("{key}.weight"), &[hidden])?,
            bias: take(tensors, &format!("{key}.bias"), &[hidden])?,
        })
    }

    fn apply(&self, x: &mut [f64], hidden: usize) -> Result<()> {
        for row in x.chunks_exact_mut(hidden) {
            let mean = row.iter().copied().sum::<f64>() / hidden as f64;
            let variance =
                row.iter().map(|&v| (v - mean) * (v - mean)).sum::<f64>() / hidden as f64;
            let denominator = (variance + EPS).sqrt();
            ensure!(
                denominator.is_finite() && denominator > 0.0,
                "invalid layer variance"
            );
            for (i, value) in row.iter_mut().enumerate() {
                *value = ((*value - mean) / denominator) * self.weight.at(i) + self.bias.at(i);
                ensure!(value.is_finite(), "nonfinite normalized value");
            }
        }
        Ok(())
    }
}

struct Layer<'a> {
    query: Dense<'a>,
    key: Dense<'a>,
    value: Dense<'a>,
    attention_output: Dense<'a>,
    attention_norm: Norm<'a>,
    intermediate: Dense<'a>,
    output: Dense<'a>,
    output_norm: Norm<'a>,
}

struct Bert<'a> {
    word: Tensor<'a>,
    position: Tensor<'a>,
    segment: Tensor<'a>,
    norm: Norm<'a>,
    layers: Vec<Layer<'a>>,
    hidden: usize,
    heads: usize,
    estimated_macs: u64,
}

impl<'a> Bert<'a> {
    fn load(
        mut tensors: BTreeMap<String, Tensor<'a>>,
        heads: usize,
        ids: &[usize],
    ) -> Result<Self> {
        let word_shape = tensors
            .get("embeddings.word_embeddings.weight")
            .context("missing word embeddings")?
            .shape
            .clone();
        ensure!(word_shape.len() == 2, "word embedding rank");
        let vocab = word_shape[0];
        let hidden = word_shape[1];
        ensure!((1..=1024).contains(&hidden), "hidden dimension limit");
        ensure!(
            heads > 0 && heads <= 64 && hidden % heads == 0,
            "invalid attention head count"
        );
        ensure!(
            ids.iter().all(|&id| id < vocab),
            "input token outside vocabulary"
        );
        let position_shape = tensors
            .get("embeddings.position_embeddings.weight")
            .context("missing position embeddings")?
            .shape
            .clone();
        ensure!(
            position_shape.len() == 2 && position_shape[1] == hidden,
            "position shape mismatch"
        );
        let positions = position_shape[0];
        ensure!(
            positions <= 4096 && ids.len() <= positions,
            "position limit"
        );
        let segment_shape = tensors
            .get("embeddings.token_type_embeddings.weight")
            .context("missing segment embeddings")?
            .shape
            .clone();
        ensure!(
            segment_shape.len() == 2 && segment_shape[1] == hidden && segment_shape[0] <= 16,
            "segment shape mismatch"
        );
        let word = take(
            &mut tensors,
            "embeddings.word_embeddings.weight",
            &word_shape,
        )?;
        let position = take(
            &mut tensors,
            "embeddings.position_embeddings.weight",
            &position_shape,
        )?;
        let segment = take(
            &mut tensors,
            "embeddings.token_type_embeddings.weight",
            &segment_shape,
        )?;
        let norm = Norm::load(&mut tensors, "embeddings.LayerNorm", hidden)?;
        if let Some(position_ids) = tensors.remove("embeddings.position_ids") {
            ensure!(
                position_ids.dtype == "I64" && position_ids.shape == [1, positions],
                "position_ids must have shape [1, max_position_embeddings]"
            );
            for (i, bytes) in position_ids.bytes.chunks_exact(8).enumerate() {
                ensure!(
                    i64::from_le_bytes(bytes.try_into().unwrap()) == i as i64,
                    "position_ids must be sequential from zero"
                );
            }
        }
        let mut layers = Vec::new();
        let mut estimated_macs = 0u64;
        while tensors.contains_key(&format!(
            "encoder.layer.{}.attention.self.query.weight",
            layers.len()
        )) {
            ensure!(layers.len() < 24, "encoder layer limit");
            let prefix = format!("encoder.layer.{}", layers.len());
            let shape = tensors
                .get(&format!("{prefix}.intermediate.dense.weight"))
                .context("missing intermediate weight")?
                .shape
                .clone();
            ensure!(
                shape.len() == 2 && shape[1] == hidden && (1..=4096).contains(&shape[0]),
                "intermediate dimension limit"
            );
            let intermediate = shape[0];
            layers.push(Layer {
                query: Dense::load(
                    &mut tensors,
                    &format!("{prefix}.attention.self.query"),
                    hidden,
                    hidden,
                )?,
                key: Dense::load(
                    &mut tensors,
                    &format!("{prefix}.attention.self.key"),
                    hidden,
                    hidden,
                )?,
                value: Dense::load(
                    &mut tensors,
                    &format!("{prefix}.attention.self.value"),
                    hidden,
                    hidden,
                )?,
                attention_output: Dense::load(
                    &mut tensors,
                    &format!("{prefix}.attention.output.dense"),
                    hidden,
                    hidden,
                )?,
                attention_norm: Norm::load(
                    &mut tensors,
                    &format!("{prefix}.attention.output.LayerNorm"),
                    hidden,
                )?,
                intermediate: Dense::load(
                    &mut tensors,
                    &format!("{prefix}.intermediate.dense"),
                    hidden,
                    intermediate,
                )?,
                output: Dense::load(
                    &mut tensors,
                    &format!("{prefix}.output.dense"),
                    intermediate,
                    hidden,
                )?,
                output_norm: Norm::load(
                    &mut tensors,
                    &format!("{prefix}.output.LayerNorm"),
                    hidden,
                )?,
            });
            let n = ids.len() as u64;
            let h = hidden as u64;
            let f = intermediate as u64;
            // Four hidden projections, two feed-forward projections, QK and AV.
            estimated_macs += n * (4 * h * h + 2 * h * f) + 2 * n * n * h;
            ensure!(
                estimated_macs <= MAX_MACS,
                "scalar operation budget exceeded"
            );
        }
        ensure!(!layers.is_empty(), "at least one encoder layer is required");
        if tensors.contains_key("pooler.dense.weight") || tensors.contains_key("pooler.dense.bias")
        {
            take(&mut tensors, "pooler.dense.weight", &[hidden, hidden])?;
            take(&mut tensors, "pooler.dense.bias", &[hidden])?;
        }
        ensure!(
            tensors.is_empty(),
            "unsupported or noncontiguous tensors: {:?}",
            tensors.keys().collect::<Vec<_>>()
        );
        Ok(Self {
            word,
            position,
            segment,
            norm,
            layers,
            hidden,
            heads,
            estimated_macs,
        })
    }

    fn run(&self, ids: &[usize]) -> Result<(Vec<f64>, Vec<Value>)> {
        let h = self.hidden;
        let n = ids.len();
        let mut state = vec![0.0; n * h];
        for (t, &id) in ids.iter().enumerate() {
            for i in 0..h {
                state[t * h + i] =
                    self.word.at(id * h + i) + self.position.at(t * h + i) + self.segment.at(i);
            }
        }
        self.norm.apply(&mut state, h)?;
        let mut trace = vec![json!({"stage":"embeddings.LayerNorm", "values":&state[..h.min(8)]})];
        for (index, layer) in self.layers.iter().enumerate() {
            let q = layer.query.apply(&state)?;
            let k = layer.key.apply(&state)?;
            let v = layer.value.apply(&state)?;
            let mut context = vec![0.0; n * h];
            let head_size = h / self.heads;
            let scale = (head_size as f64).sqrt();
            let mut scores = vec![0.0; n];
            for head in 0..self.heads {
                let base = head * head_size;
                for target in 0..n {
                    for source in 0..n {
                        let mut dot = 0.0;
                        for i in 0..head_size {
                            dot += q[target * h + base + i] * k[source * h + base + i];
                        }
                        scores[source] = dot / scale;
                    }
                    let maximum = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    let mut sum = 0.0;
                    for score in &mut scores {
                        *score = (*score - maximum).exp();
                        sum += *score;
                    }
                    ensure!(sum.is_finite() && sum > 0.0, "invalid attention softmax");
                    for score in &mut scores {
                        *score /= sum;
                    }
                    for i in 0..head_size {
                        let mut sum = 0.0;
                        for source in 0..n {
                            sum += scores[source] * v[source * h + base + i];
                        }
                        ensure!(sum.is_finite(), "nonfinite attention context");
                        context[target * h + base + i] = sum;
                    }
                }
            }
            let mut attended = layer.attention_output.apply(&context)?;
            for (value, residual) in attended.iter_mut().zip(&state) {
                *value += residual;
            }
            layer.attention_norm.apply(&mut attended, h)?;
            let mut feed_forward = layer.intermediate.apply(&attended)?;
            for value in &mut feed_forward {
                *value = gelu(*value)?;
            }
            let mut output = layer.output.apply(&feed_forward)?;
            for (value, residual) in output.iter_mut().zip(&attended) {
                *value += residual;
            }
            layer.output_norm.apply(&mut output, h)?;
            trace.push(json!({"stage":format!("encoder.layer.{index}.output.LayerNorm"), "values":&output[..h.min(8)]}));
            state = output;
        }
        let mut pooled = vec![0.0; h];
        for t in 0..n {
            for i in 0..h {
                pooled[i] += state[t * h + i];
            }
        }
        for value in &mut pooled {
            *value /= n as f64;
        }
        let norm = pooled.iter().map(|v| v * v).sum::<f64>().sqrt();
        ensure!(
            norm.is_finite() && norm > 1e-12,
            "zero or invalid pooled norm"
        );
        for value in &mut pooled {
            *value /= norm;
            ensure!(value.is_finite(), "nonfinite embedding");
        }
        Ok((pooled, trace))
    }
}

fn gelu(x: f64) -> Result<f64> {
    ensure!(x.is_finite(), "nonfinite GELU input");
    let z = x.abs() / std::f64::consts::SQRT_2;
    if z >= 8.0 {
        return Ok(if x >= 0.0 { x } else { 0.0 });
    }
    // erf(z) = (2/sqrt(pi))*exp(-z*z)*sum_{n>=0}
    //          [2^n*z^(2n+1)/(1*3*...*(2n+1))].
    // All terms are nonnegative, avoiding the alternating Taylor series'
    // cancellation at moderately large z. Stop only in the decreasing tail.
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

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(
        args.len() == 5,
        "usage: bert_reference FILE LOWERCASE_SHA256 HEADS ID,ID,..."
    );
    let expected = args[2].to_str().context("SHA-256 must be ASCII")?;
    ensure!(
        expected.len() == 64
            && expected
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "SHA-256 must be 64 lowercase hexadecimal characters"
    );
    let head_text = args[3].to_str().context("head count must be ASCII")?;
    ensure!(
        !head_text.is_empty()
            && head_text.len() <= 2
            && head_text.bytes().all(|b| b.is_ascii_digit()),
        "invalid head count"
    );
    let heads: usize = head_text.parse().context("invalid head count")?;
    let id_text = args[4].to_str().context("token IDs must be ASCII")?;
    ensure!(id_text.len() <= 512, "token argument size limit");
    let mut ids = Vec::new();
    for id in id_text.split(',') {
        ensure!(
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()),
            "invalid token ID"
        );
        ids.push(id.parse::<usize>().context("token ID overflow")?);
    }
    ensure!((1..=64).contains(&ids.len()), "token count must be 1..=64");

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
    let model = Bert::load(parse_file(&bytes)?, heads, &ids)?;
    let preparation_us = preparation.elapsed().as_micros();
    let execution = Instant::now();
    let (embedding, trace) = model.run(&ids)?;
    let execution_us = execution.elapsed().as_micros();
    let quantize = |v: f64| -> Result<i64> {
        ensure!(v.abs() <= 1e6, "trace out of range");
        Ok((v * 1e9).round() as i64)
    };
    let embedding_e9 = embedding
        .iter()
        .copied()
        .map(quantize)
        .collect::<Result<Vec<_>>>()?;
    let trace_e9 = trace
        .iter()
        .map(|stage| {
            stage["values"]
                .as_array()
                .context("missing trace")?
                .iter()
                .map(|x| quantize(x.as_f64().context("trace value")?))
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    println!(
        "{}",
        serde_json::to_string(&json!({
            "schema":"bert-scalar-reference1",
            "sha256":actual,
            "tokens":ids.len(),
            "hidden":model.hidden,
            "heads":model.heads,
            "layers":model.layers.len(),
            "layer_norm_epsilon":EPS,
            "gelu":"erf-defined-f64-positive-series",
            "estimated_multiply_accumulates":model.estimated_macs,
            "preparation_us":u64::try_from(preparation_us).context("preparation timer overflow")?,
            "execution_us":u64::try_from(execution_us).context("execution timer overflow")?,
            "embedding":embedding,
            "embedding_e9":embedding_e9,
            "trace_e9":trace_e9,
            "first_token_trace":trace
        }))?
    );
    Ok(())
}

#[test]
fn scalar_control_checks() {
    for (x, y) in [
        (-1., -0.15865525393145707),
        (0., 0.),
        (1., 0.8413447460685429),
        (3., 2.99595030590511),
        (12., 12.),
    ] {
        assert!((gelu(x).unwrap() - y).abs() < 1e-14);
    }
    assert!(gelu(f64::NAN).is_err());
    assert!(serde_json::from_str::<UniqueJson>(r#"{"a":{"b":1,"b":2}}"#).is_err());
    assert!(parse_file(&[0; 16]).is_err());
}

#[cfg(test)]
pub fn compare_input(bytes: &[u8], heads: usize, ids: &[usize]) -> Result<(Vec<f64>, Vec<Value>)> {
    Bert::load(parse_file(bytes)?, heads, ids)?.run(ids)
}
