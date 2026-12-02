//! Bounded source indexing for checked applications.
use crate::{hex, join, linked, read, syntax};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::Path,
};
const SOURCE_BYTES: usize = 96 * 1024;
const FILE_LIMIT: usize = 120;
const NODE_LIMIT: usize = 3000;
fn clip(text: &str, max_chars: usize) -> &str {
    let end = text
        .char_indices()
        .nth(max_chars)
        .map_or(text.len(), |(n, _)| n);
    &text[..end]
}

fn trim_path_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn source_kind(name: &str) -> Option<(&'static str, Option<&'static str>)> {
    match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "md" | "rst" | "adoc" => Some(("specification", None)),
        "txt" if name.starts_with("docs/") || name.starts_with("spec/") => {
            Some(("specification", None))
        }
        "rs" => Some(("code", Some("rust"))),
        "fluxr" => Some(("code", Some("fluxr"))),
        "py" | "ts" | "tsx" | "js" | "jsx" | "cs" | "go" | "java" | "kt" | "cpp" | "cc" | "c"
        | "h" | "hpp" | "swift" | "rb" | "sql" => Some(("code", None)),
        _ => None,
    }
}

fn candidates(root: &Path) -> (Vec<String>, bool) {
    let mut files = Vec::new();
    let mut pending = VecDeque::from([(String::new(), 0)]);
    let mut entries = 0;
    let mut partial = false;
    while let Some((relative, depth)) = pending.pop_front() {
        let listing = join(root, &relative).and_then(|path| Ok(fs::read_dir(path)?));
        let Ok(listing) = listing else {
            partial = true;
            continue;
        };
        let mut children = Vec::new();
        for entry in listing {
            entries += 1;
            if entries > 4000 {
                return (files, true);
            }
            let Ok(entry) = entry else {
                partial = true;
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "target"
                        | "node_modules"
                        | "vendor"
                        | "dist"
                        | "build"
                        | "bin"
                        | "obj"
                        | "__pycache__"
                )
            {
                continue;
            }
            let path = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            children.push((path, entry.path()));
        }
        children.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (path, full) in children {
            let Ok(metadata) = fs::symlink_metadata(full) else {
                partial = true;
                continue;
            };
            if linked(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                if depth < 8 {
                    pending.push_back((path, depth + 1));
                } else {
                    partial = true;
                }
            } else if metadata.is_file() && source_kind(&path).is_some() {
                if metadata.len() > SOURCE_BYTES as u64 {
                    partial = true;
                    continue;
                }
                if files.len() == FILE_LIMIT {
                    return (files, true);
                }
                files.push(path);
            }
        }
    }
    (files, partial)
}

struct Source<'a> {
    path: &'a str,
    digest: &'a str,
    body: &'a str,
    kind: &'a str,
}

impl Source<'_> {
    fn insert(&self, out: &mut Vec<Value>, label: &str, start: usize, end: usize) -> Result<()> {
        let identity = json!([self.path, self.digest, self.kind, start]);
        let id = hex(&serde_json::to_vec(&identity)?);
        let body = self
            .body
            .get(start..end)
            .context("Invalid source boundaries")?;
        out.push(
            json!({"id":id,"kind":self.kind,"label":clip(label,240),"body":body,
                        "path":self.path,"digest":self.digest,"start":start,"end":end}),
        );
        Ok(())
    }

    fn index(&self, out: &mut Vec<Value>, language: Option<&str>, limit: usize) -> Result<usize> {
        if self.kind == "specification" {
            let headings: Vec<_> = self
                .body
                .split_inclusive('\n')
                .scan(0, |offset, line| {
                    let start = *offset;
                    *offset += line.len();
                    Some((start, line))
                })
                .filter_map(|(start, line)| {
                    let heading = line.trim_start();
                    let title = heading.trim_start_matches('#');
                    (heading.len() > title.len()
                        && title.starts_with(' ')
                        && !title.trim().is_empty())
                    .then_some((start, title.trim()))
                })
                .take(33)
                .collect();
            let mut sections = Vec::new();
            if headings.first().is_none_or(|(start, _)| *start != 0) {
                sections.push((0, trim_path_name(self.path)));
            }
            sections.extend(headings);
            let count = sections.len().min(32).min(limit);
            for (index, &(start, title)) in sections.iter().take(count).enumerate() {
                let end = sections
                    .get(index + 1)
                    .map_or(self.body.len(), |(next, _)| *next);
                let body = clip(&self.body[start..end], 1440);
                self.insert(out, title, start, start + body.len())?;
            }
            return Ok(count);
        }
        if let Some(language) = language {
            let index = syntax::index(language, self.body)?;
            let symbols = index["symbols"]
                .as_array()
                .context("Expected source symbols")?;
            let mut offsets = BTreeSet::new();
            for entry in symbols.iter().take(48.min(limit)) {
                let Some(start) = entry["start"].as_u64().map(|n| n as usize) else {
                    continue;
                };
                let Some(body) = self.body.get(start..) else {
                    continue;
                };
                let Some(label) = entry["name"].as_str() else {
                    continue;
                };
                if offsets.insert(start) {
                    self.insert(out, label, start, start + clip(body, 400).len())?;
                }
            }
            if !offsets.is_empty() {
                return Ok(offsets.len());
            }
        }
        let body = clip(self.body, 720);
        self.insert(out, trim_path_name(self.path), 0, body.len())?;
        Ok(1)
    }
}

pub(crate) fn scan(root: &Path) -> Result<Value> {
    if !root
        .canonicalize()
        .is_ok_and(|actual| actual == root && actual.is_dir())
    {
        return Ok(json!({"files":0,"partial":true,"available":false,"nodes":[]}));
    }
    let (paths, mut partial) = candidates(root);
    let mut out = Vec::new();
    let (mut bytes, mut indexed, mut nodes) = (0, 0, 0);
    for path in &paths {
        if nodes == NODE_LIMIT || bytes >= 4 * 1024 * 1024 {
            partial = true;
            break;
        }
        let (kind, language) = source_kind(path).context("Unsupported indexed source")?;
        let source = join(root, path).and_then(|full| {
            let canonical = full.canonicalize()?;
            ensure!(canonical.starts_with(root), "Source leaves project");
            let bytes = read(&canonical)?;
            ensure!(
                full.canonicalize()? == canonical,
                "Source moved during indexing"
            );
            Ok(bytes)
        });
        let Ok(source) = source else {
            partial = true;
            continue;
        };
        if source.len() > SOURCE_BYTES || bytes + source.len() > 4 * 1024 * 1024 {
            partial = true;
            continue;
        }
        let Ok(body) = std::str::from_utf8(&source) else {
            partial = true;
            continue;
        };
        bytes += source.len();
        if body.contains('\0') {
            partial = true;
            continue;
        }
        let digest = hex(&source);
        let source = Source {
            path,
            digest: &digest,
            body,
            kind,
        };
        nodes += source.index(&mut out, language, NODE_LIMIT - nodes)?;
        indexed += 1;
    }
    Ok(json!({"files":indexed,"partial":partial,"available":true,"nodes":out}))
}
