//! Single-use trusted worker. Pin this executable, the model and vocabulary
//! through locked_tool. The caller supplies normalized words, never paths.
mod model;
mod modern;
mod network;
mod pieces;

use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{collections::HashMap, fs::File, io::Read, time::Instant};

fn vocabulary(raw: &str) -> Result<HashMap<&str, usize>> {
    let mut vocab = HashMap::new();
    for (id, word) in raw.lines().enumerate() {
        ensure!(
            id < 65536 && !word.is_empty() && word.len() <= 512,
            "vocabulary bounds"
        );
        ensure!(
            vocab.insert(word, id).is_none(),
            "duplicate vocabulary entry"
        );
    }
    for key in ["[CLS]", "[SEP]", "[UNK]"] {
        ensure!(vocab.contains_key(key), "missing special token");
    }
    Ok(vocab)
}

fn wordpiece(vocab: &HashMap<&str, usize>, words: &[String]) -> Result<Vec<usize>> {
    ensure!((1..=126).contains(&words.len()), "word count");
    let mut ids = vec![vocab["[CLS]"]];
    for word in words {
        ensure!(
            (1..=100).contains(&word.len())
                && (word
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    || (word.len() == 1 && word.as_bytes()[0].is_ascii_punctuation())),
            "expected basic lowercase ASCII words or single punctuation"
        );
        let before = ids.len();
        let mut start = 0;
        while start < word.len() {
            let prefix = if start == 0 { "" } else { "##" };
            let mut candidate = format!("{prefix}{}", &word[start..]);
            let found = (start + 1..=word.len()).rev().find_map(|end| {
                candidate.truncate(prefix.len() + end - start);
                vocab.get(candidate.as_str()).map(|&id| (end, id))
            });
            let Some((end, id)) = found else {
                ids.truncate(before);
                ids.push(vocab["[UNK]"]);
                break;
            };
            ids.push(id);
            start = end;
        }
        ensure!(ids.len() < 128, "token limit before separator");
    }
    ids.push(vocab["[SEP]"]);
    Ok(ids)
}

fn input(reader: impl Read, vocab: &HashMap<&str, usize>) -> Result<Vec<Vec<usize>>> {
    let mut bytes = vec![];
    reader.take(65537).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "input byte limit");
    let batch: Vec<Vec<String>> = serde_json::from_slice(&bytes)?;
    ensure!((1..=8).contains(&batch.len()), "batch size");
    let rows = batch
        .iter()
        .map(|w| wordpiece(vocab, w))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        rows.iter().map(Vec::len).sum::<usize>() <= 256,
        "aggregate token limit"
    );
    Ok(rows)
}

fn admit(tokens: &[Vec<usize>], w: usize, ff: usize, layers: usize) -> Result<()> {
    // Called after graph dimensions and token limits have been validated.
    let (h, f) = (w as u64, ff as u64);
    let macs = tokens
        .iter()
        .map(|row| {
            let n = row.len() as u64;
            (layers as u64) * n * (4 * h * h + 2 * h * f + 2 * n * h)
        })
        .sum::<u64>();
    ensure!(macs <= 2_000_000_000, "operation limit");
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() == 3 && args[0] == "modern-labels" {
        return modern::run(&args[1], &args[2]);
    }
    ensure!(
        args.len() == 4,
        "usage: fluxr-bert MODEL VOCAB HEADS LAYERS"
    );
    let integer = |i: usize| -> Result<usize> { Ok(args[i].to_str().context("integer")?.parse()?) };
    let start = Instant::now();
    let mut raw = String::new();
    File::open(&args[1])?
        .take(2_097_153)
        .read_to_string(&mut raw)?;
    ensure!(raw.len() <= 2_097_152, "vocabulary byte limit");
    let vocab = vocabulary(&raw)?;
    let tokens = input(std::io::stdin().lock(), &vocab)?;
    let tokenize_us = start.elapsed().as_micros();
    let load = Instant::now();
    let model = model::Model::load(File::open(&args[0])?, vocab.len(), integer(2)?, integer(3)?)?;
    admit(&tokens, model.w, model.ff, model.layers)?;
    let load_us = load.elapsed().as_micros();
    let mut rows = vec![];
    for ids in tokens {
        let run = Instant::now();
        let (embedding, trace) = model.encode(&ids)?;
        let forward_us = run.elapsed().as_micros();
        rows.push(
            json!({"ids":ids, "embedding":embedding, "trace":trace, "forward_us":forward_us}),
        );
    }
    let packet = json!({"format":"bert-mean-v1","scale":10_000_000,"tokenize_us":tokenize_us,
                       "load_us":load_us,"rows":rows});
    let out = serde_json::to_string(&packet)?;
    ensure!(out.len() < 262144, "output byte limit");
    println!("{out}");
    Ok(())
}

#[cfg(test)]
mod tests;
