//! Byte-level BPE for the explicit single-space ASCII subset. No dynamic
//! tokenization plugins. Pin the entire tokenizer alongside the weights.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::Read;

const CLS: usize = 50281;
const SEP: usize = 50282;
const LABEL: usize = 50368;
const TEXT: usize = 50369;
const BASE: usize = 50280;

#[derive(Deserialize)]
struct Tokenizer {
    truncation: Value,
    padding: Value,
    normalizer: Value,
    pre_tokenizer: Value,
    post_processor: Value,
    added_tokens: Vec<Value>,
    model: BpeModel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BpeModel {
    #[serde(rename = "type")]
    kind: String,
    dropout: Value,
    unk_token: Value,
    continuing_subword_prefix: Value,
    end_of_word_suffix: Value,
    fuse_unk: bool,
    byte_fallback: bool,
    ignore_merges: bool,
    #[serde(deserialize_with = "unique_vocab")]
    vocab: HashMap<String, usize>,
    merges: Vec<[String; 2]>,
}

fn unique_vocab<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<HashMap<String, usize>, D::Error> {
    use serde::de::{Error, MapAccess, Visitor};
    struct Vocab;
    impl<'de> Visitor<'de> for Vocab {
        type Value = HashMap<String, usize>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("unique byte vocabulary")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut vocab = HashMap::new();
            let mut used = vec![false; BASE];
            while let Some((s, n)) = map.next_entry::<String, usize>()? {
                if n >= BASE
                    || used[n]
                    || s.is_empty()
                    || s.len() > 1024
                    || vocab.insert(s, n).is_some()
                {
                    return Err(A::Error::custom("invalid vocabulary entry"));
                }
                used[n] = true;
            }
            if vocab.len() != BASE {
                return Err(A::Error::custom("incomplete vocabulary"));
            }
            Ok(vocab)
        }
    }
    d.deserialize_map(Vocab)
}

pub(super) struct Pieces {
    vocab: HashMap<String, usize>,
    ranks: HashMap<(usize, usize), (usize, usize)>,
}

fn kind(c: u8) -> u8 {
    if c.is_ascii_alphabetic() {
        0
    } else if c.is_ascii_digit() {
        1
    } else {
        2
    }
}

impl Pieces {
    pub fn read(file: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        file.take(4_194_305).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 4_194_304, "tokenizer limit");
        let t: Tokenizer = serde_json::from_slice(&bytes)?;
        let b = t.model;
        ensure!(
            b.kind == "BPE"
                && !b.fuse_unk
                && !b.byte_fallback
                && !b.ignore_merges
                && b.dropout.is_null()
                && b.unk_token.is_null()
                && b.continuing_subword_prefix.is_null()
                && b.end_of_word_suffix.is_null()
                && b.merges.len() <= 65536,
            "unsupported BPE variant"
        );
        ensure!(
            t.truncation.is_null()
                && t.padding.is_null()
                && t.normalizer == json!({"type":"NFC"})
                && t.pre_tokenizer["type"] == "ByteLevel"
                && t.pre_tokenizer["use_regex"] == true
                && t.pre_tokenizer["add_prefix_space"] == true,
            "unsupported preprocessing"
        );
        let p = &t.post_processor;
        ensure!(
            p["type"] == "TemplateProcessing"
                && p["single"]
                    == json!([
            {"SpecialToken":{"id":"[CLS]","type_id":0}},{"Sequence":{"id":"A","type_id":0}},
            {"SpecialToken":{"id":"[SEP]","type_id":0}}])
                && p["special_tokens"]["[CLS]"]["ids"] == json!([CLS])
                && p["special_tokens"]["[SEP]"]["ids"] == json!([SEP]),
            "unsupported boundaries"
        );
        let mut added = HashMap::new();
        for entry in &t.added_tokens {
            let text = entry["content"].as_str().context("missing special token")?;
            ensure!(added.insert(text, entry).is_none(), "duplicate added token");
            // A special token reachable inside the accepted data domain would
            // bypass byte-level splitting and change the class/text boundary.
            ensure!(
                text.contains("  ") || text.contains(['[', ']', '|', '<', '>']),
                "ambiguous added token"
            );
        }
        for (marker, id) in [
            ("[CLS]", CLS),
            ("[SEP]", SEP),
            ("<<LABEL>>", LABEL),
            ("<<SEP>>", TEXT),
        ] {
            let v = added.get(marker).context("missing marker")?;
            ensure!(
                v["id"] == id
                    && v["special"] == true
                    && v["lstrip"] == false
                    && v["rstrip"] == false
                    && v["single_word"] == false
                    && v["normalized"] == false,
                "marker configuration"
            );
        }
        let mut ranks = HashMap::new();
        let id = |s: &str| b.vocab.get(s).copied().context("undefined BPE symbol");
        for (rank, [a, c]) in b.merges.into_iter().enumerate() {
            let key = (id(&a)?, id(&c)?);
            let merged = id(&(a + &c))?;
            ensure!(
                ranks.insert(key, (rank, merged)).is_none(),
                "duplicate merge"
            );
        }
        Ok(Self {
            vocab: b.vocab,
            ranks,
        })
    }

    fn emit(&self, s: &str, space: bool, out: &mut Vec<usize>) -> Result<()> {
        ensure!(s.len() <= 100, "pretoken length");
        let mut ids = Vec::new();
        if space {
            ids.push(*self.vocab.get("Ġ").context("space token")?);
        }
        for i in 0..s.len() {
            ids.push(*self.vocab.get(&s[i..i + 1]).context("byte missing")?);
        }
        // Lowest rank first, with leftmost tie breaking. Reevaluate neighbors
        // after every merge. The small pretoken bound limits quadratic work.
        while let Some((_, i, value)) = ids
            .windows(2)
            .enumerate()
            .filter_map(|(i, w)| {
                self.ranks
                    .get(&(w[0], w[1]))
                    .map(|&(rank, new)| (rank, i, new))
            })
            .min()
        {
            ids[i] = value;
            ids.remove(i + 1);
        }
        out.extend(ids);
        ensure!(out.len() < 128, "token overflow");
        Ok(())
    }

    fn segment(&self, s: &str, ids: &mut Vec<usize>) -> Result<()> {
        ensure!(
            !s.is_empty()
                && s.len() <= 768
                && !s.starts_with(' ')
                && !s.ends_with(' ')
                && !s.contains("  ")
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b" .,?!-".contains(&c)),
            "ASCII segment"
        );
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let space = i == 0 || bytes[i] == b' ';
            if bytes[i] == b' ' {
                i += 1;
            }
            let mut end = i + 1;
            while end < bytes.len() && bytes[end] != b' ' && kind(bytes[end]) == kind(bytes[i]) {
                end += 1;
            }
            self.emit(&s[i..end], space, ids)?;
            i = end;
        }
        Ok(())
    }

    pub fn request(&self, input: impl Read) -> Result<(Vec<usize>, Vec<usize>)> {
        let mut buf = vec![];
        input.take(8193).read_to_end(&mut buf)?;
        ensure!(buf.len() <= 8192, "input size");
        let (labels, text): (Vec<String>, String) = serde_json::from_slice(&buf)?;
        ensure!((1..=25).contains(&labels.len()), "label count");
        let mut seen = HashSet::new();
        let mut ids = vec![CLS];
        let mut markers = vec![];
        for label in &labels {
            ensure!(
                label.len() <= 128 && seen.insert(label),
                "duplicate or oversized label"
            );
            markers.push(ids.len());
            ids.push(LABEL);
            self.segment(label, &mut ids)?;
        }
        ids.push(TEXT);
        self.segment(&text, &mut ids)?;
        ids.push(SEP);
        Ok((ids, markers))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn small() -> Pieces {
        let entries = ["Ġ", "a", "b", "1", ".", "ab", "Ġa", "Ġab", "Ġ1", "aa"];
        Pieces {
            vocab: entries
                .iter()
                .enumerate()
                .map(|(i, t)| (t.to_string(), i))
                .collect(),
            ranks: HashMap::from([
                ((1, 2), (0, 5)),
                ((0, 1), (1, 6)),
                ((0, 5), (2, 7)),
                ((0, 3), (3, 8)),
                ((1, 1), (4, 9)),
            ]),
        }
    }
    #[test]
    fn splits_and_order() {
        let (ids, marks) = small()
            .request(br#"[["ab","a"],"a1. ab 1"]"#.as_slice())
            .unwrap();
        assert_eq!(ids, [CLS, LABEL, 7, LABEL, 6, TEXT, 6, 3, 4, 7, 8, SEP]);
        assert_eq!(marks, [1, 3]);
        let mut ids = vec![];
        small().emit("aaa", false, &mut ids).unwrap();
        assert_eq!(ids, [9, 1]);
    }
    #[test]
    fn no_injection_or_partial_text() {
        for value in [
            r#"[["a","a"],"b"]"#,
            r#"[[],"a"]"#,
            r#"[["a"],"ab  b"]"#,
            r#"[["a"],"<<LABEL>>"]"#,
            r#"[["a"],"b "]"#,
            r#"[["a"],""]"#,
            r#"[["a"],"é"]"#,
        ] {
            assert!(small().request(value.as_bytes()).is_err());
        }
        let long = json!([["a"], "a ".repeat(125) + "b"]).to_string();
        assert!(small().request(long.as_bytes()).is_err());
    }
}
