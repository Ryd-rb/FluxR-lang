//! Strict unprefixed BERT F32 safetensors subset. No graph deserialization.
use anyhow::{Context, Result, ensure};
use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::io::Read;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tensor {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [usize; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    format: String,
}

struct Header(BTreeMap<String, Tensor>);
// Serde's derived struct decoder also accepts positional arrays. Directory
// entries must be objects, with explicit field names and no duplicate fields.
struct Object<T>(T);
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct MapOnly<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for MapOnly<T> {
            type Value = Object<T>;
            fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
                out.write_str("object")
            }
            fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(MapOnly(std::marker::PhantomData))
    }
}
struct Directory;
impl<'de> Visitor<'de> for Directory {
    type Value = Header;
    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("safetensors directory")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut entries: M) -> Result<Header, M::Error> {
        let mut tensors = BTreeMap::new();
        let mut meta = false;
        while let Some(key) = entries.next_key::<String>()? {
            if key == "__metadata__" {
                if meta || entries.next_value::<Object<Metadata>>()?.0.format != "pt" {
                    return Err(M::Error::custom("metadata"));
                }
                meta = true;
            } else if key.len() > 128
                || tensors.len() >= 200
                || tensors
                    .insert(key, entries.next_value::<Object<Tensor>>()?.0)
                    .is_some()
            {
                return Err(M::Error::custom("duplicate or excessive tensor"));
            }
        }
        Ok(Header(tensors))
    }
}
impl<'de> Deserialize<'de> for Header {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_map(Directory)
    }
}

pub struct Model {
    pub w: usize,
    pub heads: usize,
    pub layers: usize,
    pub ff: usize,
    pub positions: usize,
    pub weights: BTreeMap<String, Vec<f32>>,
}

pub(super) fn pair(shapes: &mut BTreeMap<String, Vec<usize>>, prefix: &str, dims: &[usize]) {
    shapes.insert(format!("{prefix}.weight"), dims.to_vec());
    shapes.insert(format!("{prefix}.bias"), vec![dims[0]]);
}

impl Header {
    fn read(mut file: impl Read) -> Result<Self> {
        let mut prefix = [0; 8];
        file.read_exact(&mut prefix)?;
        let len = u64::from_le_bytes(prefix);
        ensure!((2..=65536).contains(&len) && len % 8 == 0, "header size");
        let mut raw = vec![0; len as usize];
        file.read_exact(&mut raw)?;
        ensure!(raw[0] == b'{', "header start");
        Ok(serde_json::from_slice(&raw)?)
    }
}
impl Model {
    pub fn load(mut file: impl Read, vocab: usize, heads: usize, layers: usize) -> Result<Self> {
        ensure!(
            (1..=12).contains(&layers) && (1..=32).contains(&heads) && (3..=65536).contains(&vocab),
            "invalid graph size"
        );
        let Header(header) = Header::read(&mut file)?;
        let dim = |key: &str, i: usize| {
            header
                .get(key)
                .and_then(|v| v.shape.get(i))
                .copied()
                .context("missing dimension")
        };
        let word_table = "embeddings.word_embeddings.weight";
        let position_table = "embeddings.position_embeddings.weight";
        let type_table = "embeddings.token_type_embeddings.weight";
        let w = dim(word_table, 1)?;
        let positions = dim(position_table, 0)?;
        let types = dim(type_table, 0)?;
        let ff = dim("encoder.layer.0.intermediate.dense.weight", 0)?;
        ensure!(
            (8..=512).contains(&w)
                && w % heads == 0
                && (1..=2048).contains(&ff)
                && (1..=16).contains(&types)
                && (3..=1024).contains(&positions),
            "graph dimensions"
        );

        let mut shapes = BTreeMap::from([
            (word_table.to_owned(), vec![vocab, w]),
            (position_table.to_owned(), vec![positions, w]),
            (type_table.to_owned(), vec![types, w]),
        ]);
        if header.contains_key("embeddings.position_ids") {
            shapes.insert("embeddings.position_ids".into(), vec![1, positions]);
        }
        if header.contains_key("pooler.dense.weight") {
            pair(&mut shapes, "pooler.dense", &[w, w]);
        }
        pair(&mut shapes, "embeddings.LayerNorm", &[w]);
        for i in 0..layers {
            let p = format!("encoder.layer.{i}");
            for name in [
                "attention.self.query",
                "attention.self.key",
                "attention.self.value",
                "attention.output.dense",
            ] {
                pair(&mut shapes, &format!("{p}.{name}"), &[w, w]);
            }
            pair(
                &mut shapes,
                &format!("{p}.attention.output.LayerNorm"),
                &[w],
            );
            pair(&mut shapes, &format!("{p}.intermediate.dense"), &[ff, w]);
            pair(&mut shapes, &format!("{p}.output.dense"), &[w, ff]);
            pair(&mut shapes, &format!("{p}.output.LayerNorm"), &[w]);
        }
        let weights = read_weights(file, Header(header), shapes, positions)?;
        Ok(Self {
            w,
            heads,
            layers,
            ff,
            positions,
            weights,
        })
    }
}
pub(super) fn fixed_weights(
    mut file: impl Read,
    shapes: BTreeMap<String, Vec<usize>>,
) -> Result<BTreeMap<String, Vec<f32>>> {
    let header = Header::read(&mut file)?;
    read_weights(file, header, shapes, 0)
}
fn read_weights(
    mut file: impl Read,
    Header(header): Header,
    shapes: BTreeMap<String, Vec<usize>>,
    positions: usize,
) -> Result<BTreeMap<String, Vec<f32>>> {
    let mut prefix = [0; 8];
    ensure!(shapes.len() == header.len(), "tensor count");
    let mut ordered: Vec<_> = header.into_iter().collect();
    ordered.sort_by_key(|(_, t)| t.data_offsets[0]);
    let mut offset = 0;
    for (name, t) in &ordered {
        let integer = name == "embeddings.position_ids";
        ensure!(
            shapes.get(name) == Some(&t.shape) && t.dtype == if integer { "I64" } else { "F32" },
            "tensor shape or type: {name}"
        );
        let end = offset + t.shape.iter().product::<usize>() * if integer { 8 } else { 4 };
        ensure!(
            t.data_offsets == [offset, end] && end <= 192 * 1024 * 1024,
            "payload extent"
        );
        offset = end;
    }
    let mut weights = BTreeMap::new();
    let mut chunk = [0u8; 65536];
    for (name, t) in ordered {
        if t.dtype == "I64" {
            for i in 0..positions {
                file.read_exact(&mut prefix)?;
                ensure!(
                    u64::from_le_bytes(prefix) == i as u64,
                    "noncanonical position id"
                );
            }
        } else {
            let mut bytes = t.data_offsets[1] - t.data_offsets[0];
            let mut values = Vec::with_capacity(bytes / 4);
            while bytes > 0 {
                let n = chunk.len().min(bytes);
                file.read_exact(&mut chunk[..n])?;
                for b in chunk[..n].chunks_exact(4) {
                    let x = f32::from_le_bytes(b.try_into()?);
                    ensure!(x.is_finite() && x.abs() <= 1e6, "weight range");
                    values.push(x);
                }
                bytes -= n;
            }
            weights.insert(name, values);
        }
    }
    ensure!(file.read(&mut prefix)? == 0, "trailing data");
    Ok(weights)
}
