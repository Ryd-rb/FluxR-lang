//! This executable packages data. It never builds, downloads or installs code.
//! The separately qualified game executable is never linked or rewritten here.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HOST: &str = "30382f99689bf633307850878d17e00365268cf6cf23315de4be06e27ce74344";
const SOURCE: &str = "b2a931c822e744309d3984a20ccfb415ba247800";
const HOSTED: &str = "2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0";
const HOSTED_RENDERED: &str = "aa2d1334bfad5ba1d96ddf4433d22e303390af7a55ccbcbdaaf6b66e66351f90";
fn policy(host: &str) -> Result<(&'static str, &'static str, &'static str)> {
    match host {
        HOST => Ok((
            SOURCE,
            "rendered",
            "19d3ed92315db875fbb54c478c183da56f3a01386150b7f82d69985b3da9bd51",
        )),
        HOSTED => Ok((
            "57137ff80d12b6382ac0eb589ad9258fae80a355",
            "headless",
            "2a2b65b8684d025beca9caa8772810d2ef85899e8093d66ad2db47e22918f21c",
        )),
        _ => fail("incompatible: unknown host; build and qualify a matching host separately"),
    }
}
const NATIVE: &str = "c87591514f7b3aa58711f9f4b63d76f0e468f51c6b87acb766751341c1cdd9ac";
const TARGET: &str = "x86_64-pc-windows-msvc";
const MAX_FILES: usize = 2048;
const MAX_FILE: u64 = 128 * 1024 * 1024;
const MAX_TOTAL: u64 = 512 * 1024 * 1024;
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAGIC: &[u8] = b"FLUXR-GAME-PACK-1\n";
const MANIFEST: &str = "distribution.json";
const HOST_FILE: &str = "runtime/fluxr-game-host.exe";
const TOOL_FILE: &str = "fluxr-game-pack.exe";

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn safe(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 240 || name.contains(['\\', ':']) || name.starts_with('/') {
        return fail(format!("unsafe_path: {name}"));
    }
    for part in name.split('/') {
        let stem = part.split('.').next().unwrap().to_ascii_uppercase();
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|c| c.is_control() || "<>\"|?*".contains(c))
            || matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
            )
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(
                    &stem[3..],
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                ))
        {
            return fail(format!("unsafe_path: {name}"));
        }
    }
    Ok(())
}
fn ordinary(path: &Path) -> Result<fs::Metadata> {
    let m = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return fail("unsafe_path: reparse point");
        }
    }
    if m.file_type().is_symlink() || !(m.is_dir() || m.is_file()) {
        return fail("unsafe_path: nonordinary filesystem entry");
    }
    if m.is_file() && hard_links(path)? > 1 {
        return fail("unsafe_path: regular hard link");
    }
    Ok(m)
}
#[cfg(windows)]
fn hard_links(path: &Path) -> Result<u64> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    struct Info {
        attributes: u32,
        creation: [u32; 2],
        access: [u32; 2],
        write: [u32; 2],
        volume: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut Info) -> i32;
    }
    let f = fs::File::open(path)?;
    let mut info: Info = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(info.links as u64)
}
#[cfg(unix)]
fn hard_links(path: &Path) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(fs::symlink_metadata(path)?.nlink())
}
#[cfg(not(any(windows, unix)))]
fn hard_links(_: &Path) -> Result<u64> {
    fail("unsupported_target: filesystem identity unavailable")
}
fn cancelled() -> Result<()> {
    if std::env::var_os("FLUXR_PACK_CANCEL_FILE").is_some_and(|p| Path::new(&p).exists()) {
        return fail("cancelled: packaging cancelled before publication");
    }
    Ok(())
}
fn root(path: &Path) -> Result<PathBuf> {
    // Check components before canonicalization so junctions cannot disappear.
    let absolute = std::path::absolute(path)?;
    let mut at = PathBuf::new();
    for c in absolute.components() {
        at.push(c);
        if at.exists() {
            ordinary(&at)?;
        }
    }
    Ok(absolute.canonicalize()?)
}
fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let m = ordinary(path)?;
    if !m.is_file() || m.len() > max {
        return fail(format!("size_limit: {}", path.display()));
    }
    let mut bytes = vec![];
    fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return fail("size_limit: file grew while reading");
    }
    Ok(bytes)
}
fn child(base: &Path, relative: &str) -> Result<PathBuf> {
    safe(relative)?;
    let mut path = base.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
        ordinary(&path)?;
    }
    if !path.canonicalize()?.starts_with(base) {
        return fail("unsafe_path: escape");
    }
    Ok(path)
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    bytes: u64,
    sha256: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    target: String,
    language_version: u16,
    semantic_version: u16,
    artifact_version: String,
    api_version: String,
    state_schema: String,
    host_sha256: String,
    native_identity: String,
    qualification_source: String,
    qualification_profile: String,
    qualification_product_sha256: String,
    utility_sha256: String,
    entry: String,
    source: String,
    asset_root: String,
    capabilities: Vec<String>,
    native_libraries: String,
    licenses: String,
    total_bytes: u64,
    files: Vec<Entry>,
}
fn inventory(base: &Path) -> Result<Vec<Entry>> {
    fn walk(
        base: &Path,
        at: &Path,
        out: &mut Vec<Entry>,
        total: &mut u64,
        names: &mut BTreeSet<String>,
        depth: usize,
    ) -> Result<()> {
        if depth > 16 {
            return fail("size_limit: directory depth");
        }
        for item in fs::read_dir(at)? {
            cancelled()?;
            let path = item?.path();
            let m = ordinary(&path)?;
            let name = path
                .strip_prefix(base)?
                .to_str()
                .ok_or("unsafe_path: non-Unicode filename")?
                .replace('\\', "/");
            safe(&name)?;
            if !names.insert(name.to_lowercase()) {
                return fail("duplicate_path: case-colliding names");
            }
            if names.len() > MAX_FILES {
                return fail("size_limit: entry count");
            }
            if m.is_dir() {
                walk(base, &path, out, total, names, depth + 1)?;
            } else if name != MANIFEST {
                *total = total.checked_add(m.len()).ok_or("size_limit: overflow")?;
                if *total > MAX_TOTAL {
                    return fail("size_limit: aggregate bytes");
                }
                let bytes = read(&path, MAX_FILE)?;
                out.push(Entry {
                    path: name,
                    bytes: bytes.len() as u64,
                    sha256: sha(&bytes),
                });
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(base, base, &mut out, &mut 0, &mut BTreeSet::new(), 0)?;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
fn shape(m: &Manifest) -> Result<()> {
    if m.schema != "fluxr-game-distribution-v1"
        || m.target != TARGET
        || m.language_version != 1
        || m.semantic_version != 2
        || m.artifact_version != "checked-source-v1"
        || m.api_version != "fluxr-game-abi-v1"
        || m.native_identity != NATIVE
    {
        return fail(
            "incompatible: distribution/runtime/schema identity; install a qualified matching host",
        );
    }
    let (source, profile, product) = policy(&m.host_sha256)?;
    if m.qualification_source != source
        || m.qualification_profile != profile
        || m.qualification_product_sha256 != product
    {
        return fail("incompatible: qualification source/profile/product identity");
    }
    if m.entry != "game/game.json"
        || m.source != "game/game.fluxr"
        || m.asset_root != "game/assets"
        || m.licenses != "licenses"
        || m.native_libraries != "native-libraries.json"
    {
        return fail("incompatible: unsupported entry layout");
    }
    if m.files.is_empty() || m.files.len() > MAX_FILES || m.total_bytes > MAX_TOTAL {
        return fail("size_limit: manifest counts/bytes");
    }
    let mut names = BTreeSet::new();
    let mut total = 0u64;
    let mut previous = "";
    for e in &m.files {
        safe(&e.path)?;
        if e.path == MANIFEST || e.path.as_str() <= previous || !names.insert(e.path.to_lowercase())
        {
            return fail("duplicate_path: names must be unique, sorted and case-distinct");
        }
        previous = &e.path;
        if e.bytes > MAX_FILE
            || e.sha256.len() != 64
            || !e.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return fail("size_limit: invalid file entry");
        }
        total = total.checked_add(e.bytes).ok_or("size_limit: overflow")?;
        if total > MAX_TOTAL {
            return fail("size_limit: aggregate expansion");
        }
    }
    if total != m.total_bytes {
        return fail("size_limit: total byte count mismatch");
    }
    for required in [
        HOST_FILE,
        TOOL_FILE,
        "qualification/product.json",
        "native-libraries.json",
        "licenses/LICENSE-FluxR",
        "game/game.json",
        "game/game.fluxr",
        "game/assets/catalog.json",
        "game/state-schema.json",
    ] {
        if !names.contains(&required.to_lowercase()) {
            return fail(format!("missing_entry: {required}"));
        }
    }
    Ok(())
}
fn check_game(base: &Path, capabilities: &Value) -> Result<Value> {
    let game: Value = serde_json::from_slice(&read(&child(base, "game.json")?, 16384)?)?;
    if game["manifest_version"] != 1
        || game["profile"] != "fluxr-game-host-v1"
        || game["abi_version"] != "fluxr-game-abi-v1"
    {
        return fail("incompatible: game manifest/profile/API version");
    }
    if game["native_identity"] != NATIVE {
        return fail(
            "host_rebuild_required: native identity changed; build and qualify a matching host separately",
        );
    }
    if game["source"] != "game.fluxr"
        || game["asset_root"] != "assets"
        || game["asset_catalog"] != "catalog.json"
    {
        return fail("unsafe_path: supported game paths are game.fluxr and assets/catalog.json");
    }
    let schema: Value = serde_json::from_slice(&read(&child(base, "state-schema.json")?, 65536)?)
        .map_err(|e| {
        format!("incompatible_state_schema: {e}; restore a matching checkpoint schema")
    })?;
    if schema["id"] != game["state_schema_id"] {
        return fail(
            "incompatible_state_schema: game/checkpoint schema IDs differ; supply a matching explicitly versioned schema",
        );
    }
    let caps = game["required_capabilities"]
        .as_array()
        .ok_or("incompatible: missing capabilities")?;
    let supported = capabilities["capabilities"]
        .as_array()
        .ok_or("incompatible: host capabilities")?;
    let mut seen = BTreeSet::new();
    for c in caps {
        if !supported.contains(c) || !seen.insert(c.to_string()) {
            return fail(format!(
                "host_rebuild_required: unsupported/duplicate capability {c}; build and qualify native support separately"
            ));
        }
    }
    let source = String::from_utf8(read(&child(base, "game.fluxr")?, 8 * 1024 * 1024)?)?;
    use fluxr::structured::frontend::{self, DocumentInput, Operation, Request};
    let parsed = frontend::evaluate(Request {
        protocol: 1,
        operation: Operation::Parse,
        documents: vec![DocumentInput {
            document: "game.fluxr".into(),
            source: source.clone(),
        }],
    });
    if !parsed.ok {
        return fail(format!(
            "checked_source_rejected: {}",
            serde_json::to_string(&parsed)?
        ));
    }
    if parsed.documents.iter().any(|d| !d.native_spans.is_empty()) {
        return fail(
            "host_rebuild_required: native declarations require a separately built and qualified native host",
        );
    }
    let checked = frontend::evaluate(Request {
        protocol: 1,
        operation: Operation::Check,
        documents: vec![DocumentInput {
            document: "game.fluxr".into(),
            source,
        }],
    });
    if !checked.ok {
        return fail(format!(
            "checked_source_rejected: {}",
            serde_json::to_string(&checked)?
        ));
    }
    let catalog: Value =
        serde_json::from_slice(&read(&child(base, "assets/catalog.json")?, 16384)?)?;
    // Check every data path before giving the host any authority to open it.
    // `resources` names the host's built-in primitive labels, not file paths.
    if let Some(imports) = catalog["imports"].as_object() {
        for source in imports.values() {
            child(
                &child(base, "assets")?,
                source["path"].as_str().ok_or("unsafe_path: asset import")?,
            )?;
        }
    }
    Ok(game)
}
// Small, bounded subprocess probes are drained concurrently. Owner EOF performs
// actual host cleanup; a deadline/nonzero exit can never become validation success.
fn probe(exe: &Path, args: &[&std::ffi::OsStr], input: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut p = command.spawn().map_err(|e| {
        format!(
            "host_admission_failed: {}: {e}; check target and native-libraries.json",
            exe.display()
        )
    })?;
    let stdout = p.stdout.take().unwrap();
    let stderr = p.stderr.take().unwrap();
    let drain = |mut stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut out = vec![];
            let r = stream
                .by_ref()
                .take(2 * 1024 * 1024 + 1)
                .read_to_end(&mut out);
            (r, out)
        })
    };
    let out = drain(Box::new(stdout));
    let err = drain(Box::new(stderr));
    let write_result = if let Some(data) = input {
        p.stdin.take().unwrap().write_all(data)
    } else {
        drop(p.stdin.take());
        Ok(())
    };
    let start = Instant::now();
    let mut expired = false;
    let status = loop {
        if let Some(s) = p.try_wait()? {
            break s;
        }
        if start.elapsed() > Duration::from_secs(30) {
            expired = true;
            p.kill()?;
            break p.wait()?;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let (a, stdout) = out.join().map_err(|_| "probe output thread failed")?;
    let (b, stderr) = err.join().map_err(|_| "probe error thread failed")?;
    a?;
    b?;
    if expired
        || !status.success()
        || stdout.len() > 2 * 1024 * 1024
        || stderr.len() > 2 * 1024 * 1024
    {
        return fail(format!(
            "host_admission_failed: timeout/status/output bound: {status}; stdout={}; stderr={}; check native-libraries.json for loader failures",
            String::from_utf8_lossy(&stdout)
                .chars()
                .take(4096)
                .collect::<String>(),
            String::from_utf8_lossy(&stderr)
                .chars()
                .take(4096)
                .collect::<String>()
        ));
    }
    write_result?;
    Ok(stdout)
}
fn capabilities(host: &Path) -> Result<Value> {
    policy(&sha(&read(host, MAX_FILE)?))?;
    let caps: Value = serde_json::from_slice(&probe(host, &["--capabilities".as_ref()], None)?)?;
    if caps["native_identity"] != NATIVE || caps["profile"] != "fluxr-game-host-v1" {
        return fail("incompatible: host capability identity");
    }
    Ok(caps)
}
fn admit(host: &Path, game: &Path) -> Result<()> {
    let request = b"{\"protocol\":\"fluxr-game-agent-tools-v1\",\"request_id\":\"pack-admission\",\"operation\":{\"op\":\"spawn\",\"project\":\"game\",\"seed\":7}}\n";
    let schema = game
        .parent()
        .ok_or("missing game directory")?
        .join("state-schema.json");
    let response: Value = serde_json::from_slice(&probe(
        host,
        &[
            "--agent-tools".as_ref(),
            game.as_os_str(),
            schema.as_os_str(),
        ],
        Some(request),
    )?)?;
    if response["outcome"] != "ok" {
        return fail(format!("host_admission_failed: {response}"));
    }
    Ok(())
}
fn verify(base: &Path, host_admission: bool) -> Result<Manifest> {
    let base = root(base)?;
    let m: Manifest = serde_json::from_slice(&read(&child(&base, MANIFEST)?, MAX_MANIFEST)?)?;
    shape(&m)?;
    let actual = inventory(&base)?;
    if serde_json::to_vec(&actual)? != serde_json::to_vec(&m.files)? {
        return fail("digest_mismatch: missing, extra, resized or corrupt distribution file");
    }
    let lookup = |p: &str| {
        m.files
            .iter()
            .find(|e| e.path == p)
            .map(|e| e.sha256.as_str())
    };
    if lookup(HOST_FILE) != Some(m.host_sha256.as_str())
        || lookup(TOOL_FILE) != Some(&m.utility_sha256)
        || lookup("qualification/product.json") != Some(&m.qualification_product_sha256)
    {
        return fail("digest_mismatch: executable/product identity");
    }
    let product: Value = serde_json::from_slice(&read(
        &child(&base, "qualification/product.json")?,
        MAX_FILE,
    )?)?;
    if product["status"] != "passed"
        || product["profile"] != m.qualification_profile
        || product["identity"]["host_sha256"] != m.host_sha256
        || product["identity"]["source_commit"] != m.qualification_source
        || product["identity"]["target"] != TARGET
    {
        return fail("incompatible: qualification product record");
    }
    let host = child(&base, HOST_FILE)?;
    let caps = capabilities(&host)?;
    let game = check_game(&child(&base, "game")?, &caps)?;
    if game["state_schema_id"] != m.state_schema
        || game["required_capabilities"] != json!(m.capabilities)
    {
        return fail("incompatible: game state/capability identity");
    }
    if host_admission {
        admit(&host, &child(&base, &m.entry)?)?;
    }
    Ok(m)
}
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let from = root(from)?;
    // All entries are admitted before the first copy. No symlink following.
    let entries = inventory(&from)?;
    fs::create_dir_all(to)?;
    for e in entries {
        cancelled()?;
        let path = to.join(&e.path);
        fs::create_dir_all(path.parent().unwrap())?;
        write_new(&path, &read(&child(&from, &e.path)?, MAX_FILE)?)?;
    }
    Ok(())
}
struct Stage {
    path: PathBuf,
    committed: bool,
}
impl Stage {
    fn new(destination: &Path) -> Result<Self> {
        if destination.exists() {
            return fail("destination_exists: choose a new output path");
        }
        let parent = root(destination.parent().ok_or("output parent required")?)?;
        let n = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = parent.join(format!(".fluxr-pack-{}-{n}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self {
            path,
            committed: false,
        })
    }
    fn commit(mut self, to: &Path) -> Result<()> {
        fs::rename(&self.path, to)?;
        self.committed = true;
        Ok(())
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        if !self.committed {
            // This directory is newly created by this invocation, never an input tree.
            // Refuse cleanup if an outside writer introduced a link or unbounded tree.
            // Ignore cooperative cancellation while checking our own cleanup tree.
            if cleanup_safe(&self.path, 0).is_ok() {
                let _ = fs::remove_dir_all(&self.path);
            }
        }
    }
}
fn cleanup_safe(path: &Path, depth: usize) -> Result<()> {
    if depth > 16 {
        return fail("cleanup depth bound");
    }
    ordinary(path)?;
    let mut count = 0;
    for entry in fs::read_dir(path)? {
        count += 1;
        if count > MAX_FILES {
            return fail("cleanup count bound");
        }
        let p = entry?.path();
        if ordinary(&p)?.is_dir() {
            cleanup_safe(&p, depth + 1)?;
        }
    }
    Ok(())
}
fn manifest(base: &Path, caps: &Value) -> Result<Manifest> {
    let game = check_game(&child(base, "game")?, caps)?;
    let host_sha = sha(&read(&child(base, HOST_FILE)?, MAX_FILE)?);
    let (qualification_source, qualification_profile, _) = policy(&host_sha)?;
    let files = inventory(base)?;
    let m = Manifest {
        schema: "fluxr-game-distribution-v1".into(),
        target: TARGET.into(),
        language_version: 1,
        semantic_version: 2,
        artifact_version: "checked-source-v1".into(),
        api_version: "fluxr-game-abi-v1".into(),
        state_schema: game["state_schema_id"]
            .as_str()
            .ok_or("missing schema")?
            .into(),
        host_sha256: host_sha,
        native_identity: NATIVE.into(),
        qualification_source: qualification_source.into(),
        qualification_profile: qualification_profile.into(),
        qualification_product_sha256: files
            .iter()
            .find(|e| e.path == "qualification/product.json")
            .ok_or("missing product")?
            .sha256
            .clone(),
        utility_sha256: files
            .iter()
            .find(|e| e.path == TOOL_FILE)
            .ok_or("missing utility")?
            .sha256
            .clone(),
        entry: "game/game.json".into(),
        source: "game/game.fluxr".into(),
        asset_root: "game/assets".into(),
        capabilities: serde_json::from_value(game["required_capabilities"].clone())?,
        native_libraries: "native-libraries.json".into(),
        licenses: "licenses".into(),
        total_bytes: files.iter().map(|e| e.bytes).sum(),
        files,
    };
    shape(&m)?;
    Ok(m)
}
fn seal(base: &Path, caps: &Value) -> Result<()> {
    let m = manifest(base, caps)?;
    write_new(&base.join(MANIFEST), &serde_json::to_vec_pretty(&m)?)?;
    verify(base, true)?;
    Ok(())
}
fn bootstrap(host: &Path, game: &Path, materials: &Path, output: &Path) -> Result<()> {
    let host = root(host)?;
    let caps = capabilities(&host)?;
    let stage = Stage::new(output)?;
    copy_tree(materials, &stage.path)?;
    fs::create_dir_all(stage.path.join("runtime"))?;
    write_new(&stage.path.join(HOST_FILE), &read(&host, MAX_FILE)?)?;
    write_new(
        &stage.path.join(TOOL_FILE),
        &read(&std::env::current_exe()?, MAX_FILE)?,
    )?;
    copy_tree(game, &stage.path.join("game"))?;
    seal(&stage.path, &caps)?;
    stage.commit(output)
}
fn archive(base: &Path, output: &Path) -> Result<()> {
    let base = root(base)?;
    let m = verify(&base, true)?;
    let stage = Stage::new(output)?;
    let temporary = stage.path.join("archive");
    let header = read(&base.join(MANIFEST), MAX_MANIFEST)?;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    f.write_all(MAGIC)?;
    f.write_all(&(header.len() as u64).to_le_bytes())?;
    f.write_all(&header)?;
    for e in &m.files {
        cancelled()?;
        let bytes = read(&child(&base, &e.path)?, e.bytes)?;
        if sha(&bytes) != e.sha256 {
            return fail("digest_mismatch: source changed during packaging");
        }
        f.write_all(&bytes)?;
    }
    f.sync_all()?;
    drop(f);
    if output.exists() {
        return fail("destination_exists");
    }
    fs::rename(temporary, output)?;
    Ok(())
}
fn unpack(archive: &Path, output: &Path) -> Result<()> {
    if ordinary(archive)?.len() > MAX_TOTAL + MAX_MANIFEST + 64 {
        return fail("size_limit: archive bytes");
    }
    let mut f = fs::File::open(archive)?;
    let mut magic = vec![0; MAGIC.len()];
    f.read_exact(&mut magic)?;
    if magic != MAGIC {
        return fail("incompatible: archive format");
    }
    let mut count = [0; 8];
    f.read_exact(&mut count)?;
    let count = u64::from_le_bytes(count);
    if count > MAX_MANIFEST {
        return fail("size_limit: manifest bytes");
    }
    let mut header = vec![0; count as usize];
    f.read_exact(&mut header)?;
    let m: Manifest = serde_json::from_slice(&header)?;
    shape(&m)?;
    let stage = Stage::new(output)?;
    write_new(&stage.path.join(MANIFEST), &header)?;
    for e in &m.files {
        cancelled()?;
        let mut bytes = vec![0; e.bytes as usize];
        f.read_exact(&mut bytes)?;
        if sha(&bytes) != e.sha256 {
            return fail(format!("digest_mismatch: {}", e.path));
        }
        let path = stage.path.join(&e.path);
        fs::create_dir_all(path.parent().unwrap())?;
        write_new(&path, &bytes)?;
    }
    if f.read(&mut [0u8; 1])? != 0 {
        return fail("corrupt_archive: trailing bytes");
    }
    verify(&stage.path, true)?;
    stage.commit(output)
}
fn pack(base: &Path, game: &Path, output: &Path) -> Result<()> {
    let base = root(base)?;
    verify(&base, false)?;
    // Validate edits before creating output; runtime admission follows in seal.
    let caps = capabilities(&child(&base, HOST_FILE)?)?;
    let game = root(game)?;
    check_game(&game, &caps)?;
    let stage = Stage::new(output)?;
    for e in inventory(&base)? {
        if !e.path.starts_with("game/") {
            let path = stage.path.join(&e.path);
            fs::create_dir_all(path.parent().unwrap())?;
            write_new(&path, &read(&child(&base, &e.path)?, MAX_FILE)?)?;
        }
    }
    copy_tree(&game, &stage.path.join("game"))?;
    seal(&stage.path, &caps)?;
    archive(&stage.path, output)
}
fn cache_stage(base: &Path, cache: &Path) -> Result<Stage> {
    let base = root(base)?;
    let cache = root(cache)?;
    if cache.starts_with(&base) || base.starts_with(&cache) {
        return fail("unsafe_cache: cache and installation must be disjoint");
    }
    let stage = Stage::new(&cache.join(format!(
        "session-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    )))?;
    copy_tree(&base, &stage.path)?;
    write_new(
        &stage.path.join(MANIFEST),
        &read(&child(&base, MANIFEST)?, MAX_MANIFEST)?,
    )?;
    verify(&stage.path, true)?;
    Ok(stage)
}
// Relay Yard's sealed scenario record is deliberately distinct from the host's
// bounded 128-tick Trace codec. Replay it through the accepted Input/Step tools,
// retaining exact input, provenance, every semantic tick hash and final state.
fn sealed_replay(stage: &Path, case: &str) -> Result<()> {
    use std::io::{BufRead, BufReader};
    let record_path = child(stage, &format!("game/tests/traces/{case}.json"))?;
    let record_bytes = read(&record_path, 16 * 1024 * 1024)?;
    let record: Value = serde_json::from_slice(&record_bytes)?;
    if record["schema"] != "relay-yard-input-record-v1" || record["case"] != case {
        return fail("incompatible: sealed scenario codec");
    }
    let inputs = record["inputs"].as_array().ok_or("invalid sealed inputs")?;
    if inputs.len() > 10000 {
        return fail("size_limit: sealed input ticks");
    }
    let host = stage.join(HOST_FILE);
    let digest = sha(&read(&host, MAX_FILE)?);
    let mut process = Command::new(&host)
        .arg("--agent-tools")
        .arg(stage.join("game/game.json"))
        .arg(stage.join("game/state-schema.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    eprintln!(
        "{}",
        json!({"event":"game_host_started","pid":process.id(),"host_sha256":digest,"mode":"headless","case":case})
    );
    let stdout = process.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::sync_channel(4);
    let reader = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut bytes = vec![];
            match reader.by_ref().take(262145).read_until(b'\n', &mut bytes) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if bytes.len() > 262144 || send.send(bytes).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let host_pid = process.id();
    let mut sequence = 0;
    let mut request = |operation: Value| -> Result<Value> {
        sequence += 1;
        let id = format!("sealed-{sequence}");
        let bytes = serde_json::to_vec(
            &json!({"protocol":"fluxr-game-agent-tools-v1","request_id":id,"operation":operation}),
        )?;
        if bytes.len() > 262144 {
            return fail("size_limit: request bytes");
        }
        let input = process.stdin.as_mut().ok_or("host stdin closed")?;
        input.write_all(&bytes)?;
        input.write_all(b"\n")?;
        input.flush()?;
        let bytes = receive.recv_timeout(Duration::from_secs(30))?;
        let response: Value = serde_json::from_slice(&bytes)?;
        if response["request_id"] != id || response["outcome"] != "ok" {
            return fail(format!("sealed_replay_rejected: {response}"));
        }
        Ok(response["result"].clone())
    };
    let result = (|| -> Result<Value> {
        let mut world = request(
            json!({"op":"spawn","project":"game","seed":record["provenance"]["seed"]}),
        )?["world"]
            .clone();
        let query = |kind: &str| json!({"kind":kind,"path":[],"offset":0,"limit":64});
        let provenance =
            request(json!({"op":"inspect","expected":world,"query":query("provenance")}))?;
        if provenance["items"][0] != record["provenance"] {
            return fail(
                "replay_provenance: runtime/platform/source/assets/configuration mismatch",
            );
        }
        let mut offset = 0;
        let mut hashes = vec![];
        while offset < inputs.len() {
            cancelled()?;
            let input = &inputs[offset];
            let mut count = 1;
            while count < 128 && offset + count < inputs.len() && inputs[offset + count] == *input {
                count += 1;
            }
            let tick = world["tick"]
                .as_str()
                .ok_or("invalid world tick")?
                .parse::<u64>()?
                + 1;
            world = request(
                json!({"op":"input","expected":world,"tick":tick.to_string(),"input":input}),
            )?["world"]
                .clone();
            let ticket =
                request(json!({"op":"step","expected":world,"ticks":count}))?["ticket"].clone();
            let start = Instant::now();
            let completed = loop {
                let poll = request(json!({"op":"poll","ticket":ticket}))?;
                if !["pending", "cancelrequested", "completionunknown"]
                    .contains(&poll["status"].as_str().unwrap_or(""))
                {
                    break poll;
                }
                if start.elapsed() > Duration::from_secs(30) {
                    return fail("sealed_replay_timeout: ticket retirement");
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            if completed["status"] != "completed"
                || !completed["fault"].is_null()
                || completed["completed_ticks"] != count
            {
                return fail(format!("sealed_replay_failed: {completed}"));
            }
            world = completed["world"].clone();
            for tick in completed["ticks"]
                .as_array()
                .ok_or("missing tick results")?
            {
                hashes.push(tick["semantic_hash"].clone());
            }
            request(json!({"op":"release","ticket":ticket}))?;
            offset += count;
        }
        let state = request(json!({"op":"inspect","expected":world,"query":query("state")}))?;
        let values = state["items"]
            .as_array()
            .ok_or("missing state")?
            .iter()
            .map(decode_state)
            .collect::<Result<Vec<_>>>()?;
        if hashes
            != *record["semantic_hashes"]
                .as_array()
                .ok_or("missing sealed hashes")?
            || json!(&values[2..]) != record["expected_state_tail"]
        {
            return fail(
                "sealed_replay_failed: exact tick hashes or independent final outcome differ",
            );
        }
        request(json!({"op":"destroy","expected":world}))?;
        Ok(
            json!({"event":"sealed_case_completed","case":case,"ticks":hashes.len(),"semantic_hashes":hashes,"final_state_tail":&values[2..],"world":world,"input_record_sha256":sha(&record_bytes),"host_pid":host_pid,"host_sha256":digest}),
        )
    })();
    drop(request);
    drop(process.stdin.take());
    let start = Instant::now();
    let status = loop {
        if let Some(status) = process.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(10) {
            process.kill()?;
            process.wait()?;
            return fail("host_cleanup_failed: sealed owner EOF");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(receive);
    reader.join().map_err(|_| "sealed output reader failed")?;
    let unchanged = sha(&read(&host, MAX_FILE)?) == digest;
    eprintln!(
        "{}",
        json!({"event":"game_host_exited","pid":process.id(),"exit_code":status.code(),"host_sha256":digest,"unchanged":unchanged})
    );
    if !status.success() || !unchanged {
        return fail("host_failed: replay cleanup or executable identity");
    }
    println!("{}", result?);
    Ok(())
}
fn decode_state(value: &Value) -> Result<Value> {
    let object = value.as_object().ok_or("invalid structured state")?;
    if object.len() != 1 {
        return fail("invalid structured state tag");
    }
    let (kind, data) = object.iter().next().unwrap();
    match kind.as_str() {
        "i64" | "u64" | "bool" => Ok(data.clone()),
        "f32" => Ok(json!(f32::from_bits(
            data.as_u64().ok_or("invalid f32 bits")? as u32
        ))),
        "record" | "list" => Ok(json!(
            data.as_array()
                .ok_or("invalid structured cells")?
                .iter()
                .map(decode_state)
                .collect::<Result<Vec<_>>>()?
        )),
        _ => fail("unsupported structured state tag"),
    }
}
fn rendered_qualified(base: &Path, manifest: &Manifest) -> Result<bool> {
    if manifest.qualification_profile == "rendered" {
        return Ok(true);
    }
    let path = base.join("qualification/rendered-product.json");
    if manifest.host_sha256 != HOSTED || !path.exists() {
        return Ok(false);
    }
    let bytes = read(&path, MAX_FILE)?;
    let product: Value = serde_json::from_slice(&bytes)?;
    Ok(sha(&bytes) == HOSTED_RENDERED
        && product["status"] == "passed"
        && product["profile"] == "rendered"
        && product["identity"]["host_sha256"] == HOSTED
        && product["identity"]["source_commit"] == manifest.qualification_source)
}
fn run(base: &Path, cache: &Path, mode: &str, extra: Option<&Path>) -> Result<()> {
    let manifest = verify(base, false)?;
    if (mode == "play" || (mode == "authoring" && extra == Some(Path::new("render"))))
        && !rendered_qualified(&root(base)?, &manifest)?
    {
        return fail(
            "unqualified_device: this exact host has headless-only qualification; rendered play requires the separately qualified rendered distribution",
        );
    }
    let stage = cache_stage(base, cache)?;
    let mut command = Command::new(stage.path.join(HOST_FILE));
    command
        .current_dir(&stage.path)
        .env("FLUXR_USER_CACHE", root(cache)?);
    match mode {
        "play" => {
            command.arg(stage.path.join("game/game.json"));
        }
        "headless" => {
            let case = extra
                .and_then(Path::to_str)
                .ok_or("headless requires win, lose_restart or cover_occlusion")?;
            if !["win", "lose_restart", "cover_occlusion"].contains(&case) {
                return fail("invalid_argument: sealed case");
            }
            return sealed_replay(&stage.path, case);
        }
        "tools" => {
            command
                .arg("--agent-tools")
                .arg(stage.path.join("game/game.json"))
                .arg(stage.path.join("game/state-schema.json"));
        }
        "authoring" => {
            // Caller supplies the local secret through the environment; never
            // print it. The private config lives only in the external cache.
            let key = std::env::var("FLUXR_AUTHOR_KEY_HEX")
                .map_err(|_| "authoring requires FLUXR_AUTHOR_KEY_HEX (32+ hex digits)")?;
            if key.len() < 32
                || key.len() > 512
                || key.len() % 2 != 0
                || !key.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return fail("invalid_argument: author key");
            }
            let config = json!({"authors":{"owner":key},"projects":{"game":{"manifest":stage.path.join("game/game.json"),"checkpoint_schema":serde_json::from_slice::<Value>(&read(&stage.path.join("game/state-schema.json"),65536)?)?,"conformance_checkpoints":false}},"capture_root":null});
            write_new(
                &stage.path.join("author-config.json"),
                &serde_json::to_vec(&config)?,
            )?;
            command
                .arg("--authoring")
                .arg(stage.path.join("author-config.json"));
            if extra == Some(Path::new("render")) {
                command.arg("--render");
            }
        }
        _ => return fail("invalid_argument: mode must be play, headless, tools or authoring"),
    }
    // The host's original stdin protocol retains live edit, inspection, ticket
    // cancellation and graceful EOF. No Python adapter is required.
    let host_digest = sha(&read(&stage.path.join(HOST_FILE), MAX_FILE)?);
    let mut child = command.spawn()?;
    eprintln!(
        "{}",
        json!({"event":"game_host_started","pid":child.id(),"host_sha256":host_digest,"cache_session":stage.path,"mode":mode})
    );
    let status = child.wait()?;
    let unchanged = sha(&read(&stage.path.join(HOST_FILE), MAX_FILE)?) == host_digest;
    eprintln!(
        "{}",
        json!({"event":"game_host_exited","pid":child.id(),"exit_code":status.code(),"host_sha256":host_digest,"unchanged":unchanged})
    );
    if !unchanged {
        return fail("digest_mismatch: running executable changed");
    }
    // Remove only our generated credential file before bounded stage cleanup.
    if mode == "authoring" {
        fs::remove_file(stage.path.join("author-config.json"))?;
    }
    if !status.success() {
        return fail(format!(
            "host_failed: {status}; graphics/audio devices may be unavailable; this target/device remains unqualified"
        ));
    }
    Ok(())
}
fn main_result() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let op = args.first().and_then(|a| a.to_str()).unwrap_or("");
    match (op, args.len()) {
        ("identity", 1) => println!(
            "{}",
            json!({"utility":"fluxr-game-pack","version":env!("CARGO_PKG_VERSION"),"sha256":sha(&read(&std::env::current_exe()?,MAX_FILE)?),"qualified_hosts":[HOST,HOSTED],"target":TARGET,"no_build":true})
        ),
        ("bootstrap", 5) => bootstrap(&args[1], &args[2], &args[3], &args[4])?,
        ("validate", 2) => {
            let m = verify(&args[1], true)?;
            println!(
                "{}",
                json!({"status":"valid","files":m.files.len(),"bytes":m.total_bytes,"host_sha256":m.host_sha256,"utility_sha256":m.utility_sha256})
            );
        }
        ("archive", 3) => archive(&args[1], &args[2])?,
        ("unpack", 3) => unpack(&args[1], &args[2])?,
        ("pack", 4) => pack(&args[1], &args[2], &args[3])?,
        ("workspace", 3) => {
            verify(&args[1], false)?;
            let stage = Stage::new(&args[2])?;
            copy_tree(&child(&root(&args[1])?, "game")?, &stage.path)?;
            stage.commit(&args[2])?;
        }
        ("launch", 4..=5) => run(
            &args[1],
            &args[2],
            args[3].to_str().ok_or("invalid mode")?,
            args.get(4).map(PathBuf::as_path),
        )?,
        _ => {
            return fail(
                "usage: fluxr-game-pack identity | bootstrap HOST GAME MATERIALS OUT | validate BUNDLE | archive BUNDLE OUT.fxpack | unpack PACK OUT | workspace BUNDLE OUT | pack BUNDLE EDITED_GAME OUT.fxpack | launch BUNDLE EXTERNAL_CACHE play|headless CASE|tools|authoring [render]",
            );
        }
    }
    Ok(())
}
fn main() {
    if let Err(e) = main_result() {
        eprintln!("{}", json!({"status":"rejected","error":e.to_string()}));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unsafe_paths_are_rejected() {
        for bad in [
            "",
            "../a",
            "a/../b",
            "a//b",
            "/tmp/a",
            "C:/a",
            "a\\b",
            "a.",
            "a ",
            "CON.txt",
            "com1.exe",
            "a/aux",
            "a\n",
            "COM¹.txt",
            "lpt²",
            "COM³",
            "CONIN$",
            "conout$.txt",
        ] {
            assert!(safe(bad).is_err(), "{bad}");
        }
        for good in ["game/game.fluxr", "Étage/日本語.json", "a-b_c/normal.txt"] {
            safe(good).unwrap();
        }
    }
    #[test]
    fn checked_frontend_preserves_diagnostics_and_native_boundary() {
        use fluxr::structured::frontend::*;
        let r = evaluate(Request {
            protocol: 1,
            operation: Operation::Check,
            documents: vec![DocumentInput {
                document: "broken.fluxr".into(),
                source: "fluxr 1\nfn f 0 int ret true\n".into(),
            }],
        });
        assert!(!r.ok);
        assert!(r.diagnostic.is_some());
        assert!(r.documents.is_empty());
    }
}
