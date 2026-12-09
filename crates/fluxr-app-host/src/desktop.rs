//! Channel adapter between checked application exports and the native window thread.
use super::{App, invoke, work};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
#[cfg(fluxr_dev_overlay)]
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use tokio::runtime::Handle;

#[cfg(fluxr_dev_overlay)]
fn source_revision(source: &str) -> String {
    format!("{:x}", Sha256::digest(source.as_bytes()))
}

#[cfg(fluxr_dev_overlay)]
fn selection_offsets(reference: &Value, path: &str, current: &str) -> Result<[usize; 2]> {
    ensure!(
        reference["module"].as_str() == Some(path),
        "Selection belongs to another module"
    );
    ensure!(
        reference["source_sha256"].as_str() == Some(source_revision(current).as_str()),
        "Source changed. Refresh the selection before opening the declaration"
    );
    let offset = |key: &str| -> Result<usize> {
        let end = reference[key].as_u64().context("Source span unavailable")? as usize;
        let prefix = current
            .get(..end)
            .context("Source span no longer matches")?;
        Ok(prefix.encode_utf16().count() + prefix.bytes().filter(|b| *b == b'\n').count())
    };
    let span = [offset("start_byte")?, offset("end_byte")?];
    ensure!(span[0] < span[1], "Empty declaration");
    Ok(span)
}

struct Desktop {
    #[cfg(fluxr_dev_overlay)]
    development: Development,
    app: Arc<Mutex<App>>,
    runtime: Handle,
    exports: Value,
    private: PathBuf,
    state: Value,
    view: Value,
    frame: Value,
    serial: u64,
}

impl Desktop {
    fn new(app: Arc<Mutex<App>>) -> Result<Self> {
        let (exports, private) = {
            let a = app.lock().unwrap();
            (a.metadata()["desktop"].clone(), a.data.clone())
        };
        Ok(Self {
            #[cfg(fluxr_dev_overlay)]
            development: Development::new(&app)?,
            app,
            runtime: Handle::current(),
            exports,
            private,
            state: json!({}),
            view: Value::Null,
            frame: Value::Null,
            serial: 0,
        })
    }
    fn step(&self, stage: &str, input: Value) -> Result<Value> {
        let export = self.exports[stage]
            .as_str()
            .context("Missing desktop export")?;
        self.app.lock().unwrap().invoke(export, input)
    }

    fn describe(&mut self, reload: bool) -> Result<Value> {
        if reload {
            self.view = self.step("view", self.state["nav"].clone())?;
        }
        let mut frame = self.step("frame", json!({"state":self.state,"view":self.view}))?;
        frame["ack"] = json!(self.serial);
        Ok(frame)
    }

    fn render(&mut self, reload: bool, effect: &Value) -> Result<Value> {
        let frame = self.describe(reload)?;
        self.present(frame, effect)
    }

    fn present(&mut self, mut frame: Value, effect: &Value) -> Result<Value> {
        let focus = if self.frame.is_null() && effect["focus"].is_null() {
            frame["composer"].clone()
        } else {
            effect["focus"].clone()
        };
        self.frame = frame.clone();
        frame["focus"] = focus;
        if let Some(range) = effect.get("selection") {
            let control = frame["controls"]
                .as_array()
                .and_then(|cs| cs.iter().find(|c| c["id"] == range["id"]))
                .context("Missing selection target")?;
            let body = control["value"]
                .as_str()
                .context("Expected editable text")?;
            let native_offset = |key: &str| -> Result<usize> {
                let byte =
                    usize::try_from(range[key].as_u64().context("Invalid selection offset")?)?;
                let prefix = body
                    .get(..byte)
                    .context("Invalid UTF-8 selection boundary")?;
                Ok(prefix.encode_utf16().count() + prefix.bytes().filter(|b| *b == b'\n').count())
            };
            frame["selection"] = json!({"id":range["id"],"start":native_offset("start")?,"end":native_offset("end")?});
        }
        // Keep private action descriptors in the controller. Native controls receive
        // only their presentation and Windows-compatible line endings.
        for c in frame["controls"]
            .as_array_mut()
            .context("Expected native controls")?
        {
            c.as_object_mut()
                .context("Expected native control")?
                .remove("event");
            if matches!(c["kind"].as_str(), Some("multiline" | "detail"))
                && let Some(s) = c["value"].as_str()
            {
                c["value"] = json!(s.replace("\r\n", "\n").replace('\n', "\r\n"));
            }
        }
        Ok(frame)
    }

    fn error_frame(&mut self, error: anyhow::Error) -> Value {
        let message = format!("{error:#}");
        self.state["status"] = json!(message);
        match self.render(false, &Value::Null) {
            Ok(frame) => frame,
            Err(render_error) => {
                eprintln!("Desktop render: {render_error:#}");
                let detail = format!("{message}\n{render_error:#}");
                let mut fallback = json!({
                    "title": "Application error",
                    "controls": [{"id":"error", "kind":"detail", "value":detail}]
                });
                if let Some(theme) = self.frame.get("theme") {
                    fallback["theme"] = theme.clone();
                }
                fallback
            }
        }
    }

    fn action(&self, op: &Value, args: Value) -> Result<Value> {
        let name = op.as_str().context("Missing action name")?;
        ensure!(
            self.app.lock().unwrap().metadata()["public"]
                .as_array()
                .is_some_and(|ops| ops.contains(op)),
            "Unavailable action"
        );
        self.runtime.block_on(invoke(self.app.clone(), name, args))
    }

    fn result(&self, after: &Value, result: Value) -> Result<Value> {
        self.step("result",json!({"state":self.state,"project":self.view["project"],"after":after,"result":result}))
    }

    fn capture(&mut self, after: &Value, path: &Path) -> Result<()> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("Expected a file name")?;
        let request=self.step("file",json!({"project":self.view["project"],"state":self.state,"after":after,"name":name,"extension":path.extension().and_then(|s|s.to_str()).unwrap_or("")}))?;
        let mut args = request["input"].clone();
        args["base64"] = fluxr_app_host::selected_file(path, &self.private)?;
        let receipt = self.action(&request["op"], args)?;
        self.state = self.result(&request["after"], receipt)?["state"].clone();
        Ok(())
    }

    fn process(&mut self, mut input: Value) -> Result<Option<Value>> {
        #[cfg(fluxr_dev_overlay)]
        {
            if input["type"] == "dev_presented" {
                if input["generation"].as_u64() == Some(self.development.generation) {
                    let id = format!("controls-applied-{}", self.development.generation);
                    self.development.presented = Some((self.development.generation, id.clone()));
                    if let Some(mut snapshot) = self.development.observation.take() {
                        snapshot.presentation = Some(id);
                        self.development.session.bind_report(snapshot);
                    }
                }
                return Ok(None);
            }
            if input["type"] == "dev_overlay" {
                return self.development_event(&input).map(Some);
            }
            if self.development.paused.load(Ordering::Acquire) {
                return Ok(None);
            }
            if let Some(id) = input["id"].as_str() {
                self.development
                    .session
                    .event(id, input["type"].as_str().unwrap_or("event"));
            }
        }
        self.serial = self.serial.max(input["serial"].as_u64().unwrap_or(0));
        let kind = input["type"].as_str().unwrap_or("").to_owned();
        let id = if kind == "drop" {
            self.frame["drop"].as_str()
        } else {
            input["id"].as_str()
        };
        let event = if kind == "refresh" {
            json!({"action":"refresh"})
        } else {
            let Some(id) = id else { return Ok(None) };
            let Some(control) = self.frame["controls"]
                .as_array()
                .and_then(|cs| cs.iter().find(|c| c["id"] == id))
            else {
                return Ok(None);
            };
            if control["enabled"] == false || control["event"].is_null() {
                return Ok(None);
            }
            if matches!(control["kind"].as_str(), Some("input" | "multiline"))
                && (kind != "change" || !input["value"].is_string())
            {
                return Ok(None);
            }
            if control["kind"] == "multiline" {
                normalize_edit(&mut input);
            }
            control["event"].clone()
        };
        let mut effect = self.step(
            "event",
            json!({"state":self.state,"event":event,"project":self.view["project"],"input":input}),
        )?;
        for _ in 0..8 {
            self.state = effect["state"].clone();
            if let Some(request) = effect.get("request") {
                let result = self.action(&request["op"], request["input"].clone())?;
                effect = self.result(&request["after"], result)?;
                continue;
            }
            match effect["platform"].as_str() {
                Some("folder") => {
                    let path = rfd::FileDialog::new().pick_folder();
                    effect = self.result(&effect["after"], json!({"path":path}))?;
                    continue;
                }
                Some("files") => {
                    let paths: Vec<PathBuf> = if kind == "drop" {
                        serde_json::from_value(input["paths"].clone())?
                    } else {
                        let mut dialog = rfd::FileDialog::new();
                        if let Some(root) = self.view["subtitle"]
                            .as_str()
                            .map(Path::new)
                            .filter(|p| p.is_dir())
                        {
                            dialog = dialog.set_directory(root);
                        }
                        dialog.pick_files().unwrap_or_default()
                    };
                    let total = paths.len();
                    let mut added = 0usize;
                    let mut errors = Vec::new();
                    for path in paths {
                        if let Err(e) = self.capture(&effect["after"], &path) {
                            errors.push(format!(
                                "{}: {e:#}",
                                path.file_name().unwrap_or_default().to_string_lossy()
                            ));
                        } else {
                            added += 1;
                        }
                    }
                    if !errors.is_empty() {
                        self.state["status"] = json!(format!(
                            "Added {added} of {total} selected files; {} failed. Successful attachments remain in the draft.\n{}",
                            errors.len(),
                            errors.join("\n")
                        ));
                    }
                    return Ok(Some(self.render(false, &Value::Null)?));
                }
                Some(_) => bail!("Unsupported desktop operation"),
                None => {}
            }
            return match effect["refresh"].as_str() {
                Some("none") => Ok(None),
                Some(refresh @ ("data" | "view")) => {
                    let frame = self.describe(refresh == "data")?;
                    if kind == "refresh"
                        && frame == self.frame
                        && effect["focus"].is_null()
                        && effect["selection"].is_null()
                    {
                        return Ok(None);
                    }
                    self.present(frame, &effect).map(Some)
                }
                _ => bail!("Unknown desktop response"),
            };
        }
        bail!("Desktop continuation limit")
    }
}

/// Native edit controls count CRLF as two UTF-16 units. FluxR stores LF text.
fn normalize_edit(input: &mut Value) {
    let Some(raw) = input["value"].as_str() else {
        return;
    };
    if !raw.contains("\r\n") {
        return;
    }
    let raw = raw.to_owned();
    for key in ["start", "end"] {
        if let Some(pos) = input[key].as_u64() {
            let mut at = 0;
            let mut removed = 0;
            let mut previous_cr = false;
            for c in raw.chars() {
                if at >= pos {
                    break;
                }
                at += c.len_utf16() as u64;
                if c == '\n' && previous_cr {
                    removed += 1;
                }
                previous_cr = c == '\r';
            }
            input[key] = json!(pos.saturating_sub(removed));
        }
    }
    input["value"] = json!(raw.replace("\r\n", "\n"));
}

pub(super) fn run(app: Arc<Mutex<App>>, view: Option<&str>) -> Result<()> {
    let mut desktop = Desktop::new(app.clone())?;
    if let Some(view) = view {
        anyhow::ensure!(
            desktop.exports["views"]
                .as_array()
                .is_some_and(|views| views.iter().any(|value| value == view)),
            "Unknown native view {view}"
        );
        desktop.state = json!({"nav":{"view":view}});
    }
    let initial = desktop.render(true, &Value::Null)?;
    #[cfg(fluxr_dev_overlay)]
    let initial = {
        let mut initial = initial;
        initial["dev_overlay"] = desktop.development_data("Development overlay ready")?;
        initial
    };
    let title = initial["title"].as_str().unwrap_or("FluxR").to_owned();
    let (events, rx) = mpsc::channel::<Value>();
    let (frames, rx_frames) = mpsc::channel();
    let ending = events.clone();
    #[cfg(fluxr_dev_overlay)]
    let preview_control = app.lock().unwrap().dev_preview_control();
    #[cfg(fluxr_dev_overlay)]
    let paused = Some(desktop.development.paused.clone());
    let worker = tokio::spawn(work(
        app,
        Some(events.clone()),
        #[cfg(fluxr_dev_overlay)]
        paused,
    ));
    let closed = Arc::new(AtomicBool::new(false));
    let closing = closed.clone();
    #[cfg(fluxr_dev_overlay)]
    let prep_control = desktop.development.prep.control();
    let controller = std::thread::Builder::new()
        .name("FluxR desktop controller".into())
        .spawn(move || {
            loop {
                #[cfg(fluxr_dev_overlay)]
                if closing.load(Ordering::Acquire) {
                    break;
                }
                #[cfg(fluxr_dev_overlay)]
                if let Some(frame) = desktop.development_poll()
                    && frames.send(frame).is_err()
                {
                    break;
                }
                #[cfg(fluxr_dev_overlay)]
                let event = match if desktop.development.watching {
                    rx.recv_timeout(std::time::Duration::from_millis(50))
                } else {
                    rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                } {
                    Ok(event) => event,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                };
                #[cfg(not(fluxr_dev_overlay))]
                let event = match rx.recv() {
                    Ok(event) => event,
                    Err(_) => break,
                };
                if closing.load(Ordering::Acquire) || event["type"] == "shutdown" {
                    break;
                }
                let frame = match desktop.process(event) {
                    Ok(Some(v)) => v,
                    Ok(None) => continue,
                    Err(error) => desktop.error_frame(error),
                };
                if frames.send(frame).is_err() {
                    break;
                }
            }
            #[cfg(fluxr_dev_overlay)]
            desktop.close_previews();
        })?;
    #[cfg(fluxr_dev_overlay)]
    let result = fluxr_win32::run_with_preview_cancel(&title, initial, events, rx_frames, || {
        prep_control.cancel()
            | preview_control
                .active()
                .is_some_and(|attempt| attempt.cancel())
    });
    #[cfg(not(fluxr_dev_overlay))]
    let result = fluxr_win32::run(&title, initial, events, rx_frames);
    closed.store(true, Ordering::Release);
    #[cfg(fluxr_dev_overlay)]
    {
        prep_control.cancel();
        if let Some(active) = preview_control.active() {
            active.cancel();
        }
    }
    worker.abort();
    let _ = ending.send(json!({"type":"shutdown"}));
    #[cfg(fluxr_dev_overlay)]
    let _ = controller.join();
    #[cfg(not(fluxr_dev_overlay))]
    drop(controller);
    result
}

#[cfg(fluxr_dev_overlay)]
enum PreviewOrigin {
    Inbox(fluxr::dev_overlay::Delivery),
    Editor { previous: String },
    Reload { request: u64 },
}
#[cfg(fluxr_dev_overlay)]
struct PreviewJob {
    origin: PreviewOrigin,
    path: String,
    generation: u64,
}
#[cfg(fluxr_dev_overlay)]
struct Linked {
    program: fluxr_app_host::DevPrepared,
    source: String,
    digest: String,
    native_digest: String,
}
#[cfg(fluxr_dev_overlay)]
struct Development {
    prep: fluxr::native_preview_worker::Worker<PreviewJob, Linked>,
    observation: Option<fluxr::dev_overlay::HostSnapshot>,
    presented: Option<(u64, String)>,
    captured_module: Option<String>,
    watching: bool,
    session: fluxr::dev_overlay::Session,
    source_path: String,
    generation: u64,
    loaded_source: Option<(String, String)>,
    paused: Arc<AtomicBool>,
}
#[cfg(fluxr_dev_overlay)]
impl Development {
    fn new(app: &Arc<Mutex<App>>) -> Result<Self> {
        let app = app.lock().unwrap();
        let source_path = app.metadata()["modules"]
            .as_array()
            .and_then(|modules| modules.first())
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let config = fluxr::dev_overlay::Config::load().map_err(anyhow::Error::msg)?;
        let instructions = Self::instructions(&app.bundle, &source_path);
        let session = fluxr::dev_overlay::Session::new(
            config,
            app.bundle.display().to_string(),
            "native-windows",
            instructions,
        );
        Ok(Self {
            prep: Default::default(),
            observation: None,
            presented: None,
            captured_module: None,
            watching: false,
            generation: 1,
            session,
            source_path,
            loaded_source: None,
            paused: Arc::new(AtomicBool::new(false)),
        })
    }
    fn load_source(&mut self, app: &App, path: &str) -> Result<(String, String)> {
        // dev_source reads the admitted running snapshot, never the editable path on disk.
        let source = app.dev_source(path).with_context(|| {
            format!("Cannot load module {path}; select a module from the running bundle")
        })?;
        let revision = source_revision(&source);
        self.source_path = path.to_owned();
        self.loaded_source = Some((path.to_owned(), revision.clone()));
        Ok((source, revision))
    }
    fn snapshot(
        app: &App,
        path: &str,
        generation: u64,
    ) -> Result<fluxr::dev_overlay::HostSnapshot> {
        use fluxr::dev_overlay::{HostSnapshot, executable_digest, protocol::*};
        let source = app.dev_source(path)?;
        Ok(HostSnapshot {
            code: CodePin {
                generation,
                source_sha256: source_revision(&source),
                native_digest: fluxr::structured::SourceDocument::parse(&source)?.native_digest,
                compiler_sha256: executable_digest().map_err(anyhow::Error::msg)?,
            },
            module: Some(path.into()),
            state_revision: None,
            presentation: None,
            format: PayloadFormat::ModuleSource,
        })
    }
    fn instructions(bundle: &Path, module: &str) -> String {
        format!(
            "Native desktop bundle: {}. Selected source: {module}. Agent preview file is UTF-8: first line `module <bundle-relative module path>`, then a newline and the complete checked FluxR source for that module. For this request begin with `module {module}`. The header pins each patch to its own module even if another report is sent. The remaining source graph stays pinned. Existing exports must survive; view/frame rendering requires read-only SQL and no external effects. Native frame validation precedes replacement. Database state, services and source files are retained. For target=overlay, consolidate edits in crates/fluxr-win32/src/windows/overlay.rs and crates/fluxr-app-host/src/desktop.rs, or FLUXR_OVERLAY_CONFIG; native Rust changes require rebuilding and cannot be injected as FluxR.",
            bundle.display()
        )
    }
}

#[cfg(fluxr_dev_overlay)]
impl Desktop {
    fn development_module(&self, path: &str) -> Result<()> {
        ensure!(
            self.app.lock().unwrap().metadata()["modules"]
                .as_array()
                .is_some_and(|modules| modules.iter().any(|module| module.as_str() == Some(path))),
            "Unknown bundle module {path}; select a module from the running bundle"
        );
        Ok(())
    }
    fn development_data(&self, status: &str) -> Result<Value> {
        let c = &self.development.session.config;
        let data = json!({"pause_key":c.pause_key,"history_limit":c.history_limit,"note_limit":c.note_limit,
            "capture_generation":self.development.generation,"touch_keyboard":c.touch_keyboard,"status":status,"source_path":self.development.source_path});
        Ok(data)
    }
    fn development_frame(&mut self, status: &str) -> Result<Value> {
        let mut frame = self.present(self.frame.clone(), &Value::Null)?;
        frame["dev_overlay"] = self.development_data(status)?;
        let phases: Vec<_> = std::iter::from_fn(|| self.development.session.next_phase()).collect();
        if !phases.is_empty() {
            frame["dev_overlay"]["phases"] = json!(phases);
        }
        Ok(frame)
    }
    fn admit_linked(&mut self, program: fluxr_app_host::DevPrepared) -> Result<()> {
        let exports = self.exports.clone();
        let state = self.state.clone();
        let serial = self.serial;
        let mut app = self.app.lock().unwrap();
        let next = fluxr::dev_overlay::protocol::next_counter(self.development.generation)
            .map_err(anyhow::Error::msg)?;
        let (view, frame) = app.dev_admit(program, &self.development.prep.fence(), |app| {
            let view = app.invoke(
                exports["view"].as_str().context("Missing view export")?,
                state["nav"].clone(),
            )?;
            let mut frame = app.invoke(
                exports["frame"].as_str().context("Missing frame export")?,
                json!({"state":state,"view":view}),
            )?;
            ensure!(
                frame["close"] != true,
                "Preview may not close the live desktop"
            );
            frame["ack"] = json!(serial);
            fluxr_win32::validate_frame(&frame)?;
            Ok((view, frame))
        })?;
        self.development.generation = next;
        self.development.presented = None;
        self.view = view;
        self.frame = frame;
        Ok(())
    }
    fn development_event(&mut self, input: &Value) -> Result<Value> {
        self.development.paused.store(
            input["paused"].as_bool().unwrap_or(false),
            Ordering::Release,
        );
        let action = input["action"].as_str().unwrap_or("");
        let id = match action {
            "capture" => "overlay.capture",
            "pause" | "open" => "overlay.pause",
            "send" => "overlay.note",
            _ => "overlay.source",
        };
        self.development.session.event(id, action);
        let mut source_reply = matches!(action, "code" | "reload" | "selected_source").then(|| {
            json!({
                "request":input["load_request"], "path":input["source_path"]
            })
        });

        let outcome = (|| -> Result<String> {
            match action {
                "events" => Ok(self.development.session.selection_events()),
                "capture" => {
                    use fluxr::dev_overlay::{Component, inspection::*};
                    self.development.captured_module = None;
                    self.development.session.clear_selection();
                    let module = input["source_path"].as_str().context("Select a module")?;
                    self.development_module(module)?;
                    let target = input["target"].as_str().unwrap_or("app");
                    ensure!(
                        input["capture_generation"].as_u64() == Some(self.development.generation),
                        "Presentation changed. Select again"
                    );
                    let area = serde_json::from_value(input["region"].clone())?;
                    let rows: Vec<Component> = serde_json::from_value(input["components"].clone())?;
                    let app = self.app.lock().unwrap();
                    let source = if self.development.session.config.preview_protocol == 2 {
                        let mut pin =
                            Development::snapshot(&app, module, self.development.generation)?;
                        pin.presentation = self
                            .development
                            .presented
                            .as_ref()
                            .filter(|(g, _)| *g == pin.code.generation)
                            .map(|(_, id)| id.clone());
                        let source = if target == "app" {
                            let doc = fluxr::structured::SourceDocument::parse_named(
                                module,
                                &app.dev_source(module)?,
                            )
                            .ok();
                            doc.as_ref()
                                .zip(self.exports["frame"].as_str())
                                .and_then(|(d, n)| SourceRef::producer(module, d, n, &pin.code))
                        } else {
                            None
                        };
                        self.development.session.bind_report(pin);
                        source
                    } else {
                        None
                    };
                    let metadata = rows
                        .iter()
                        .map(|c| {
                            let mut m = Metadata::new(Stability::Stable, BoundsMethod::ClientRect);
                            m.source = source.clone();
                            (c.id.clone(), m)
                        })
                        .collect();
                    self.development.session.capture_selection(area,&rows,target,&metadata,
                        json!({"viewport":input["viewport"],"presentation_generation":self.development.generation}),
                        input["more_components"]==true).map_err(anyhow::Error::msg)?;
                    self.development.captured_module = Some(module.into());
                    Ok("Selection captured".into())
                }
                "open" | "pause" => Ok(if self.development.paused.load(Ordering::Acquire) {
                    "Application paused"
                } else {
                    "Application running"
                }
                .into()),
                "code" | "reload" | "selected_source" => {
                    input["load_request"]
                        .as_u64()
                        .context("Missing source load request identity")?;
                    let path = input["source_path"]
                        .as_str()
                        .context("Missing source module")?;
                    self.development_module(path)?;
                    if action == "reload" {
                        self.development.source_path = path.to_owned();
                        let request = input["load_request"].as_u64().unwrap();
                        self.start_preview(
                            path.to_owned(),
                            None,
                            PreviewOrigin::Reload { request },
                        )?;
                        source_reply = None;
                        return Ok("Preparing bundle reload".into());
                    }
                    let admitted = self.app.lock().unwrap();
                    if action == "selected_source" {
                        let report = self
                            .development
                            .session
                            .selected_report()
                            .context("Select a component first")?;
                        let reference = &report["components"][0]["metadata"]["source"];
                        let current = admitted.dev_source(path)?;
                        source_reply.as_mut().unwrap()["selection"] =
                            json!(selection_offsets(reference, path, &current)?);
                    }
                    let (source, revision) = self.development.load_source(&admitted, path)?;
                    let reply = source_reply.as_mut().unwrap();
                    reply["source"] = json!(source);
                    reply["revision"] = json!(revision);
                    Ok(if action == "reload" {
                        "Checked bundle reloaded from disk; selected module loaded; state retained"
                    } else {
                        "Running module source loaded; ready for preview"
                    }
                    .into())
                }
                "send" => {
                    let path = input["source_path"]
                        .as_str()
                        .context("Missing source module")?
                        .to_owned();
                    self.development_module(&path)?;
                    ensure!(
                        self.development.captured_module.as_deref() == Some(path.as_str()),
                        "Select the region for this module first"
                    );
                    self.development.source_path = path;
                    let target = input["target"].as_str().unwrap_or("app");
                    let area = serde_json::from_value(input["region"].clone())?;
                    let note = input["note"].as_str().context("Missing request")?;
                    self.development
                        .session
                        .set_instructions(Development::instructions(
                            &self.app.lock().unwrap().bundle,
                            &self.development.source_path,
                        ));
                    let report = self
                        .development
                        .session
                        .submit_selection(area, note, target)
                        .map_err(anyhow::Error::msg)?;
                    self.development.watching = true;
                    Ok(format!("Report saved: {}", report.display()))
                }
                "preview" => {
                    ensure!(
                        input["target"] != "overlay",
                        "Native overlay edits require rebuilding; send an overlay report for the agent"
                    );
                    let path = input["source_path"]
                        .as_str()
                        .context("Missing source module")?
                        .to_owned();
                    let revision = input["buffer_revision"]
                        .as_str()
                        .context("Load a module before previewing")?;
                    ensure!(
                        self.development.loaded_source.as_ref()
                            == Some(&(path.clone(), revision.to_owned())),
                        "Preview does not match the loaded module identity; Load selected module first"
                    );
                    let source = input["source"].as_str().context("Missing FluxR source")?;
                    ensure!(
                        source_revision(&self.app.lock().unwrap().dev_source(&path)?) == revision,
                        "Loaded source is stale"
                    );
                    self.start_preview(
                        path,
                        Some(source.to_owned()),
                        PreviewOrigin::Editor {
                            previous: revision.to_owned(),
                        },
                    )?;
                    Ok("Preparing checked preview".into())
                }
                _ => bail!("Unknown development overlay operation"),
            }
        })();
        let resume = action == "send" && outcome.is_ok();
        if resume {
            self.development.paused.store(false, Ordering::Release);
        }
        let status = match outcome {
            Ok(status) => status,
            Err(error) => format!("Rejected: {error:#}"),
        };
        let mut frame = self.development_frame(&status)?;
        if action == "events" {
            frame["dev_overlay"]["inspection_events"] = json!(status);
        }
        if action == "capture" {
            let session = &self.development.session;
            let source = session
                .selected_report()
                .map(|r| &r["components"][0]["metadata"]["source"]);
            frame["dev_overlay"]["selection_detail"] =
                json!({"description":session.selection_description(),"source":source});
        }
        if let Some(reply) = source_reply {
            frame["dev_overlay"]["source_load"] = reply;
        }
        frame["dev_overlay"]["resume"] = json!(resume);
        if action == "send" {
            frame["dev_overlay"]["send_failed"] = json!(!resume);
        }
        Ok(frame)
    }
    fn start_preview(
        &mut self,
        path: String,
        source: Option<String>,
        origin: PreviewOrigin,
    ) -> Result<()> {
        use fluxr::dev_overlay::protocol::{ErrorCode, Problem};
        let capture = self.app.lock().unwrap().dev_capture();
        let job = PreviewJob {
            origin,
            path: path.clone(),
            generation: self.development.generation,
        };
        let result = self.development.prep.start(job, move |_| {
            let run = (|| -> Result<Linked> {
                let program = capture.prepare(&path, source.as_deref())?;
                let source = program.source(&path)?.to_owned();
                let digest = source_revision(&source);
                let native_digest =
                    fluxr::structured::SourceDocument::parse(&source)?.native_digest;
                Ok(Linked {
                    program,
                    source,
                    digest,
                    native_digest,
                })
            })();
            run.map_err(|e| Problem::new(ErrorCode::Validation, &format!("{e:#}")))
        });
        if let Err((job, error)) = result {
            let message = error.message.clone();
            if let PreviewOrigin::Inbox(d) = job.origin {
                let _ = self.development.session.finish_candidate(d, Err(error));
            }
            bail!(message)
        }
        self.development.watching = true;
        Ok(())
    }

    fn finish_preview(
        &mut self,
        job: PreviewJob,
        linked: std::result::Result<Linked, fluxr::dev_overlay::protocol::Problem>,
    ) -> Option<Value> {
        use fluxr::dev_overlay::{HostSnapshot, protocol::*};
        let mut load = None;
        let mut accepted = None;
        let mut token = None;
        let result = (|| {
            let linked = linked?;
            if self.development.generation != job.generation {
                return Err(Problem::new(
                    ErrorCode::StaleCode,
                    "Code changed during preview preparation",
                ));
            }
            let mut pin = None;
            if let PreviewOrigin::Inbox(d) = &job.origin {
                if d.request().is_some() {
                    let live = Development::snapshot(
                        &self.app.lock().unwrap(),
                        &job.path,
                        self.development.generation,
                    )
                    .map_err(|e| Problem::new(ErrorCode::Unsupported, &e.to_string()))?;
                    d.recheck(&live)?;
                    pin = Some(CodePin {
                        generation: next_counter(live.code.generation)
                            .map_err(|e| Problem::new(ErrorCode::ResourceLimit, &e))?,
                        source_sha256: linked.digest.clone(),
                        native_digest: linked.native_digest,
                        compiler_sha256: live.code.compiler_sha256,
                    });
                }
                d.mark_prepared()
                    .map_err(|e| Problem::new(ErrorCode::Delivery, &e))?;
            }
            self.development.prep.fence().check()?;
            self.admit_linked(linked.program).map_err(|e| {
                let s = e.to_string();
                let kind = if s.starts_with("stale_code") {
                    ErrorCode::StaleCode
                } else if s.contains("cancelled") {
                    ErrorCode::Cancelled
                } else if s.contains("resource_limit") {
                    ErrorCode::ResourceLimit
                } else {
                    ErrorCode::Validation
                };
                Problem::new(kind, &s)
            })?;
            match &job.origin {
                PreviewOrigin::Editor { previous } => {
                    if self.development.loaded_source.as_ref()
                        == Some(&(job.path.clone(), previous.clone()))
                    {
                        self.development.loaded_source =
                            Some((job.path.clone(), linked.digest.clone()));
                    }
                    accepted = Some(
                        json!({"path":job.path,"previous_revision":previous,"revision":linked.digest,"source":linked.source}),
                    );
                }
                PreviewOrigin::Reload { request } => {
                    if self.development.source_path == job.path {
                        self.development.loaded_source =
                            Some((job.path.clone(), linked.digest.clone()));
                    }
                    load = Some(
                        json!({"request":request,"path":job.path,"revision":linked.digest,"source":linked.source}),
                    );
                }
                PreviewOrigin::Inbox(_) => {}
            }
            token = Some(self.development.generation);
            self.development.observation = pin.as_ref().map(|code| HostSnapshot {
                code: code.clone(),
                module: Some(job.path.clone()),
                state_revision: None,
                presentation: None,
                format: PayloadFormat::ModuleSource,
            });
            Ok(pin)
        })();
        self.development.prep.settle();
        let status = match job.origin {
            PreviewOrigin::Inbox(d) => self.development.session.finish_candidate(d, result),
            PreviewOrigin::Reload { request } => {
                if load.is_none() {
                    load = Some(json!({"request":request,"path":job.path}));
                }
                result.map(|_| ()).map_err(|p| p.message)
            }
            PreviewOrigin::Editor { .. } => result.map(|_| ()).map_err(|p| p.message),
        };
        let status = status.map_or_else(
            |e| format!("Preview rejected: {e}"),
            |_| "Checked preview activated; state retained".into(),
        );
        let mut frame = self.development_frame(&status).ok()?;
        frame["dev_overlay"]["outcome"] = json!(status);
        if let Some(v) = load {
            frame["dev_overlay"]["source_load"] = v;
        }
        if let Some(v) = accepted {
            frame["dev_overlay"]["source_accepted"] = v;
        }
        if let Some(v) = token {
            frame["dev_overlay"]["present_generation"] = v.into();
        }
        Some(frame)
    }
    fn development_poll(&mut self) -> Option<Value> {
        use fluxr::dev_overlay::protocol::{ErrorCode, Problem};
        if let Some((job, result)) = self.development.prep.take() {
            return self.finish_preview(job, result);
        }
        if self.development.prep.pending() || !self.development.session.patch_ready() {
            return None;
        }
        let generation = self.development.generation;
        let app = self.app.clone();
        let started = self.development.session.begin_candidate(|r| {
            Development::snapshot(
                &app.lock().unwrap(),
                r.module.as_deref().ok_or("Missing module")?,
                generation,
            )
            .map_err(|e| e.to_string())
        });
        let status = match started {
            Ok(Some(d)) => {
                let parsed = if let Some(r) = d.request() {
                    r.module.clone().map(|path| (path, r.payload.clone()))
                } else {
                    d.payload().split_once('\n').and_then(|(header, src)| {
                        header
                            .trim_end_matches('\r')
                            .strip_prefix("module ")
                            .filter(|s| !s.is_empty())
                            .map(|path| (path.into(), src.into()))
                    })
                };
                if let Some((path, source)) = parsed {
                    self.start_preview(path, Some(source), PreviewOrigin::Inbox(d))
                        .map_or_else(|e| e.to_string(), |_| "Preparing agent preview".into())
                } else {
                    let error = Problem::new(
                        ErrorCode::InvalidRequest,
                        "Expected module header and source",
                    );
                    let _ = self.development.session.finish_candidate(d, Err(error));
                    "Invalid module payload".into()
                }
            }
            Ok(None) => "Receipt replayed".into(),
            Err(e) => format!("Preview rejected: {e}"),
        };
        self.development_frame(&status).ok()
    }
    fn close_previews(&mut self) {
        if let Some(job) = self.development.prep.close()
            && let PreviewOrigin::Inbox(d) = job.origin
        {
            use fluxr::dev_overlay::protocol::*;
            let _ = self
                .development
                .session
                .finish_candidate(d, Err(Problem::new(ErrorCode::Cancelled, "Desktop closed")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(fluxr_dev_overlay)]
    #[test]
    fn source_loading_tracks_the_running_module_and_failed_loads_do_not_poison_it() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let bundle = temporary.path().join("bundle");
        std::fs::create_dir(&bundle)?;
        std::fs::write(
            bundle.join("app.json"),
            r#"{"modules":["a.fluxr","b.fluxr"]}"#,
        )?;
        let a = "fluxr 1\npub init 1 arg uint uint ret 0u\n";
        let b = "fluxr 1\npub second 1 arg uint uint ret 1u\n";
        std::fs::write(bundle.join("a.fluxr"), a)?;
        std::fs::write(bundle.join("b.fluxr"), b)?;
        let mut app = App::open(&bundle, &temporary.path().join("data"))?;
        let mut development = Development {
            captured_module: None,
            prep: Default::default(),
            observation: None,
            presented: None,
            watching: false,
            generation: 1,
            session: fluxr::dev_overlay::Session::new(
                fluxr::dev_overlay::Config::default(),
                bundle.display().to_string(),
                "native-windows",
                String::new(),
            ),
            source_path: String::new(),
            loaded_source: None,
            paused: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(
            development.load_source(&app, "a.fluxr")?,
            (a.to_owned(), source_revision(a))
        );
        assert_eq!(
            development.load_source(&app, "b.fluxr")?,
            (b.to_owned(), source_revision(b))
        );
        assert!(development.load_source(&app, "unknown.fluxr").is_err());
        assert_eq!(development.source_path, "b.fluxr");
        assert_eq!(
            development.loaded_source,
            Some(("b.fluxr".into(), source_revision(b)))
        );

        let before = Development::snapshot(&app, "b.fluxr", 1)?;
        assert_eq!(before.code.source_sha256, source_revision(b));
        // Loading reads the running snapshot, while Reload bundle admits authored disk changes.
        let authored = b.replace("ret 1u", "ret 2u");
        std::fs::write(bundle.join("b.fluxr"), &authored)?;
        assert_eq!(development.load_source(&app, "b.fluxr")?.0, b);
        assert!(
            app.dev_replace("b.fluxr", Some("fluxr 1\npub broken"), |_| Ok(()))
                .is_err()
        );
        assert_eq!(app.dev_source("b.fluxr")?, b);
        app.dev_replace("b.fluxr", None, |_| Ok(()))?;
        assert_eq!(development.load_source(&app, "b.fluxr")?.0, authored);
        let after = Development::snapshot(&app, "b.fluxr", 2)?;
        use fluxr::dev_overlay::{Region, protocol::*};
        development.session.config.preview_protocol = 2;
        development.session.config.report_dir = temporary.path().into();
        development.session.bind_report(before);
        let path = development
            .session
            .submit(Region::from_points((0., 0.), (2., 2.)), "move", &[], "app")
            .map_err(anyhow::Error::msg)?;
        let dir = path.parent().unwrap();
        let Message::Report(report) =
            Message::decode(&std::fs::read(path.clone())?).map_err(anyhow::Error::msg)?
        else {
            panic!()
        };
        let r = Request {
            session: report.session,
            report: report.report,
            attempt: 1,
            candidate: "late edit".into(),
            module: report.module,
            expected_code: report.code,
            state: StatePolicy::CodeIndependent {},
            payload_format: PayloadFormat::ModuleSource,
            payload: b.into(),
            payload_sha256: source_revision(b),
        };
        std::fs::write(
            dir.join("preview-1.json"),
            Message::Request(r).encode().map_err(anyhow::Error::msg)?,
        )?;
        assert!(
            development
                .session
                .apply_candidate(
                    |_| Ok(after.clone()),
                    |_, _| panic!("stale editor source must not publish")
                )
                .is_err()
        );
        let Message::Receipt(receipt) =
            Message::decode(&std::fs::read(dir.join("receipt-1.json"))?)
                .map_err(anyhow::Error::msg)?
        else {
            panic!()
        };
        assert_eq!(receipt.error.unwrap().code, ErrorCode::StaleCode);
        assert_eq!(after.code.source_sha256, source_revision(&authored));
        Ok(())
    }

    #[test]
    fn normalized_caret_counts_utf16_units_with_newlines_and_emoji() {
        let mut e = json!({"value":"🙂\r\na\r\nb","start":4,"end":8});
        normalize_edit(&mut e);
        assert_eq!(
            e,
            json!({"value":"🙂\na\nb","start":3,"end":6})
        );
    }
}

#[cfg(all(test, fluxr_dev_overlay))]
#[test]
fn inspector_navigation_requires_matching_module_bytes_and_utf8_boundaries() {
    let source = "a\n\u{1f642}b";
    let mut loc = json!({"module":"scene","source_sha256":source_revision(source),"start_byte":2,"end_byte":6});
    assert_eq!(selection_offsets(&loc, "scene", source).unwrap(), [3, 5]);
    assert!(selection_offsets(&loc, "other", source).is_err());
    assert!(selection_offsets(&loc, "scene", "a\nother").is_err());
    loc["end_byte"] = 3.into();
    assert!(selection_offsets(&loc, "scene", source).is_err());
}
