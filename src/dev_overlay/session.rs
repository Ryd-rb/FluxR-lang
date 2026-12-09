use super::*;
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn read_text(path: &Path, max: u64) -> Result<String, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max {
        return Err(format!("{} exceeds {max} bytes", path.display()));
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}
impl Config {
    pub fn load() -> Result<Self, String> {
        let config: Self = match std::env::var_os("FLUXR_OVERLAY_CONFIG") {
            Some(path) => serde_json::from_str(
                read_text(Path::new(&path), 32768)?.trim_start_matches('\u{feff}'),
            )
            .map_err(|e| e.to_string())?,
            None => Self::default(),
        };
        config.validate()
    }
}
fn publish(path: &Path, value: &serde_json::Value) -> io::Result<()> {
    let tmp = path.with_extension("pending");
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| {
        serde_json::to_writer_pretty(&mut file, value)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
static SERIAL: AtomicU64 = AtomicU64::new(0);
pub struct Session {
    pub config: Config,
    app: String,
    host: &'static str,
    instructions: String,
    history: History,
    dir: Option<PathBuf>,
    sequence: u64,
    attempt: u64,
    pending_receipt: Option<(PathBuf, serde_json::Value)>,
    next_poll: Instant,
}
impl Session {
    pub fn new(config: Config, app: String, host: &'static str, instructions: String) -> Self {
        Self {
            config,
            app,
            host,
            instructions,
            history: History::default(),
            dir: None,
            sequence: 0,
            attempt: 1,
            pending_receipt: None,
            next_poll: Instant::now(),
        }
    }
    pub fn event(&mut self, id: &str, action: &str) {
        self.history.event(self.config.history_limit, id, action);
    }
    pub fn set_instructions(&mut self, instructions: String) {
        self.instructions = instructions;
    }
    pub fn last_preview_attempt(&self) -> Option<u64> {
        (self.attempt > 1).then(|| self.attempt - 1)
    }
    fn directory(&mut self) -> Result<PathBuf, String> {
        if let Some(dir) = &self.dir {
            return Ok(dir.clone());
        }
        let root = std::path::absolute(&self.config.report_dir).map_err(|e| e.to_string())?;
        fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = root.join(format!(
            "session-{}-{epoch}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).map_err(|e| e.to_string())?;
        self.dir = Some(dir.clone());
        Ok(dir)
    }
    pub fn submit(
        &mut self,
        area: Region,
        note: &str,
        components: &[Component],
        target: &str,
    ) -> Result<PathBuf, String> {
        let mut report = self
            .history
            .report(&self.config, area, note, components, target)?;
        let dir = self.directory()?;
        self.sequence += 1;
        report["app"] = serde_json::json!(self.app);
        report["host"] = serde_json::json!(self.host);
        report["preview"] = serde_json::json!({"directory":dir,"next_file":format!("preview-{}.fluxr",self.attempt),"format":self.instructions,
            "delivery":"Write a temporary file in this directory and rename it to next_file. Read receipt-N.json for the outcome and the next filename."});
        let path = dir.join(format!("report-{}.json", self.sequence));
        publish(&path, &report).map_err(|e| e.to_string())?;
        Ok(path)
    }
    /// The caller can leave an outstanding simulation borrow only when work exists.
    pub fn patch_ready(&mut self) -> bool {
        let Some(dir) = &self.dir else { return false };
        let now = Instant::now();
        if now < self.next_poll {
            return false;
        }
        self.next_poll = now + Duration::from_millis(self.config.poll_ms);
        if let Some((path, value)) = &self.pending_receipt {
            if publish(path, value).is_err() {
                return false;
            }
            self.pending_receipt = None;
        }
        dir.join(format!("preview-{}.fluxr", self.attempt))
            .is_file()
    }
    pub fn poll_patch(
        &mut self,
        apply: impl FnOnce(&str) -> Result<(), String>,
    ) -> Option<Result<(), String>> {
        if !self.patch_ready() {
            return None;
        }
        Some(self.apply_ready(apply))
    }
    pub fn apply_ready(
        &mut self,
        apply: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let dir = self.dir.as_ref().ok_or("Submit a report first")?;
        let n = self.attempt;
        let path = dir.join(format!("preview-{n}.fluxr"));
        let source = read_text(&path, 1024 * 1024);
        self.attempt += 1;
        let result = source.and_then(|s| apply(s.strip_prefix('\u{feff}').unwrap_or(&s)));
        let receipt = serde_json::json!({"accepted":result.is_ok(),"error":result.as_ref().err(),"next_file":format!("preview-{}.fluxr",self.attempt)});
        let receipt_path = dir.join(format!("receipt-{n}.json"));
        if let Err(e) = publish(&receipt_path, &receipt) {
            self.pending_receipt = Some((receipt_path, receipt));
            eprintln!("FluxR preview {n} evaluated. Retrying receipt delivery: {e}");
        }
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn watches_only_its_session_and_delivers_each_candidate_once() {
        let mut s = Session::new(
            Config {
                report_dir: std::env::temp_dir(),
                ..Config::default()
            },
            "test".into(),
            "test",
            "checked source".into(),
        );
        assert!(!s.patch_ready());
        let file = s
            .submit(
                Region::from_points((6., 6.), (0., 0.)),
                "move",
                &[],
                "overlay",
            )
            .unwrap();
        let dir = file.parent().unwrap();
        let report: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(report["target"], "overlay");
        for (n, source, accepted) in [(1, "bad", false), (2, "v2 (pub value () i64 = 7)", true)] {
            fs::write(dir.join(format!("preview-{n}.fluxr")), source).unwrap();
            if n == 2 {
                fs::write(dir.join("receipt-2.pending"), "occupied").unwrap();
            }
            s.next_poll = Instant::now();
            let got = s
                .poll_patch(|text| {
                    crate::structured::Module::compile_compact(text)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                })
                .unwrap();
            assert_eq!(got.is_ok(), accepted);
            if n == 2 {
                assert!(!dir.join("receipt-2.json").exists());
                fs::remove_file(dir.join("receipt-2.pending")).unwrap();
                s.next_poll = Instant::now();
            }
            assert!(s.poll_patch(|_| panic!()).is_none());
            let receipt: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.join(format!("receipt-{n}.json"))).unwrap())
                    .unwrap();
            assert_eq!(receipt["accepted"], accepted);
            fs::remove_file(dir.join(format!("receipt-{n}.json"))).unwrap();
            fs::remove_file(dir.join(format!("preview-{n}.fluxr"))).unwrap();
        }
        fs::remove_file(&file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
