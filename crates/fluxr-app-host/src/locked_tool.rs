//! Runs an explicitly configured, hash-pinned trusted native console tool.
//! Resource limits are not a hostile-code security boundary.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const INPUT_LIMIT: usize = 64 * 1024;
const OUTPUT_LIMIT: usize = 256 * 1024;

struct Config {
    path: String,
    sha256: String,
    args: Vec<String>,
    memory_mib: usize,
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
    ensure!(
        sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "tool sha256 must be lowercase hex"
    );
    let memory_mib = c
        .get("memory_mib")
        .and_then(Value::as_u64)
        .context("tool memory_mib missing")?;
    ensure!(
        (64..=1536).contains(&memory_mib),
        "tool memory_mib must be 64..1536"
    );
    let values = c
        .get("args")
        .and_then(Value::as_array)
        .context("tool args must be an array")?;
    ensure!(values.len() <= 128, "too many tool arguments");
    let mut args = Vec::new();
    let mut length = 0;
    for value in values {
        let arg = value.as_str().context("tool arguments must be strings")?;
        ensure!(!arg.contains('\0'), "NUL in tool argument");
        length += arg.encode_utf16().count();
        ensure!(length <= 8192, "tool arguments too long");
        args.push(arg.to_owned());
    }
    Ok(Config {
        path: path.into(),
        sha256: sha256.into(),
        args,
        memory_mib: memory_mib as usize,
    })
}

fn validate_path(path: &str) -> Result<()> {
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
    ensure!(
        path.to_ascii_lowercase().ends_with(".exe"),
        "tool must be a console .exe"
    );
    Ok(())
}

pub(super) fn run(runtime: &Value, name: &str, input: &str, timeout_ms: i64) -> Result<Value> {
    let config = config(runtime, name, input, timeout_ms)?;
    #[cfg(windows)]
    {
        windows::run(config, input, timeout_ms as u64)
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
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{JobObjects::*, Pipes::CreatePipe, Threading::*},
    };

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

    fn pinned_executable(config: &Config) -> Result<(PathBuf, File)> {
        let host = std::env::current_exe().context("locating host executable")?;
        let base = host
            .parent()
            .context("host has no directory")?
            .canonicalize()?;
        let mut path = base.clone();
        for part in config.path.split(['/', '\\']) {
            path.push(part);
            let meta = std::fs::symlink_metadata(&path).context("inspecting tool path")?;
            ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "tool path contains a reparse point"
            );
        }
        let canonical = path.canonicalize()?;
        ensure!(canonical.starts_with(&base), "tool escapes host directory");
        // Deny writes and deletion while hashing and throughout execution.
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&canonical)?;
        ensure!(file.metadata()?.is_file(), "tool is not a regular file");
        ensure!(
            file.metadata()?.len() <= 256 * 1024 * 1024,
            "tool executable exceeds 256 MiB"
        );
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
        file.rewind()?;
        let mut digest = Sha256::new();
        let mut bytes = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut bytes)?;
            if n == 0 {
                break;
            }
            digest.update(&bytes[..n]);
        }
        ensure!(
            format!("{:x}", digest.finalize()) == config.sha256,
            "tool executable hash mismatch"
        );
        Ok((canonical, file))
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

    pub(super) fn run(config: Config, input: &str, timeout_ms: u64) -> Result<Value> {
        // Configuration / pin failures are caller errors, never execution results.
        let (executable, _pin) = pinned_executable(&config)?;
        let started = Instant::now();
        match execute(&config, &executable, input, timeout_ms, started) {
            Ok(value) => Ok(value),
            Err(error) => Ok(
                json!({"status":"error", "stdout":"", "stderr":format!("{error:#}"),
                "exit_code":null, "elapsed_ms":started.elapsed().as_millis(), "peak_memory_mib":null}),
            ),
        }
    }

    fn execute(
        config: &Config,
        executable: &Path,
        input: &str,
        timeout_ms: u64,
        started: Instant,
    ) -> Result<Value> {
        let directory = tempfile::Builder::new().prefix("fluxr-tool-").tempdir()?;
        private_directory(directory.path())?;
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
            command.push(' ');
            command.push_str(&quote(arg));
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
            let input = input.as_bytes().to_vec();
            let writer = thread::Builder::new()
                .name("tool-stdin".into())
                .spawn(move || stdin.write_all(&input))?;
            ensure!(
                ResumeThread(primary.as_raw_handle()) != u32::MAX,
                "cannot resume tool"
            );
            let mut status = "ok";
            loop {
                if overflow.load(Ordering::Acquire) {
                    status = "error";
                    break;
                }
                if started.elapsed() >= Duration::from_millis(timeout_ms) {
                    status = "timeout";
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
            Ok(
                json!({"status":status, "stdout":String::from_utf8_lossy(&stdout), "stderr":String::from_utf8_lossy(&stderr),
                "exit_code":exit_code, "elapsed_ms":started.elapsed().as_millis(),
                "peak_memory_mib":limits.PeakJobMemoryUsed.div_ceil(1024 * 1024)}),
            )
        }
    }

    #[cfg(test)]
    mod tests {
        use super::quote;
        #[test]
        fn quotes_fixed_arguments() {
            assert_eq!(quote(""), "\"\"");
            assert_eq!(quote("a b"), "\"a b\"");
            assert_eq!(quote("a\"b"), "\"a\\\"b\"");
            assert_eq!(quote("a\\"), "\"a\\\\\"");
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
}
