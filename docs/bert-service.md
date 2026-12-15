# CPU sentence vectors from checked FluxR

The optional [fluxr-bert worker](../crates/fluxr-bert) evaluates one
fixed, bidirectional post-norm BERT architecture on the CPU. It reads
data only. It has no graph interpreter, remote-code loader, tokenizer
plugins, model fetcher or server. It outputs features without labels or
dispatch authority. Use a trusted service installation and the
[Windows console supervisor](application-host.md) for admission, pins,
input, output, timeout and job limits. The worker alone supplies none of
the OS boundary.

## Build and check

From the repository root with the pinned Rust toolchain, choose an unused
external Cargo target per checkout. These commands assume an offline
dependency cache. No model is needed for the unit checks.

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP ([guid]::NewGuid().ToString('N'))
$env:CARGO_BUILD_JOBS = '1'
$env:CARGO_INCREMENTAL = '0'
$m = 'crates/fluxr-bert/Cargo.toml'
cargo fmt --manifest-path $m --check
cargo test --manifest-path $m --locked --offline --release --all-targets
cargo build --manifest-path $m --locked --offline --release --bins --examples
```

Check each exit code. The resulting worker is
`release/fluxr-bert.exe`. Install it beside the host in a trusted subdirectory.
Set a fixed `runtime.tools.encoder` definition. Replace every placeholder
with independently verified file measurements. Choose floors appropriate
to the machine. This example uses 12 heads and six layers.

```json
{
  "path": "tools/fluxr-bert.exe",
  "sha256": "<worker sha256>",
  "args": ["{file:model}", "{file:vocab}", "12", "6"],
  "files": {
    "model": {"path":"tools/model.safetensors","bytes":0,"sha256":"<weights sha256>"},
    "vocab": {"path":"tools/vocab.txt","bytes":0,"sha256":"<vocabulary sha256>"}
  },
  "memory_mib": 512,
  "memory_guard": {"admit_free_mib":3072,"min_free_mib":2048}
}
```

The calling bundle owns normalization, context selection and validation.
For example, with `std/app` imported, the following expression calls the
worker once with a 10 s aggregate budget.

```text
host locked_tool @uuui call str 1 utf8 "encoder" call str 1 @text r#"[["hello","world","."]]"# 10000
```

Require successful status, exit code zero, expected input and config
digests, clean streams and a complete response before interpreting the
output. Treat any failure as unavailable. Never run a model-provided tool.

## Contract

* Supply 1–8 rows on stdin as a JSON array, at most 64 KiB total. Each row
  contains 1–126 basic words. Each word is 1–100 ASCII lowercase letters
  or digits in any combination, or a single ASCII punctuation mark.
  Separate punctuation before calling. The caller must handle special
  syntax and unsupported characters. No Unicode normalization is assumed.
* Vocabulary IDs are zero-based UTF-8 line indices. Maximum 2 MiB,
  3–65,536 unique nonempty entries up to 512 bytes, including `[CLS]`,
  `[SEP]` and `[UNK]`. Greedy longest-match WordPiece uses `##` on
  continuations. A failed split makes the entire word unknown. IDs include
  both boundary tokens. No padding or truncation. All tokens in a row
  are visible to one another. Each row must fit both the position table
  and 128 IDs. At most 256 IDs across all rows and two billion matrix
  multiply-accumulates including attention across the entire call.
* The only weight format is an unprefixed BERT F32 safetensors payload
  up to 192 MiB with an 8-byte aligned header length up to 64 KiB. Optional
  metadata must be exactly `{"format":"pt"}`. Require complete byte coverage,
  finite weights with absolute value at most one million, exact keys and
  shapes. Optional I64 `embeddings.position_ids` must enumerate all positions.
  The optional dense pooler pair is validated and unused.
* Use 1–12 uniform layers, 1–32 equal-width heads, width 8–512, feed-forward
  width 1–2048, 3–1024 positions, 1–16 type rows. Segment zero, absolute
  positions, population LayerNorm epsilon 1e-12, scaled dot-product full
  softmax attention, erf GELU, residual then normalization, no dropout.
  Arithmetic mean over all visible tokens followed by L2 normalization.
  Reject a nonfinite result or pooled norm at or below 1e-12.
* Stdout is one JSON object with `format: "bert-mean-v1"`, `scale: 10000000`,
  `tokenize_us` (includes vocabulary and input reads), `load_us`
  (model read and checks), and ordered `rows`. Each row contains `ids`,
  `forward_us`, `embedding` and `trace`. Divide signed integer coordinates
  by scale. The trace holds the first eight coordinates of token zero
  after the embedding normalization and each completed layer. A trace
  coordinate above one million in magnitude is rejected before scaling.
  Timers exclude host startup, external file verification and final JSON.
  Errors exit nonzero without a usable result.

## Matched numerical control

The [independent scalar f64 example](../crates/fluxr-bert/examples/bert_reference.rs)
accepts a trusted local file, its expected lowercase SHA-256, head count
and a comma-separated list of up to 64 known IDs. Use one short row with
verified IDs, the same checkpoint and the same release profile. Run serially
with the same external limits and no competing build. Compare the worker
row with `embedding_e9` and `trace_e9` divided by 1,000,000,000 in the
reference output. The reference also returns unscaled floating-point values.
Set tolerances before evaluation. Compare `execution_us` with `forward_us`
only as instrumented graph measurements. The control decodes weights
on demand and evaluates GELU via an independent series. Its preparation
includes an additional digest. It does not tokenize. Report preparation,
supervision, end-to-end costs and rejection separately. A numerical match
on selected inputs cannot establish accuracy or qualify a deployed model.
