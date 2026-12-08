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
fn main() {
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
