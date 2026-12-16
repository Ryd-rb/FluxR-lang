use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn files(root: &Path, out: &mut Vec<PathBuf>) {
    let mut entries = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}
// Compute the existing source identity in the build tool. The shipped executable
// needs only the digest, including when a source file has development-only sections.
fn native_identity() -> String {
    let mut hash = Sha256::new();
    for bytes in [
        include_bytes!("src/lib.rs").as_slice(),
        include_bytes!("src/main.rs").as_slice(),
        include_bytes!("src/services.rs").as_slice(),
        include_bytes!("src/presentation.rs").as_slice(),
        include_bytes!("src/physics.rs").as_slice(),
        include_bytes!("Cargo.lock").as_slice(),
        include_bytes!("src/input.rs").as_slice(),
        include_bytes!("src/assets.rs").as_slice(),
        include_bytes!("src/asset_workers.rs").as_slice(),
        include_bytes!("src/simulation.rs").as_slice(),
        include_bytes!("src/publication.rs").as_slice(),
        include_bytes!("src/publication_state.rs").as_slice(),
        include_bytes!("src/checkpoint.rs").as_slice(),
        include_bytes!("src/experiments.rs").as_slice(),
        include_bytes!("src/experiments/trials.rs").as_slice(),
        include_bytes!("src/experiment_broker.rs").as_slice(),
        include_bytes!("src/inspection.rs").as_slice(),
        include_bytes!("src/inspection_capture.rs").as_slice(),
        include_bytes!("src/inspection_transport.rs").as_slice(),
        include_bytes!("src/inspection_authoring.rs").as_slice(),
        include_bytes!("src/author_transport.rs").as_slice(),
        include_bytes!("src/live_input.rs").as_slice(),
        include_bytes!("src/gamepad.rs").as_slice(),
        include_bytes!("src/publication_fork.rs").as_slice(),
        include_bytes!("src/publication_assets.rs").as_slice(),
        include_bytes!("src/migration.rs").as_slice(),
        include_bytes!("src/state_schema.rs").as_slice(),
        include_bytes!("src/retention.rs").as_slice(),
        include_bytes!("src/replay.rs").as_slice(),
        include_bytes!("../../src/native_runtime/game_renderer.rs").as_slice(),
        include_bytes!("../../src/native_runtime/canvas.rs").as_slice(),
        include_bytes!("../../src/native_runtime/asset_data.rs").as_slice(),
        include_bytes!("../../src/native_runtime/asset_audio.rs").as_slice(),
        include_bytes!("../../src/native_runtime/mesh.rs").as_slice(),
        include_bytes!("../../schemas/game-api-v1.json").as_slice(),
        include_bytes!("../../schemas/game-agent-tools-v1.json").as_slice(),
        include_bytes!("../../schemas/game-authoring-v1.json").as_slice(),
    ] {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    if env::var("PROFILE").as_deref() == Ok("debug") {
        for bytes in [
            include_bytes!("src/overlay_controls.rs").as_slice(),
            include_bytes!("src/interactive.rs").as_slice(),
            include_bytes!("src/interactive_worker.rs").as_slice(),
            include_bytes!("../../src/native_runtime/development_game_controls.rs").as_slice(),
        ] {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
    }
    format!("{:x}", hash.finalize())
}

fn main() {
    println!("cargo:rustc-env=FLUXR_NATIVE_ID={}", native_identity());
    println!("cargo:rustc-check-cfg=cfg(fluxr_dev_overlay)");
    if env::var("PROFILE").as_deref() == Ok("debug") {
        println!("cargo:rustc-cfg=fluxr_dev_overlay");
    }
    // Runtime identity binds compiled source/lock graphs and build configuration;
    // it is not a claim that two linkers produce the same executable bytes.
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .canonicalize()
        .unwrap();
    let repo = root.join("../..").canonicalize().unwrap();
    let mut paths = vec![];
    for dir in [
        repo.join("src"),
        repo.join("crates/fluxr-entry/src"),
        root.join("src"),
    ] {
        println!("cargo:rerun-if-changed={}", dir.display());
        files(&dir, &mut paths);
    }
    for path in [
        repo.join("Cargo.toml"),
        repo.join("Cargo.lock"),
        repo.join("crates/fluxr-entry/Cargo.toml"),
        repo.join("schemas/game-api-v1.json"),
        repo.join("schemas/game-agent-tools-v1.json"),
        repo.join("schemas/game-authoring-v1.json"),
        root.join("Cargo.toml"),
        root.join("Cargo.lock"),
        root.join("build.rs"),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
        paths.push(path);
    }
    let mut hash = Sha256::new();
    for path in paths {
        let name = path
            .strip_prefix(&repo)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        let bytes = fs::read(path).unwrap();
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    let rustc = Command::new(env::var_os("RUSTC").unwrap())
        .arg("-Vv")
        .output()
        .unwrap();
    assert!(rustc.status.success());
    hash.update(rustc.stdout);
    for key in [
        "TARGET",
        "PROFILE",
        "OPT_LEVEL",
        "DEBUG",
        "CARGO_ENCODED_RUSTFLAGS",
    ] {
        hash.update(key.as_bytes());
        hash.update(env::var(key).unwrap_or_default().as_bytes());
    }
    println!("cargo:rustc-env=FLUXR_RUNTIME_ID={:x}", hash.finalize());
    println!(
        "cargo:rustc-env=FLUXR_BUILD_TARGET={}",
        env::var("TARGET").unwrap()
    );
}
