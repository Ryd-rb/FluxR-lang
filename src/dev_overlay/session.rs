use super::*;
use protocol::{CodePin, Message, PayloadFormat, Problem, Request};
mod bound;
pub use bound::{Delivery, HostSnapshot, executable_digest};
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
    let bytes = serde_json::to_vec_pretty(value)?;
    publish_bytes(path, &bytes)
}
fn publish_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("pending");
    let mut file = fs::File::create_new(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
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
struct Selection {
    area: Region,
    target: String,
    snapshot: Option<HostSnapshot>,
    report: serde_json::Value,
}
pub struct Session {
    pub config: Config,
    app: String,
    host: &'static str,
    instructions: String,
    history: History,
    bound: bound::Ledger,
    selection: Option<Selection>,
    notices: VecDeque<String>,
    dir: Option<PathBuf>,
    sequence: u64,
    attempt: u64,
    in_flight: Option<u64>,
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
            bound: Default::default(),
            selection: None,
            notices: VecDeque::new(),
            dir: None,
            sequence: 0,
            attempt: 1,
            in_flight: None,
            pending_receipt: None,
            next_poll: Instant::now(),
        }
    }
    pub fn event(&mut self, id: &str, action: &str) {
        self.history.event(self.config.history_limit, id, action);
    }
    pub fn set_game_controls(&mut self, state: bool) {
        self.bound.game_controls = Some(state);
    }
    pub fn set_instructions(&mut self, instructions: String) {
        self.instructions = instructions;
    }
    pub fn last_preview_attempt(&self) -> Option<u64> {
        if self.config.preview_protocol == 2 {
            return self.bound.last_attempt;
        }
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
    /// Freeze only bounded intersecting rows, events and the owner's current pin.
    pub fn capture_selection(
        &mut self,
        area: Region,
        components: &[Component],
        target: &str,
        metadata: &inspection::MetadataMap,
        observation: serde_json::Value,
        omitted: bool,
    ) -> Result<(), String> {
        self.selection = None;
        let mut report = self
            .history
            .report(&self.config, area, "x", components, target)?;
        let snapshot = self.bound.current.clone();
        if self.config.preview_protocol == 2 && snapshot.is_none() {
            return Err("Selection has no admitted code identity yet".into());
        }
        inspection::annotate(
            &mut report,
            metadata,
            snapshot.as_ref().map(|s| &s.code),
            snapshot.as_ref().and_then(|s| s.module.as_deref()),
        );
        if omitted {
            report["more_components"] = true.into();
        }
        if !observation.is_object() {
            return Err("Expected inspection observation".into());
        }
        report["capture"] = observation;
        report["capture"]["code"] = serde_json::json!(snapshot.as_ref().map(|s| &s.code));
        report["capture"]["module"] =
            serde_json::json!(snapshot.as_ref().and_then(|s| s.module.as_ref()));
        report["capture"]["presentation"] =
            serde_json::json!(snapshot.as_ref().and_then(|s| s.presentation.as_ref()));
        self.selection = Some(Selection {
            area,
            target: target.into(),
            snapshot,
            report,
        });
        Ok(())
    }
    pub fn submit_selection(
        &mut self,
        area: Region,
        note: &str,
        target: &str,
    ) -> Result<PathBuf, String> {
        if self.selection.is_none() {
            return Err("Select the area again before sending".into());
        }
        self.submit(area, note, &[], target)
    }
    pub fn selected_report(&self) -> Option<&serde_json::Value> {
        self.selection.as_ref().map(|s| &s.report)
    }
    pub fn selection_description(&self) -> String {
        let Some(s) = &self.selection else {
            return "No selection".into();
        };
        let rows = s.report["components"].as_array();
        let first = rows.and_then(|rows| rows.first());
        let meta = first.map(|row| &row["metadata"]);
        let identity = first.and_then(|r| r["id"].as_str()).unwrap_or("Area only");
        let method = meta
            .and_then(|m| m["bounds_method"].as_str())
            .unwrap_or("unavailable");
        let source = meta
            .and_then(|m| m["source"]["declaration"].as_str())
            .unwrap_or("unavailable");
        let generation = |v: Option<&HostSnapshot>| {
            v.map(|s| {
                format!(
                    "{} ({})",
                    s.code.generation,
                    s.code.source_sha256.get(..12).unwrap_or("unavailable")
                )
            })
            .unwrap_or_else(|| "unavailable".into())
        };
        format!(
            "{} | selected {} / live {} | {} | source {} | {} matching events{}",
            identity,
            generation(s.snapshot.as_ref()),
            generation(self.bound.current.as_ref()),
            method,
            source,
            s.report["events"].as_array().map_or(0, Vec::len),
            if s.report["more_components"] == true {
                " | more omitted"
            } else {
                ""
            }
        )
    }
    pub fn selection_events(&self) -> String {
        let Some(s) = &self.selection else {
            return "Select a component or area first".into();
        };
        let revision = s
            .snapshot
            .as_ref()
            .and_then(|pin| pin.state_revision.as_deref())
            .unwrap_or("unavailable");
        let mut text = format!(
            "{}\nState revision {revision}. Raw state unavailable.",
            self.selection_description()
        );
        if let Some(source) = s.report["components"][0]["metadata"]["source"].as_object() {
            text.push_str(&format!(
                "\n{} {} at UTF-8 bytes {}..{} (revision {})",
                source["module"].as_str().unwrap_or(""),
                source["declaration"].as_str().unwrap_or(""),
                source["start_byte"],
                source["end_byte"],
                source["source_sha256"].as_str().unwrap_or("")
            ));
        }
        let rows = s.report["events"].as_array();
        let count = rows.map_or(0, Vec::len);
        text.push_str(&format!("\n{count} retained matching event(s)."));
        for event in rows.into_iter().flatten().rev().take(12) {
            text.push_str(&format!(
                "\n#{} {}: {}",
                event["sequence"],
                event["id"].as_str().unwrap_or(""),
                event["action"].as_str().unwrap_or("")
            ));
        }
        if count > 12 {
            text.push_str("\nOlder events omitted from view.");
        }
        text
    }
    fn phase_notice(&mut self, message: String) {
        if self.notices.len() == 32 {
            self.notices.pop_front();
        }
        self.notices.push_back(message);
    }
    pub fn next_phase(&mut self) -> Option<String> {
        self.notices.pop_front()
    }
    pub fn clear_selection(&mut self) {
        self.selection = None;
    }
    pub fn submit(
        &mut self,
        area: Region,
        note: &str,
        components: &[Component],
        target: &str,
    ) -> Result<PathBuf, String> {
        let (mut report, captured) = if let Some(selected) = &self.selection {
            if selected.area != area || selected.target != target {
                return Err("Selection changed. Capture the region again.".into());
            }
            let mut report = selected.report.clone();
            let validated = self.history.report(&self.config, area, note, &[], target)?;
            report["request"] = validated["request"].clone();
            (report, selected.snapshot.clone())
        } else {
            (
                self.history
                    .report(&self.config, area, note, components, target)?,
                None,
            )
        };
        let dir = self.directory()?;
        let sequence = protocol::next_counter(self.sequence)?;
        report["app"] = serde_json::json!(self.app);
        report["host"] = serde_json::json!(self.host);
        report["preview"] = serde_json::json!({"directory":dir,"next_file":format!("preview-{}.fluxr",self.attempt),"format":self.instructions,
            "delivery":"Write a temporary file in this directory and rename it to next_file. Read receipt-N.json for the outcome and the next filename."});
        if self.config.preview_protocol == 2 {
            let path = self.bound.report(
                &dir,
                sequence,
                self.host,
                self.attempt,
                report,
                captured.as_ref(),
            )?;
            self.sequence = sequence;
            return Ok(path);
        }
        report["preview"]["guarantee"] = "legacy_unpinned".into();
        let path = dir.join(format!("report-{sequence}.json"));
        publish(&path, &report).map_err(|e| e.to_string())?;
        self.sequence = sequence;
        Ok(path)
    }
    pub fn bind_report(&mut self, snapshot: HostSnapshot) {
        if self
            .bound
            .current
            .as_ref()
            .is_some_and(|s| s.code != snapshot.code || s.module != snapshot.module)
        {
            self.history.events.clear();
        }
        self.observe_snapshot(&snapshot);
        self.bound.current = Some(snapshot);
    }
    /// The caller can leave an outstanding simulation borrow only when work exists.
    pub fn patch_ready(&mut self) -> bool {
        if self.in_flight.is_some() {
            return false;
        }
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
        let extension = if self.config.preview_protocol == 2 {
            "json"
        } else {
            "fluxr"
        };
        dir.join(format!("preview-{}.{extension}", self.attempt))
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
        if self.config.preview_protocol != 1 {
            return Err("Version 2 requires a bound host adapter".into());
        }
        self.apply_candidate(
            |_| Err("Expected legacy source".into()),
            |s, _| apply(s).map(|_| None),
        )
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
