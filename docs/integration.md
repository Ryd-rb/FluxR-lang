# Build and verify FluxR

Run commands from the repository root. Install Rust with rustup so Cargo selects the toolchain in [rust-toolchain.toml](../rust-toolchain.toml). The CLI and core runtime build with Cargo. Python 3.11 or newer is required for the project builder, source-pack tools and checkout verification.

## Set a build directory

Set `CARGO_TARGET_DIR` once for the current shell. Use a location outside the checkout so generated artifacts stay out of source inventories and package verification.

```sh
# POSIX shell
export CARGO_TARGET_DIR="$(pwd)/../fluxr-target"
```

```powershell
# PowerShell
$env:CARGO_TARGET_DIR = Join-Path (Split-Path -Parent $PWD.Path) 'fluxr-target'
```

## Build and exercise the CLI

```sh
cargo build --release --locked --bin fluxr-cli
cargo run --release --locked --bin fluxr-cli -- run examples/unified/hello.fluxr main '[]'
cargo run --release --locked --bin fluxr-cli -- test-suite examples/cookbook/tests.json --mode compare --test-threads 1
```

The first example returns a signed integer with value 42. The cookbook suite compares portable and prepared execution against the catalog expectations, including expected failures. The full [test runner guide](testing.md) covers individual cases and structured output.

To package an executable, use the [hello project manifest](../examples/unified/fluxr.json) and the [project build instructions](unified-runtime-v1.md#compile-then-start-the-executable). Supply separate, external directories for generated sources, application targets and logs.

## Verify a change

```sh
cargo test --locked --test cookbook
python -B tools/check_requirements.py
```

The [compatibility workflow](../.github/workflows/ci.yml) lists the prerequisites and commands for each platform and release profile. For a full checkout run, install the pinned Python dependencies, use a clean committed checkout and choose a new output directory outside it.

```sh
python -m pip install -r requirements-dev.txt
python -B tools/verify_checkout.py --profile debug --jobs 2 --output ../fluxr-debug-evidence
```

For work on a particular host, use its own build and verification instructions.

| Surface | Guide |
| --- | --- |
| Checked and native application code | [Native interoperability](native-rust-v1.md) · [Application host](application-host.md) |
| Browser development host | [Web verification](../web/verify.md) |
| Game host, headless replay and offline distribution | [Game qualification](game-qualification-v1.md) · [Distribution](game-distribution-v1.md) |
| Source archives and reproducible builds | [Create, validate and extract a source pack](release-pack.md) |
| Concurrent runs and resource limits | [Resource safety](resource-safety-v1.md) |
