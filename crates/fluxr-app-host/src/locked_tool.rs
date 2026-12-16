//! Runs an explicitly configured, hash-pinned trusted native console tool.
//! Resource limits are not a hostile-code security boundary.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const INPUT_LIMIT: usize = 64 * 1024;
const OUTPUT_LIMIT: usize = 256 * 1024;
const FILE_LIMIT: u64 = 3 * 1024 * 1024 * 1024;
const FILES_LIMIT: u64 = 4 * 1024 * 1024 * 1024;

struct PinnedFile {
    path: String,
    bytes: u64,
    sha256: String,
}

struct MemoryGuard {
    admit_free_mib: u64,
    min_free_mib: u64,
}

struct Config {
    path: String,
    sha256: String,
    args: Vec<String>,
    memory_mib: usize,
    files: BTreeMap<String, PinnedFile>,
    input_file: bool,
    guard: Option<MemoryGuard>,
    supervised: bool,
    report_unavailable: bool,
    canonical: Vec<u8>,
}

fn validate_sha256(hash: &str) -> Result<()> {
    ensure!(
        hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "sha256 must be lowercase hex"
    );
    Ok(())
}

fn config(runtime: &Value, name: &str, input: &str, timeout_ms: i64) -> Result<Config> {
    ensure!(!name.is_empty() && name.len() <= 128, "invalid tool name");
    ensure!(input.len() <= INPUT_LIMIT, "tool input exceeds 64 KiB");
    ensure!(
        (1..=300_000).contains(&timeout_ms),
        "tool timeout must be 1..300000 ms"
    );
    let c = runtime
        .get("tools")
        .and_then(|v| v.get(name))
        .and_then(Value::as_object)
        .context("tool is not explicitly configured")?;
    let path = c
        .get("path")
        .and_then(Value::as_str)
        .context("tool path missing")?;
    validate_path(path)?;
    let sha256 = c
        .get("sha256")
        .and_then(Value::as_str)
        .context("tool sha256 missing")?;
    validate_sha256(sha256)?;
    let guard = c
        .get("memory_guard")
        .map(|v| -> Result<MemoryGuard> {
            let v = v.as_object().context("memory_guard must be an object")?;
            let admit_free_mib = v
                .get("admit_free_mib")
                .and_then(Value::as_u64)
                .context("memory_guard admit_free_mib missing")?;
            let min_free_mib = v
                .get("min_free_mib")
                .and_then(Value::as_u64)
                .context("memory_guard min_free_mib missing")?;
            ensure!(
                min_free_mib > 0 && min_free_mib <= admit_free_mib && admit_free_mib <= 1024 * 1024,
                "invalid memory_guard floors"
            );
            Ok(MemoryGuard {
                admit_free_mib,
                min_free_mib,
            })
        })
        .transpose()?;
    let memory_mib = c
        .get("memory_mib")
        .and_then(Value::as_u64)
        .context("tool memory_mib missing")?;
    ensure!(
        (64..=6144).contains(&memory_mib) && (memory_mib <= 1536 || guard.is_some()),
        "tool memory_mib must be 64..1536, or at most 6144 with memory_guard"
    );
    let input_file = match c.get("input_file") {
        None => false,
        Some(v) => v.as_bool().context("input_file must be Boolean")?,
    };
    let mut files = BTreeMap::new();
    if let Some(value) = c.get("files") {
        let values = value.as_object().context("tool files must be an object")?;
        ensure!(values.len() <= 64, "too many pinned tool files");
        let mut total = 0u64;
        for (name, value) in values {
            ensure!(
                !name.is_empty()
                    && name.len() <= 64
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
                "invalid pinned file name"
            );
            let path = value
                .get("path")
                .and_then(Value::as_str)
                .context("pinned file path missing")?;
            validate_relative_path(path)?;
            let bytes = value
                .get("bytes")
                .and_then(Value::as_u64)
                .context("pinned file bytes missing")?;
            ensure!(bytes <= FILE_LIMIT, "pinned file exceeds 3 GiB");
            total = total
                .checked_add(bytes)
                .context("pinned file size overflow")?;
            ensure!(total <= FILES_LIMIT, "pinned file closure exceeds 4 GiB");
            let sha256 = value
                .get("sha256")
                .and_then(Value::as_str)
                .context("pinned file sha256 missing")?;
            validate_sha256(sha256)?;
            files.insert(
                name.clone(),
                PinnedFile {
                    path: path.into(),
                    bytes,
                    sha256: sha256.into(),
                },
            );
        }
    }
    let supervised = c.contains_key("files") || c.contains_key("input_file") || guard.is_some();
    let report_unavailable = match c.get("report_unavailable") {
        None => false,
        Some(v) => v.as_bool().context("report_unavailable must be Boolean")?,
    };
    ensure!(
        !report_unavailable || supervised,
        "report_unavailable requires a supervised tool"
    );
    if supervised {
        ensure!(
            path.split(['/', '\\']).count() <= 32
                && files
                    .values()
                    .all(|v| v.path.split(['/', '\\']).count() <= 32),
            "supervised tool paths exceed 32 components"
        );
    }
    let values = c
        .get("args")
        .and_then(Value::as_array)
        .context("tool args must be an array")?;
    ensure!(values.len() <= 128, "too many tool arguments");
    let mut args = Vec::new();
    let mut length = 0;
    let mut input_references = 0;
    for value in values {
        let arg = value.as_str().context("tool arguments must be strings")?;
        ensure!(!arg.contains('\0'), "NUL in tool argument");
        length += arg.encode_utf16().count();
        ensure!(length <= 8192, "tool arguments too long");
        if supervised {
            if arg == "{input}" {
                input_references += 1;
            } else if arg.starts_with("{file:") {
                let name = arg
                    .strip_prefix("{file:")
                    .and_then(|v| v.strip_suffix('}'))
                    .context("invalid pinned file argument")?;
                ensure!(
                    files.contains_key(name),
                    "argument references unknown pinned file"
                );
            }
        }
        args.push(arg.to_owned());
    }
    ensure!(
        !supervised || input_references == usize::from(input_file),
        "input_file requires exactly one whole {input} argument; otherwise none"
    );
    Ok(Config {
        path: path.into(),
        sha256: sha256.into(),
        args,
        memory_mib: memory_mib as usize,
        files,
        input_file,
        guard,
        supervised,
        report_unavailable,
        canonical: if supervised {
            serde_json_canonicalizer::to_vec(&Value::Object(c.clone()))?
        } else {
            Vec::new()
        },
    })
}

fn validate_path(path: &str) -> Result<()> {
    validate_relative_path(path)?;
    ensure!(
        path.to_ascii_lowercase().ends_with(".exe"),
        "tool must be a console .exe"
    );
    Ok(())
}

fn validate_relative_path(path: &str) -> Result<()> {
    ensure!(!path.is_empty() && path.len() <= 2048, "invalid tool path");
    // Validate Windows syntax even when inspecting configuration on another OS.
    for part in path.split(['/', '\\']) {
        ensure!(
            !part.is_empty() && part != "." && part != "..",
            "tool path must contain normal relative components"
        );
        ensure!(
            !part.ends_with(['.', ' ']) && !part.chars().any(|c| c < ' ' || ":<>\"|?*".contains(c)),
            "invalid tool path component"
        );
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        ensure!(
            !matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) && !(stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9')),
            "reserved tool path component"
        );
    }
    Ok(())
}

pub(super) fn run(runtime: &Value, name: &str, input: &str, timeout_ms: i64) -> Result<Value> {
    #[cfg(windows)]
    let started = std::time::Instant::now();
    let config = config(runtime, name, input, timeout_ms)?;
    #[cfg(windows)]
    {
        windows::run(config, input, timeout_ms as u64, started)
    }
    #[cfg(not(windows))]
    {
        let _ = config;
        anyhow::bail!("locked native tools require Windows job objects")
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        fs::{File, OpenOptions},
        io::{Read, Seek, SeekFrom, Write},
        mem::{size_of, size_of_val, zeroed},
        os::windows::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::{Path, PathBuf},
        ptr::{null, null_mut},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{JobObjects::*, Pipes::CreatePipe, SystemInformation::*, Threading::*},
    };

    static ACTIVE_JOB: Mutex<()> = Mutex::new(());

    struct SessionGuard(OwnedHandle);
    impl SessionGuard {
        fn acquire() -> Result<Self> {
            // Local namespace is shared by processes in this Windows session,
            // including other installations and application state directories.
            let name = wide(std::ffi::OsStr::new("Local\\FluxRLockedToolSupervisor-v1"));
            let mutex = handle(unsafe { CreateMutexW(null(), 0, name.as_ptr()) })?;
            match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => Ok(Self(mutex)),
                WAIT_ABANDONED => {
                    // This wait acquired the abandoned mutex. Release it and
                    // fail this call rather than treating interrupted work as clean.
                    check(unsafe { ReleaseMutex(mutex.as_raw_handle()) })?;
                    anyhow::bail!("supervised tool mutex was abandoned")
                }
                WAIT_TIMEOUT => {
                    anyhow::bail!("another supervised tool is active in this Windows session")
                }
                _ => Err(std::io::Error::last_os_error().into()),
            }
        }
    }
    impl Drop for SessionGuard {
        fn drop(&mut self) {
            unsafe {
                ReleaseMutex(self.0.as_raw_handle());
            }
        }
    }

    struct Observation {
        minimum_free_mib: Option<u64>,
    }
    impl Observation {
        fn record(&mut self, total: u64, available: u64, floor: u64) -> Result<()> {
            ensure!(
                total > 0 && available <= total,
                "invalid available memory counters"
            );
            let available = available / (1024 * 1024);
            self.minimum_free_mib = Some(
                self.minimum_free_mib
                    .map_or(available, |v| v.min(available)),
            );
            ensure!(
                available >= floor,
                "available memory below configured {} MiB floor",
                floor
            );
            Ok(())
        }
        fn sample(&mut self, config: &Config, admission: bool) -> Result<()> {
            let Some(guard) = &config.guard else {
                return Ok(());
            };
            let mut stat: MEMORYSTATUSEX = unsafe { zeroed() };
            stat.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            check(unsafe { GlobalMemoryStatusEx(&mut stat) })
                .context("reading available memory")?;
            let floor = if admission {
                guard.admit_free_mib
            } else {
                guard.min_free_mib
            };
            self.record(stat.ullTotalPhys, stat.ullAvailPhys, floor)
        }
    }

    fn within_deadline(started: Instant, timeout_ms: u64) -> Result<()> {
        ensure!(
            started.elapsed() < Duration::from_millis(timeout_ms),
            "tool aggregate deadline exceeded"
        );
        Ok(())
    }

    struct Pin {
        path: PathBuf,
        file: File,
        _directories: Vec<File>,
    }

    fn pinned_directory(path: &Path) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "tool path contains a reparse point or non-directory"
        );
        Ok(file)
    }

    fn pinned_input(path: &Path, input: &[u8]) -> Result<File> {
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
                && meta.len() <= INPUT_LIMIT as u64
                && meta.len() == input.len() as u64,
            "tool input is not the expected bounded regular file"
        );
        let mut actual = Vec::new();
        std::io::Read::by_ref(&mut file)
            .take(INPUT_LIMIT as u64 + 1)
            .read_to_end(&mut actual)?;
        ensure!(actual == input, "tool input bytes changed before pinning");
        Ok(file)
    }

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }
    fn handle(h: HANDLE) -> Result<OwnedHandle> {
        ensure!(
            !h.is_null() && h != INVALID_HANDLE_VALUE,
            "{}",
            std::io::Error::last_os_error()
        );
        // SAFETY: the successful Win32 call transferred a unique handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }
    fn check(ok: i32) -> Result<()> {
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }

    // CRT command-line quoting, including trailing backslashes and empty arguments.
    fn quote(arg: &str) -> String {
        let mut result = String::from("\"");
        let mut slashes = 0;
        for ch in arg.chars() {
            if ch == '\\' {
                slashes += 1;
                continue;
            }
            if ch == '"' {
                result.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
            } else {
                result.extend(std::iter::repeat_n('\\', slashes));
            }
            result.push(ch);
            slashes = 0;
        }
        result.extend(std::iter::repeat_n('\\', slashes * 2));
        result.push('"');
        result
    }

    fn pinned_file(
        relative: &str,
        expected: Option<u64>,
        limit: u64,
        hash: &str,
        config: &Config,
        observation: &mut Observation,
        started: Instant,
        timeout_ms: u64,
    ) -> Result<Pin> {
        let host = std::env::current_exe().context("locating host executable")?;
        let base = host
            .parent()
            .context("host has no directory")?
            .canonicalize()?;
        let mut path = base.clone();
        let mut directories = Vec::new();
        // Retain ancestor handles denying deletion/rename, as well as a final
        // read-only handle denying writes/deletion. Reject reparse points on handles.
        directories.push(pinned_directory(&base)?);
        let parts: Vec<_> = relative.split(['/', '\\']).collect();
        for (index, part) in parts.iter().enumerate() {
            path.push(part);
            let meta = std::fs::symlink_metadata(&path).context("inspecting tool path")?;
            ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "tool path contains a reparse point"
            );
            if index + 1 < parts.len() {
                directories.push(pinned_directory(&path)?);
            }
        }
        let canonical = path.canonicalize()?;
        ensure!(canonical.starts_with(&base), "tool escapes host directory");
        // Deny writes and deletion while hashing and throughout execution.
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&canonical)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "tool pin is not a regular non-reparse file"
        );
        ensure!(
            metadata.len() <= limit && expected.is_none_or(|n| metadata.len() == n),
            "tool pinned file size mismatch or limit exceeded"
        );
        let mut digest = Sha256::new();
        let mut bytes = [0u8; 64 * 1024];
        let mut count = 0u64;
        loop {
            if config.supervised {
                within_deadline(started, timeout_ms)?;
            }
            observation.sample(config, false)?;
            let n = file.read(&mut bytes)?;
            if n == 0 {
                break;
            }
            count += n as u64;
            ensure!(count <= limit, "tool pinned file grew beyond limit");
            digest.update(&bytes[..n]);
        }
        ensure!(
            count == metadata.len() && format!("{:x}", digest.finalize()) == hash,
            "tool pinned file hash or byte length mismatch"
        );
        file.rewind()?;
        Ok(Pin {
            path: canonical,
            file,
            _directories: directories,
        })
    }

    fn pinned_executable(
        config: &Config,
        observation: &mut Observation,
        started: Instant,
        timeout_ms: u64,
    ) -> Result<Pin> {
        let mut pin = pinned_file(
            &config.path,
            None,
            256 * 1024 * 1024,
            &config.sha256,
            config,
            observation,
            started,
            timeout_ms,
        )?;
        let file = &mut pin.file;
        let mut dos = [0; 64];
        file.read_exact(&mut dos)
            .context("reading tool DOS header")?;
        ensure!(&dos[..2] == b"MZ", "tool is not a PE executable");
        let pe = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64;
        ensure!((64..=1024 * 1024).contains(&pe), "invalid tool PE offset");
        file.seek(SeekFrom::Start(pe))?;
        let mut header = [0; 94];
        file.read_exact(&mut header)
            .context("reading tool PE header")?;
        ensure!(
            &header[..4] == b"PE\0\0"
                && u16::from_le_bytes([header[20], header[21]]) >= 70
                && u16::from_le_bytes([header[22], header[23]]) & 0x2000 == 0
                && matches!(u16::from_le_bytes([header[24], header[25]]), 0x10b | 0x20b)
                && u16::from_le_bytes([header[92], header[93]]) == 3,
            "tool must be a native PE console executable"
        );
        Ok(pin)
    }

    fn private_directory(path: &Path) -> Result<()> {
        let sddl = wide(std::ffi::OsStr::new("D:P(A;;FA;;;OW)(A;;FA;;;SY)"));
        let mut descriptor = null_mut();
        // SAFETY: all buffers are NUL-terminated and descriptor is freed below.
        unsafe {
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                null_mut(),
            ))?;
            let result = check(SetFileSecurityW(
                wide(path.as_os_str()).as_ptr(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                descriptor,
            ));
            LocalFree(descriptor);
            result
        }
    }

    fn pipe(child_reads: bool) -> Result<(OwnedHandle, File)> {
        unsafe {
            let security = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: null_mut(),
                bInheritHandle: 1,
            };
            let (mut read, mut write) = (null_mut(), null_mut());
            check(CreatePipe(&mut read, &mut write, &security, 0))?;
            let read = handle(read)?;
            let write = handle(write)?;
            let (child, parent) = if child_reads {
                (read, write)
            } else {
                (write, read)
            };
            check(SetHandleInformation(
                parent.as_raw_handle(),
                HANDLE_FLAG_INHERIT,
                0,
            ))?;
            Ok((child, File::from(parent)))
        }
    }

    struct Attributes {
        _storage: Vec<usize>,
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
    }
    impl Drop for Attributes {
        fn drop(&mut self) {
            unsafe {
                DeleteProcThreadAttributeList(self.list);
            }
        }
    }
    impl Attributes {
        fn new(handles: &mut [HANDLE]) -> Result<Self> {
            unsafe {
                let mut bytes = 0;
                InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
                ensure!(bytes != 0, "cannot size process attribute list");
                let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
                let list = storage.as_mut_ptr().cast();
                check(InitializeProcThreadAttributeList(list, 1, 0, &mut bytes))?;
                let attrs = Self {
                    _storage: storage,
                    list,
                };
                check(UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    handles.as_ptr().cast(),
                    std::mem::size_of_val(handles),
                    null_mut(),
                    null(),
                ))?;
                Ok(attrs)
            }
        }
    }
    struct Process(OwnedHandle);
    impl Drop for Process {
        fn drop(&mut self) {
            unsafe {
                TerminateProcess(self.0.as_raw_handle(), 1);
                WaitForSingleObject(self.0.as_raw_handle(), INFINITE);
            }
        }
    }

    fn capture(mut file: File, overflow: Arc<AtomicBool>) -> std::io::Result<Vec<u8>> {
        let mut result = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            let n = match file.read(&mut buffer) {
                Ok(n) => n,
                Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => 0,
                Err(error) => return Err(error),
            };
            if n == 0 {
                return Ok(result);
            }
            let keep = n.min(OUTPUT_LIMIT - result.len());
            result.extend_from_slice(&buffer[..keep]);
            if keep < n {
                overflow.store(true, Ordering::Release);
                return Ok(result);
            }
        }
    }

    pub(super) fn run(
        config: Config,
        input: &str,
        timeout_ms: u64,
        started: Instant,
    ) -> Result<Value> {
        let report_unavailable = config.report_unavailable;
        let mut launched = false;
        match run_inner(config, input, timeout_ms, started, &mut launched) {
            Err(_) if report_unavailable && !launched => Ok(json!({"status":"unavailable"})),
            result => result,
        }
    }

    fn run_inner(
        config: Config,
        input: &str,
        timeout_ms: u64,
        started: Instant,
        launched: &mut bool,
    ) -> Result<Value> {
        // Optional supervision excludes overlapping guarded budgets. Legacy
        // tools retain their preexisting concurrency and execution-only deadline.
        let _active = if config.supervised {
            Some(
                ACTIVE_JOB
                    .try_lock()
                    .map_err(|_| anyhow::anyhow!("another supervised tool is active"))?,
            )
        } else {
            None
        };
        let _session = config.supervised.then(SessionGuard::acquire).transpose()?;
        let digests = config.supervised.then(|| {
            (
                format!("{:x}", Sha256::digest(input.as_bytes())),
                format!("{:x}", Sha256::digest(&config.canonical)),
            )
        });
        if config.supervised {
            within_deadline(started, timeout_ms)?;
        }
        let mut observation = Observation {
            minimum_free_mib: None,
        };
        observation.sample(&config, true)?;
        // Pins must succeed before the only process creation. The outer wrapper
        // can report unavailability only while no child has been created.
        let executable = pinned_executable(&config, &mut observation, started, timeout_ms)?;
        let mut pins = BTreeMap::new();
        for (name, entry) in &config.files {
            pins.insert(
                name.clone(),
                pinned_file(
                    &entry.path,
                    Some(entry.bytes),
                    FILE_LIMIT,
                    &entry.sha256,
                    &config,
                    &mut observation,
                    started,
                    timeout_ms,
                )?,
            );
        }
        let started = if config.supervised {
            started
        } else {
            Instant::now()
        };
        let mut result = match execute(
            &config,
            &executable.path,
            &pins,
            input,
            timeout_ms,
            started,
            &mut observation,
            launched,
        ) {
            Ok(value) => value,
            Err(error) if config.report_unavailable && !*launched => return Err(error),
            Err(error) => json!({"status":"error", "stdout":"", "stderr":format!("{error:#}"),
                "exit_code":null, "elapsed_ms":started.elapsed().as_millis(), "peak_memory_mib":null}),
        };
        if let Some((input_digest, config_digest)) = digests {
            result["input_sha256"] = json!(input_digest);
            result["config_sha256"] = json!(config_digest);
            result["min_available_memory_mib"] = json!(observation.minimum_free_mib);
        }
        Ok(result)
    }

    fn execute(
        config: &Config,
        executable: &Path,
        pins: &BTreeMap<String, Pin>,
        input: &str,
        timeout_ms: u64,
        started: Instant,
        observation: &mut Observation,
        launched: &mut bool,
    ) -> Result<Value> {
        let directory = tempfile::Builder::new().prefix("fluxr-tool-").tempdir()?;
        private_directory(directory.path())?;
        let _directory_pin = config
            .input_file
            .then(|| pinned_directory(directory.path()))
            .transpose()?;
        let input_path = directory.path().join("input.txt");
        let _input_pin = if config.input_file {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&input_path)?;
            file.write_all(input.as_bytes())?;
            file.flush()?;
            drop(file);
            Some(pinned_input(&input_path, input.as_bytes())?)
        } else {
            None
        };
        within_deadline(started, timeout_ms)?;
        let (child_in, mut stdin) = pipe(true)?;
        let (child_out, stdout) = pipe(false)?;
        let (child_err, stderr) = pipe(false)?;
        let mut inherited = [
            child_in.as_raw_handle(),
            child_out.as_raw_handle(),
            child_err.as_raw_handle(),
        ];
        let attributes = Attributes::new(&mut inherited)?;
        let mut command = quote(executable.to_str().context("tool path must be Unicode")?);
        for arg in &config.args {
            let resolved = if config.supervised && arg == "{input}" {
                input_path
                    .to_str()
                    .context("tool input path must be Unicode")?
            } else if config.supervised && arg.starts_with("{file:") {
                let name = &arg[6..arg.len() - 1];
                pins.get(name)
                    .context("missing pinned tool argument")?
                    .path
                    .to_str()
                    .context("tool pinned path must be Unicode")?
            } else {
                arg.as_str()
            };
            command.push(' ');
            command.push_str(&quote(resolved));
        }
        let mut command = wide(std::ffi::OsStr::new(&command));
        ensure!(command.len() < 32767, "tool command line too long");
        // No PATH, user profile, credentials, proxy settings or host application environment.
        let root = std::env::var_os("SystemRoot").context("SystemRoot missing")?;
        let environment = [
            ("SystemRoot", root),
            ("TEMP", directory.path().as_os_str().to_owned()),
            ("TMP", directory.path().as_os_str().to_owned()),
        ];
        let mut block = Vec::new();
        for (name, value) in environment {
            block.extend(name.encode_utf16());
            block.push('=' as u16);
            block.extend(value.encode_wide());
            block.push(0);
        }
        block.push(0);
        unsafe {
            let job = handle(CreateJobObjectW(null(), null()))?;
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_JOB_MEMORY;
            limits.BasicLimitInformation.ActiveProcessLimit = 1;
            limits.ProcessMemoryLimit = config.memory_mib * 1024 * 1024;
            limits.JobMemoryLimit = limits.ProcessMemoryLimit;
            check(SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            ))?;
            let mut startup: STARTUPINFOEXW = zeroed();
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = child_in.as_raw_handle();
            startup.StartupInfo.hStdOutput = child_out.as_raw_handle();
            startup.StartupInfo.hStdError = child_err.as_raw_handle();
            startup.lpAttributeList = attributes.list;
            let mut info: PROCESS_INFORMATION = zeroed();
            // Recheck immediately before the only process creation, after hashing
            // and preparation have consumed time and may have changed availability.
            within_deadline(started, timeout_ms)?;
            observation.sample(config, true)?;
            check(CreateProcessW(
                wide(executable.as_os_str()).as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED
                    | CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT,
                block.as_ptr().cast(),
                wide(directory.path().as_os_str()).as_ptr(),
                &startup.StartupInfo,
                &mut info,
            ))?;
            // A suspended child already counts as launched. Keep every failure
            // after creation on the existing error/cleanup path.
            *launched = true;
            let process = Process(handle(info.hProcess)?);
            let primary = handle(info.hThread)?;
            check(AssignProcessToJobObject(
                job.as_raw_handle(),
                process.0.as_raw_handle(),
            ))?;
            drop((child_in, child_out, child_err));
            let overflow = Arc::new(AtomicBool::new(false));
            let out_flag = overflow.clone();
            let err_flag = overflow.clone();
            let out = thread::Builder::new()
                .name("tool-stdout".into())
                .spawn(move || capture(stdout, out_flag))?;
            let err = thread::Builder::new()
                .name("tool-stderr".into())
                .spawn(move || capture(stderr, err_flag))?;
            let input = if config.input_file {
                Vec::new()
            } else {
                input.as_bytes().to_vec()
            };
            let writer = thread::Builder::new()
                .name("tool-stdin".into())
                .spawn(move || stdin.write_all(&input))?;
            observation.sample(config, false)?;
            within_deadline(started, timeout_ms)?;
            ensure!(
                ResumeThread(primary.as_raw_handle()) != u32::MAX,
                "cannot resume tool"
            );
            let mut status = "ok";
            let mut supervision_error = None;
            loop {
                if overflow.load(Ordering::Acquire) {
                    status = "error";
                    break;
                }
                if started.elapsed() >= Duration::from_millis(timeout_ms) {
                    status = "timeout";
                    break;
                }
                if let Err(error) = observation.sample(config, false) {
                    status = "error";
                    supervision_error = Some(format!("{error:#}"));
                    break;
                }
                let wait = WaitForSingleObject(process.0.as_raw_handle(), 5);
                if wait == WAIT_OBJECT_0 {
                    break;
                }
                ensure!(wait == WAIT_TIMEOUT, "waiting for tool failed");
            }
            if status != "ok" {
                check(TerminateJobObject(job.as_raw_handle(), 1))?;
            }
            check(
                (WaitForSingleObject(process.0.as_raw_handle(), INFINITE) == WAIT_OBJECT_0) as i32,
            )?;
            let mut exit_code = 0;
            check(GetExitCodeProcess(
                process.0.as_raw_handle(),
                &mut exit_code,
            ))?;
            let stdout = out
                .join()
                .map_err(|_| anyhow::anyhow!("tool stdout reader panicked"))??;
            let stderr = err
                .join()
                .map_err(|_| anyhow::anyhow!("tool stderr reader panicked"))??;
            let _ = writer.join(); // Early stdin close is valid for tools that reject input.
            if let Err(error) = observation.sample(config, false) {
                status = "error";
                supervision_error = Some(format!("{error:#}"));
            }
            if started.elapsed() >= Duration::from_millis(timeout_ms) && status == "ok" {
                status = "timeout";
            }
            if status == "ok" && (exit_code != 0 || overflow.load(Ordering::Acquire)) {
                status = "error";
            }
            check(QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
                null_mut(),
            ))?;
            let stdout = if config.supervised {
                String::from_utf8(stdout).context("tool stdout is not UTF-8")?
            } else {
                String::from_utf8_lossy(&stdout).into_owned()
            };
            let mut stderr = if config.supervised {
                String::from_utf8(stderr).context("tool stderr is not UTF-8")?
            } else {
                String::from_utf8_lossy(&stderr).into_owned()
            };
            if let Some(error) = supervision_error {
                // Preserve the per-stream bound after appending the host reason.
                let available = OUTPUT_LIMIT.saturating_sub(stderr.len());
                let mut end = available.min(error.len());
                while !error.is_char_boundary(end) {
                    end -= 1;
                }
                stderr.push_str(&error[..end]);
            }
            let elapsed = started.elapsed();
            if status == "ok" && elapsed >= Duration::from_millis(timeout_ms) {
                status = "timeout";
            }
            Ok(json!({"status":status, "stdout":stdout, "stderr":stderr,
                "exit_code":exit_code, "elapsed_ms":elapsed.as_millis(),
                "peak_memory_mib":limits.PeakJobMemoryUsed.div_ceil(1024 * 1024)}))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        static SUPERVISION_TEST_LOCK: Mutex<()> = Mutex::new(());
        #[test]
        fn quotes_fixed_arguments() {
            assert_eq!(quote(""), "\"\"");
            assert_eq!(quote("a b"), "\"a b\"");
            assert_eq!(quote("a\"b"), "\"a\\\"b\"");
            assert_eq!(quote("a\\"), "\"a\\\\\"");
        }

        #[test]
        fn session_guard_rejects_contention_without_waiting_and_releases() {
            let _serial = SUPERVISION_TEST_LOCK.lock().unwrap();
            let guard = SessionGuard::acquire().unwrap();
            assert!(
                thread::spawn(|| SessionGuard::acquire().is_err())
                    .join()
                    .unwrap()
            );
            drop(guard);
            assert!(SessionGuard::acquire().is_ok());
        }

        #[test]
        fn memory_samples_fail_closed_and_retain_minimum() {
            let mut observed = Observation {
                minimum_free_mib: None,
            };
            let mib = 1024 * 1024;
            assert!(observed.record(8000 * mib, 3600 * mib, 3600).is_ok());
            assert!(observed.record(8000 * mib, 2290 * mib, 2290).is_ok());
            assert!(observed.record(8000 * mib, 2289 * mib, 2290).is_err());
            assert_eq!(observed.minimum_free_mib, Some(2289));
            assert!(observed.record(0, 0, 1).is_err());
            assert!(observed.record(mib, 2 * mib, 1).is_err());
        }

        #[test]
        fn input_pin_rejects_replaced_bytes_and_directory_and_locks_parent() {
            let directory = tempfile::tempdir().unwrap();
            let _directory_pin = pinned_directory(directory.path()).unwrap();
            let path = directory.path().join("input.txt");
            std::fs::write(&path, b"abc").unwrap();
            assert!(pinned_input(&path, b"abd").is_err());
            assert!(pinned_input(&path, b"ab").is_err());
            assert!(pinned_input(directory.path(), b"").is_err());
            let pin = pinned_input(&path, b"abc").unwrap();
            assert!(std::fs::remove_file(&path).is_err());
            assert!(
                std::fs::rename(directory.path(), directory.path().with_extension("moved"))
                    .is_err()
            );
            drop(pin);
            std::fs::write(&path, vec![b'x'; INPUT_LIMIT + 1]).unwrap();
            assert!(pinned_input(&path, &vec![b'x'; INPUT_LIMIT + 1]).is_err());
        }

        fn fixture_config() -> (tempfile::TempDir, Value) {
            let executable = std::env::current_exe().unwrap();
            let mut digest = Sha256::new();
            std::io::copy(&mut File::open(&executable).unwrap(), &mut digest).unwrap();
            let directory = tempfile::Builder::new()
                .prefix("tool-fixture-")
                .tempdir_in(executable.parent().unwrap())
                .unwrap();
            std::fs::write(directory.path().join("data.bin"), b"abc").unwrap();
            let relative = format!(
                "{}/data.bin",
                directory.path().file_name().unwrap().to_str().unwrap()
            );
            let runtime = json!({"tools":{"fixture":{
                "path":executable.file_name().unwrap().to_str().unwrap(),
                "sha256":format!("{:x}", digest.finalize()), "memory_mib":64,
                "files":{"data":{"path":relative,"bytes":3,"sha256":format!("{:x}",Sha256::digest(b"abc"))}},
                "input_file":true,
                "args":["--ignored","--exact","locked_tool::windows::tests::native_fixture","--nocapture","{input}","{file:data}"]
            }}});
            (directory, runtime)
        }

        #[test]
        fn reports_only_opted_in_prelaunch_unavailability() {
            let _serial = SUPERVISION_TEST_LOCK.lock().unwrap();
            let (directory, mut runtime) = fixture_config();
            runtime["tools"]["fixture"]["report_unavailable"] = json!(true);
            let unavailable = |runtime: &Value, started: Instant| {
                let mut launched = false;
                assert!(
                    run_inner(
                        config(runtime, "fixture", "", 6000).unwrap(),
                        "",
                        6000,
                        started,
                        &mut launched,
                    )
                    .is_err()
                );
                assert!(!launched);
                assert_eq!(
                    super::run(
                        config(runtime, "fixture", "", 6000).unwrap(),
                        "",
                        6000,
                        started,
                    )
                    .unwrap(),
                    json!({"status":"unavailable"})
                );
            };
            let mut missing_executable = runtime.clone();
            missing_executable["tools"]["fixture"]["path"] = json!(format!(
                "{}/missing.exe",
                directory.path().file_name().unwrap().to_str().unwrap()
            ));
            unavailable(&missing_executable, Instant::now());
            let mut bad_executable = runtime.clone();
            bad_executable["tools"]["fixture"]["sha256"] = json!("0".repeat(64));
            unavailable(&bad_executable, Instant::now());
            for (field, value) in [("bytes", json!(4)), ("sha256", json!("0".repeat(64)))] {
                let mut bad_file = runtime.clone();
                bad_file["tools"]["fixture"]["files"]["data"][field] = value;
                unavailable(&bad_file, Instant::now());
            }
            unavailable(&runtime, Instant::now() - Duration::from_secs(60));
            {
                let _active = ACTIVE_JOB.lock().unwrap();
                unavailable(&runtime, Instant::now());
            }
            {
                // Named mutex ownership is per thread. Hold it on this thread
                // while another thread attempts admission through the public path.
                let _session = SessionGuard::acquire().unwrap();
                let blocked = runtime.clone();
                assert_eq!(thread::spawn(move || super::super::run(
                    &blocked, "fixture", "", 6000
                ).unwrap()).join().unwrap(), json!({"status":"unavailable"}));
            }
            std::fs::remove_file(directory.path().join("data.bin")).unwrap();
            unavailable(&runtime, Instant::now());
            for value in [Value::Null, json!("true"), json!(1)] {
                runtime["tools"]["fixture"]["report_unavailable"] = value;
                assert!(super::super::run(&runtime, "fixture", "", 6000).is_err());
            }
            for value in [None, Some(json!(false))] {
                let object = runtime["tools"]["fixture"].as_object_mut().unwrap();
                object.remove("report_unavailable");
                if let Some(value) = value {
                    object.insert("report_unavailable".into(), value);
                }
                assert!(super::super::run(&runtime, "fixture", "", 6000).is_err());
            }
        }

        #[test]
        fn opted_in_execution_retains_results_errors_and_timeout() {
            let _serial = SUPERVISION_TEST_LOCK.lock().unwrap();
            let (_directory, mut runtime) = fixture_config();
            runtime["tools"]["fixture"]["report_unavailable"] = json!(true);
            for (input, status) in [
                ("hello", "ok"),
                ("invalid", "error"),
                ("overflow", "error"),
                ("wait", "timeout"),
            ] {
                let result = super::super::run(&runtime, "fixture", input, 6000).unwrap();
                assert_eq!(result["status"], status, "{result}");
                assert!(result.get("stdout").is_some());
                assert!(result.get("exit_code").is_some());
                assert!(result.get("input_sha256").is_some());
                assert_eq!(
                    result["config_sha256"],
                    format!(
                        "{:x}",
                        Sha256::digest(
                            serde_json_canonicalizer::to_vec(&runtime["tools"]["fixture"]).unwrap()
                        )
                    )
                );
                if input == "wait" {
                    assert_eq!(result["exit_code"], 1);
                }
                if input == "hello" {
                    assert!(result["stdout"].as_str().unwrap().contains("EXACT:hello"));
                }
            }
        }

        #[test]
        fn pins_exact_bytes_until_release_and_bounds_preparation() {
            let (directory, runtime) = fixture_config();
            let config = config(&runtime, "fixture", "", 6000).unwrap();
            let entry = &config.files["data"];
            let mut observation = Observation {
                minimum_free_mib: None,
            };
            let pin = pinned_file(
                &entry.path,
                Some(3),
                FILE_LIMIT,
                &entry.sha256,
                &config,
                &mut observation,
                Instant::now(),
                6000,
            )
            .unwrap();
            assert!(OpenOptions::new().write(true).open(&pin.path).is_err());
            assert!(std::fs::remove_file(&pin.path).is_err());
            assert!(
                std::fs::rename(directory.path(), directory.path().with_extension("moved"))
                    .is_err()
            );
            drop(pin);
            for (bytes, hash) in [
                (Some(4), entry.sha256.as_str()),
                (
                    Some(3),
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                ),
            ] {
                assert!(
                    pinned_file(
                        &entry.path,
                        bytes,
                        FILE_LIMIT,
                        hash,
                        &config,
                        &mut observation,
                        Instant::now(),
                        6000
                    )
                    .is_err()
                );
            }
            assert!(
                pinned_file(
                    &entry.path,
                    Some(3),
                    FILE_LIMIT,
                    &entry.sha256,
                    &config,
                    &mut observation,
                    Instant::now() - Duration::from_secs(1),
                    1
                )
                .is_err()
            );
            std::fs::write(directory.path().join("data.bin"), b"def").unwrap();
        }

        // Only the trusted test executable invokes this exact ignored test in a
        // supervised child. It never interprets source or launches another process.
        #[test]
        #[ignore = "trusted subprocess fixture"]
        fn native_fixture() {
            let args: Vec<_> = std::env::args().collect();
            let input_path = args
                .iter()
                .find(|p| Path::new(p).file_name().is_some_and(|v| v == "input.txt"))
                .map(String::as_str);
            let input = if let Some(path) = input_path {
                std::fs::read(path).unwrap()
            } else {
                let mut bytes = Vec::new();
                std::io::stdin().read_to_end(&mut bytes).unwrap();
                bytes
            };
            let dependency = args
                .iter()
                .find(|p| Path::new(p).file_name().is_some_and(|v| v == "data.bin"));
            if let Some(dependency) = dependency {
                assert_eq!(std::fs::read(dependency).unwrap(), b"abc");
            }
            if input_path.is_some() {
                // The supervising process holds the session lock, so this
                // separate trusted child cannot admit a second supervised job.
                assert!(SessionGuard::acquire().is_err());
            }
            assert!(std::env::var_os("PATH").is_none());
            match input.as_slice() {
                b"invalid" => std::io::stdout().write_all(&[0xff]).unwrap(),
                b"wait" => thread::sleep(Duration::from_secs(15)),
                b"overflow" => std::io::stdout()
                    .write_all(&vec![b'x'; OUTPUT_LIMIT + 1])
                    .unwrap(),
                _ => {
                    if let Some(path) = input_path {
                        assert!(OpenOptions::new().write(true).open(path).is_err());
                        let directory = Path::new(path).parent().unwrap();
                        assert!(
                            std::fs::rename(directory, directory.with_extension("moved")).is_err()
                        );
                    }
                    std::io::stdout().write_all(b"EXACT:").unwrap();
                    std::io::stdout().write_all(&input).unwrap();
                }
            }
        }

        #[test]
        fn supervised_input_utf8_digests_timeout_and_output_bound() {
            let _serial = SUPERVISION_TEST_LOCK.lock().unwrap();
            let (_directory, runtime) = fixture_config();
            let call = |input: &str, timeout: i64| {
                let started = Instant::now();
                let result = super::run(
                    config(&runtime, "fixture", input, timeout).unwrap(),
                    input,
                    timeout as u64,
                    started,
                );
                eprintln!(
                    "fixture {input:?}, budget {timeout} ms, elapsed {:?}, result {:?}",
                    started.elapsed(),
                    result
                        .as_ref()
                        .map(|v| &v["status"])
                        .map_err(|e| e.to_string())
                );
                result.unwrap_or_else(|e| panic!("fixture {input:?}: {e:#}"))
            };
            let input = "hello\r\nworld\n";
            let result = call(input, 6000);
            assert_eq!(result["status"], "ok", "{result}");
            assert!(
                result["stdout"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("EXACT:{input}"))
            );
            assert_eq!(
                result["input_sha256"],
                format!("{:x}", Sha256::digest(input.as_bytes()))
            );
            assert_eq!(
                result["config_sha256"],
                format!(
                    "{:x}",
                    Sha256::digest(
                        serde_json_canonicalizer::to_vec(&runtime["tools"]["fixture"]).unwrap()
                    )
                )
            );
            assert_eq!(result["min_available_memory_mib"], Value::Null);
            let invalid = call("invalid", 6000);
            assert_eq!(invalid["status"], "error");
            assert!(invalid["stderr"].as_str().unwrap().contains("not UTF-8"));
            // Leave pin/startup headroom for the unoptimized fixture image,
            // while the child's 15 s wait cannot finish
            // before this aggregate deadline. Exit 1 verifies job termination.
            let timeout = call("wait", 6000);
            assert_eq!(timeout["status"], "timeout");
            assert_eq!(timeout["exit_code"], 1);
            assert!(timeout["elapsed_ms"].as_u64().unwrap() < 15_000);
            let overflow = call("overflow", 6000);
            assert_eq!(overflow["status"], "error");
            assert!(overflow["stdout"].as_str().unwrap().len() <= OUTPUT_LIMIT);

            let mut guarded = runtime.clone();
            guarded["tools"]["fixture"]["memory_mib"] = json!(6144);
            guarded["tools"]["fixture"]["memory_guard"] =
                json!({"admit_free_mib":1,"min_free_mib":1});
            let observed = super::super::run(&guarded, "fixture", "guarded", 6000).unwrap();
            assert_eq!(observed["status"], "ok", "{observed}");
            assert!(observed["min_available_memory_mib"].as_u64().unwrap() >= 1);

            let mut legacy = runtime;
            legacy["tools"]["fixture"]
                .as_object_mut()
                .unwrap()
                .remove("files");
            legacy["tools"]["fixture"]
                .as_object_mut()
                .unwrap()
                .remove("input_file");
            legacy["tools"]["fixture"]["args"] = json!([
                "--ignored",
                "--exact",
                "locked_tool::windows::tests::native_fixture",
                "--nocapture"
            ]);
            // Deliberately stale entry time proves legacy verification is outside
            // its execution deadline and the execution timer is reset after pins.
            let stdin = super::run(
                config(&legacy, "fixture", "stdin-check", 6000).unwrap(),
                "stdin-check",
                6000,
                Instant::now() - Duration::from_secs(60),
            )
            .unwrap();
            assert_eq!(stdin["status"], "ok", "{stdin}");
            assert!(
                stdin["stdout"]
                    .as_str()
                    .unwrap()
                    .contains("EXACT:stdin-check")
            );
            assert!(stdin.get("input_sha256").is_none());
            assert_eq!(
                super::super::run(&legacy, "fixture", "invalid", 6000).unwrap()["status"],
                "ok"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn runtime() -> Value {
        json!({"tools":{"solver":{"path":"tools/solver.exe", "sha256":"a".repeat(64), "args":["-in"], "memory_mib":64}}})
    }
    #[test]
    fn accepts_only_explicit_bounded_configuration() {
        assert!(config(&runtime(), "solver", "input", 100).is_ok());
        assert!(config(&runtime(), "missing", "", 100).is_err());
        assert!(config(&runtime(), "solver", &"x".repeat(INPUT_LIMIT + 1), 100).is_err());
        assert!(config(&runtime(), "solver", "", 0).is_err());
        assert!(config(&runtime(), "solver", "", 300001).is_err());
        for (field, value) in [
            ("sha256", json!("A".repeat(64))),
            ("args", json!(["\0"])),
            ("args", json!([0])),
            ("memory_mib", json!(63)),
            ("memory_mib", json!(1537)),
        ] {
            let mut r = runtime();
            r["tools"]["solver"][field] = value;
            assert!(config(&r, "solver", "", 100).is_err());
        }
    }

    #[test]
    fn unavailability_reporting_is_boolean_and_requires_supervision() {
        let mut r = runtime();
        r["tools"]["solver"]["report_unavailable"] = json!(false);
        assert!(!config(&r, "solver", "", 100).unwrap().report_unavailable);
        r["tools"]["solver"]["report_unavailable"] = json!(true);
        assert!(config(&r, "solver", "", 100).is_err());
        r["tools"]["solver"]["input_file"] = json!(false);
        assert!(config(&r, "solver", "", 100).unwrap().report_unavailable);
        for value in [Value::Null, json!("true"), json!(1), json!({})] {
            r["tools"]["solver"]["report_unavailable"] = value;
            assert!(config(&r, "solver", "", 100).is_err());
        }
        r["tools"]["solver"]["report_unavailable"] = json!(true);
        assert!(super::run(&r, "missing", "", 100).is_err());
        assert!(super::run(&r, "solver", "", 0).is_err());
        assert!(super::run(&r, "solver", &"x".repeat(INPUT_LIMIT + 1), 100).is_err());
    }
    #[test]
    fn rejects_non_normal_windows_paths() {
        for path in [
            "",
            "/a.exe",
            "C:\\a.exe",
            "../a.exe",
            "a/../b.exe",
            "./a.exe",
            "a//b.exe",
            "a.exe:stream",
            "a./b.exe",
            "a /b.exe",
            "NUL.exe",
            "COM1/a.exe",
            "a.cmd",
            "\\\\host\\a.exe",
        ] {
            assert!(validate_path(path).is_err(), "accepted {path:?}");
        }
        assert!(validate_path("tools/solver.exe").is_ok());
        assert!(validate_path("tools\\solver.EXE").is_ok());
    }

    fn supervised_runtime() -> Value {
        let mut r = runtime();
        r["tools"]["solver"]["files"] = json!({"data":{"path":"tools/data.bin","bytes":3_221_225_472u64,"sha256":"b".repeat(64)}});
        r["tools"]["solver"]["input_file"] = json!(true);
        r["tools"]["solver"]["args"] = json!(["--data", "{file:data}", "--input", "{input}"]);
        r
    }

    #[test]
    fn bounds_optional_closure_and_fixed_references() {
        let r = supervised_runtime();
        assert!(config(&r, "solver", "exact\r\ntext", 100).is_ok());
        for (field, value) in [
            ("files", json!([])),
            (
                "files",
                json!({"bad/name":{"path":"tools/data","bytes":0,"sha256":"a".repeat(64)}}),
            ),
            (
                "files",
                json!({"data":{"path":"../data","bytes":0,"sha256":"a".repeat(64)}}),
            ),
            (
                "files",
                json!({"data":{"path":"tools/data","bytes":FILE_LIMIT+1,"sha256":"a".repeat(64)}}),
            ),
            (
                "files",
                json!({"data":{"path":"tools/data","bytes":-1,"sha256":"a".repeat(64)}}),
            ),
            ("args", json!(["{file:missing}", "{input}"])),
            ("args", json!(["{file:data}"])),
            ("args", json!(["{input}", "{input}"])),
            ("args", json!(["{file:data", "{input}"])),
            ("input_file", json!("yes")),
            ("input_file", json!(false)),
        ] {
            let mut r = r.clone();
            r["tools"]["solver"][field] = value;
            assert!(config(&r, "solver", "", 100).is_err(), "accepted {field}");
        }
        let mut oversized = r.clone();
        oversized["tools"]["solver"]["files"]["other"] =
            json!({"path":"tools/other","bytes":FILE_LIMIT,"sha256":"b".repeat(64)});
        assert!(config(&oversized, "solver", "", 100).is_err());
        let mut many = r;
        for i in 0..64 {
            many["tools"]["solver"]["files"][format!("f{i}")] =
                json!({"path":"tools/zero","bytes":0,"sha256":"c".repeat(64)});
        }
        assert!(config(&many, "solver", "", 100).is_err());
    }

    #[test]
    fn high_memory_requires_explicit_floors_and_canonical_config() {
        let mut r = supervised_runtime();
        r["tools"]["solver"]["memory_mib"] = json!(6144);
        assert!(config(&r, "solver", "", 100).is_err());
        r["tools"]["solver"]["memory_guard"] = json!({"admit_free_mib":3600,"min_free_mib":2290});
        let c = config(&r, "solver", "", 100).unwrap();
        assert!(c.supervised);
        assert_eq!(
            c.canonical,
            serde_json_canonicalizer::to_vec(&r["tools"]["solver"]).unwrap()
        );
        for guard in [
            Value::Null,
            json!({}),
            json!({"admit_free_mib":0,"min_free_mib":0}),
            json!({"admit_free_mib":2000,"min_free_mib":2290}),
            json!({"admit_free_mib":3600.5,"min_free_mib":2290}),
        ] {
            let mut r = r.clone();
            r["tools"]["solver"]["memory_guard"] = guard;
            assert!(config(&r, "solver", "", 100).is_err());
        }
        r["tools"]["solver"]["memory_mib"] = json!(6145);
        assert!(config(&r, "solver", "", 100).is_err());
    }
}
