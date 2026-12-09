use super::{
    Mix, Mixer, WindowRequest,
    application_error::Context,
    application_peer::{Peer, PeerRequest},
    application_service::Service,
    audio, canvas,
    frame_plan::PreparedFrame,
    geometry::Geometry,
    heightfield::Heightfield,
    inspection, mesh,
};
use crate::structured::{Invocation, Limits, Module, Value, Workspace};
use macroquad::prelude::*;
use serde::Deserialize;
use serde_json::json;
use std::{
    cell::RefCell,
    error::Error,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

#[cfg(fluxr_dev_overlay)]
#[path = "application_preview.rs"]
mod preview;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const GEOMETRY_LIMITS: Limits = Limits {
    instructions: 80_000_000,
    cells: 12_000_000,
    frames: 64,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    program: PathBuf,
    titles: PathBuf,
    text: TextCatalog,
    assets: PathBuf,
    font: Option<PathBuf>,
    audio: Option<PathBuf>,
    meshes: Option<PathBuf>,
    field_textures: Option<Vec<PathBuf>>,
    #[serde(default)]
    keyboard: bool,
    #[serde(default)]
    clock: bool,
    #[serde(default)]
    scene_geometry: bool,
    frame_instructions: Option<u64>,
    frame_cells: Option<usize>,
    service: Option<PathBuf>,
    peer_key_env: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TextCatalog {
    File(PathBuf),
    Sources(Vec<TextSource>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextSource {
    path: PathBuf,
    #[serde(default)]
    columns: Vec<usize>,
}

pub(super) fn child(root: &Path, path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err("application paths must be relative to their manifest".into());
    }
    Ok(root.join(path))
}

pub(super) fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    super::asset_data::record_source_access();
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} exceeds the application file size limit", path.display()).into());
    }
    Ok(bytes)
}

pub struct Application {
    #[cfg(fluxr_dev_overlay)]
    source_path: PathBuf,
    #[cfg(fluxr_dev_overlay)]
    source_digest: Option<String>,
    module: Module,
    window: WindowRequest,
    labels: Vec<String>,
    font: Option<Vec<u8>>,
    audio: Option<PathBuf>,
    assets: PathBuf,
    meshes: Vec<mesh::Source>,
    field_textures: Option<Vec<PathBuf>>,
    keyboard: bool,
    clock: bool,
    scene_geometry: bool,
    frame_limits: Limits,
    service: Option<Service>,
    peer_key_env: Option<String>,
}

impl Application {
    /// Compile the exact assembled compact source and retain its development identity.
    pub fn load_source(
        path: &Path,
        read_source: impl FnOnce(&Path) -> Result<String>,
    ) -> Result<Self> {
        #[cfg(fluxr_dev_overlay)]
        let mut digest = None;
        let app = Self::load(path, |path| {
            let source = read_source(path)?;
            let module = Module::compile_compact(&source)?;
            #[cfg(fluxr_dev_overlay)]
            {
                digest = Some(crate::dev_overlay::protocol::sha256(source.as_bytes()));
            }
            Ok(module)
        })?;
        #[cfg(fluxr_dev_overlay)]
        let app = Self {
            source_digest: digest,
            ..app
        };
        Ok(app)
    }
    pub fn load(path: &Path, load_module: impl FnOnce(&Path) -> Result<Module>) -> Result<Self> {
        let manifest: Manifest = serde_json::from_slice(&read(path, 16384)?)?;
        let mut frame_limits = Limits::default();
        frame_limits.instructions = manifest
            .frame_instructions
            .unwrap_or(frame_limits.instructions);
        frame_limits.cells = manifest.frame_cells.unwrap_or(frame_limits.cells);
        if !(1..=1_000_000).contains(&frame_limits.instructions)
            || !(1..=1_000_000).contains(&frame_limits.cells)
        {
            return Err("application frame budget is outside host limits".into());
        }
        let root = path.parent().unwrap_or_else(|| Path::new("."));
        let module = load_module(&child(root, &manifest.program)?)?;
        let lines = |path: &Path| -> Result<Vec<String>> {
            let text = String::from_utf8(read(&child(root, path)?, 262144)?)?;
            Ok(text.lines().map(str::to_owned).collect())
        };
        let titles = lines(&manifest.titles)?;
        let refs = titles.iter().map(String::as_str).collect::<Vec<_>>();
        let window = WindowRequest::project(&module, "open_window", &refs)?;
        let audio = manifest.audio.map(|path| child(root, &path)).transpose()?;
        if window.audio_enabled() && audio.is_none() {
            return Err("application requested audio without a catalog".into());
        }
        let assets = child(root, &manifest.assets)?;
        let labels = match manifest.text {
            TextCatalog::File(path) => lines(&path)?,
            TextCatalog::Sources(sources) => {
                let mut labels = Vec::new();
                for source in sources {
                    for line in lines(&source.path)? {
                        if source.columns.is_empty() {
                            labels.push(line);
                        } else {
                            let fields = line.split('\t').collect::<Vec<_>>();
                            for column in &source.columns {
                                labels.push(
                                    fields
                                        .get(*column)
                                        .ok_or("missing text column")?
                                        .to_string(),
                                );
                            }
                        }
                    }
                }
                labels
            }
        };
        let meshes = manifest
            .meshes
            .map(|path| {
                lines(&path)?
                    .iter()
                    .map(|row| {
                        let mut fields = row.split('\t');
                        let path = child(&assets, Path::new(fields.next().unwrap_or_default()))?;
                        let mut clips = Vec::new();
                        let mut anchors = Vec::new();
                        for field in fields {
                            if let Some(anchor) = field.strip_prefix("@anchor=") {
                                anchors.push(anchor.to_owned());
                            } else {
                                clips.push(field.to_owned());
                            }
                        }
                        if clips.len() > 32
                            || clips.iter().any(String::is_empty)
                            || anchors.len() > 2
                        {
                            return Err("invalid mesh clip catalog row".into());
                        }
                        Ok(mesh::Source {
                            path,
                            clips,
                            anchors,
                        })
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let field_textures = manifest
            .field_textures
            .map(|paths| {
                if paths.len() > 16 {
                    return Err("too many heightfield textures".into());
                }
                paths
                    .iter()
                    .map(|path| child(&assets, path))
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        Ok(Self {
            #[cfg(fluxr_dev_overlay)]
            source_digest: None,
            #[cfg(fluxr_dev_overlay)]
            source_path: std::path::absolute(child(root, &manifest.program)?)?,
            module,
            window,
            labels,
            font: manifest
                .font
                .map(|path| read(&child(root, &path)?, 4194304))
                .transpose()?,
            audio,
            assets,
            meshes,
            field_textures,
            keyboard: manifest.keyboard,
            clock: manifest.clock,
            scene_geometry: manifest.scene_geometry,
            frame_limits,
            service: manifest
                .service
                .map(|path| Service::load(&child(root, &path)?))
                .transpose()?,
            peer_key_env: manifest.peer_key_env,
        })
    }

    pub fn run(self, args: Vec<Value>, captures: Option<&Path>) -> Result<()> {
        self.run_with_peer(args, captures, None)
    }

    pub fn run_with_peer(
        self,
        args: Vec<Value>,
        captures: Option<&Path>,
        peer: Option<PeerRequest>,
    ) -> Result<()> {
        let context = Rc::new(RefCell::new(Context::default()));
        let mut program = Program {
            context: context.clone(),
            module: self.module,
            workspace: Workspace::default(),
            keyboard: self.keyboard,
            clock: self.clock,
            scene_geometry: self.scene_geometry,
            samples: self.window.samples,
            frame_limits: self.frame_limits,
        };
        let args = Value::List(Arc::new(args));
        let peer = peer
            .map(|request| {
                let key = self
                    .peer_key_env
                    .as_deref()
                    .ok_or("application does not declare a peer effect")?;
                Peer::start(program.module.clone(), request, key, args.clone())
            })
            .transpose()?;
        let state = if let Some(peer) = &peer {
            program.invoke("app_peer_scene", &[Value::I64(peer.slot), args.clone()])?
        } else {
            program.invoke("app_init", std::slice::from_ref(&args))?
        };
        let fields = if self.field_textures.is_some() && !self.scene_geometry {
            let value = program.invoke_with("app_fields", &[args], GEOMETRY_LIMITS)?;
            let Value::List(fields) = value else {
                return Err("expected an application heightfield list".into());
            };
            if fields.len() > 8 {
                return Err("too many application heightfields".into());
            }
            Some(fields)
        } else {
            None
        };
        let inspector = captures
            .map(inspection::Inspection::open)
            .transpose()?
            .map(Rc::new);
        let audio = self.audio.filter(|_| self.window.audio_enabled());
        let closing_inspector = inspector.clone();
        let closing_context = context.clone();
        let result = self.window.open_result(32768, async move {
            let result: Result<()> = async {
                context.borrow_mut().stage("font_prepare");
                let font = self
                    .font
                    .as_deref()
                    .map(load_ttf_font_from_bytes)
                    .transpose()?;
                context.borrow_mut().stage("audio_prepare");
                let mut mixer = match audio {
                    Some(path) => Some(
                        Mixer::load(&path, &self.assets)
                            .await?
                            .ok_or("audio catalog is missing")?,
                    ),
                    None => None,
                };
                context.borrow_mut().stage("texture_prepare");
                let mut texture_charge = super::asset_data::Charge::default();
                let textures = self
                    .field_textures
                    .unwrap_or_default()
                    .into_iter()
                    .map(|path| -> Result<_> {
                        let (cpu, charge) = super::asset_data::import_file(
                            path,
                            super::asset_data::Format::Texture,
                        )?;
                        texture_charge = texture_charge
                            .checked_add(charge)
                            .ok_or("texture budget overflow")?;
                        if texture_charge.cpu > 512 << 20 || texture_charge.device > 128 << 20 {
                            return Err("aggregate texture budget".into());
                        }
                        let super::asset_data::CpuAsset::Texture(image) = cpu else {
                            unreachable!()
                        };
                        Ok(image.upload())
                    })
                    .collect::<Result<Vec<_>>>()?;
                context.borrow_mut().stage("geometry_prepare");
                let mut geometry = Geometry::default();
                if let Some(fields) = fields {
                    for field in fields.iter() {
                        geometry.fields.push(Heightfield::load(field, &textures)?);
                    }
                }
                let mut meshes = mesh::Catalog::new(self.meshes, geometry, textures);
                meshes.preload()?;
                run_frames(
                    program,
                    state,
                    &self.labels,
                    font.as_ref(),
                    mixer.as_mut(),
                    &mut meshes,
                    Connections {
                        #[cfg(fluxr_dev_overlay)]
                        source_path: self.source_path,
                        #[cfg(fluxr_dev_overlay)]
                        source_digest: self.source_digest,
                        inspector: inspector.clone(),
                        service: if peer.is_none() { self.service } else { None },
                        peer,
                    },
                )
                .await
            }
            .await;
            let result = result.map_err(|cause| {
                let mut fault = context.borrow().fault(cause);
                // Snapshot the primary message before adding delivery failures.
                let terminal = inspection::Terminal::fault(&fault);
                let queued = inspector
                    .as_ref()
                    .map(|inspector| inspector.finish(terminal.clone()))
                    .unwrap_or_default();
                fault.deliver(|_| context.borrow_mut().reply(|id| Ok(terminal.reply(id)?)));
                for request in queued {
                    match request {
                        inspection::Request::TransportFailed(error) => {
                            fault.deliver(|_| Err(error.into()))
                        }
                        request => {
                            if let Some(id) = request.id() {
                                fault.deliver(|_| Ok(terminal.reply(id)?));
                            }
                        }
                    }
                }
                Box::new(fault) as Box<dyn Error>
            });
            macroquad::miniquad::window::order_quit();
            result
        });
        if result.is_ok() {
            // A native user close can interrupt a suspended frame. Cancel its
            // request without converting successful user closure into a fault.
            let terminal = inspection::Terminal::closed();
            let queued = closing_inspector
                .as_ref()
                .map(|inspector| inspector.finish(terminal.clone()))
                .unwrap_or_default();
            closing_context.borrow_mut().stage("inspection_reply");
            let delivery = closing_context
                .borrow_mut()
                .reply(|id| Ok(terminal.reply(id)?));
            let mut fault = delivery
                .err()
                .map(|cause| closing_context.borrow().fault(cause));
            for request in queued {
                let delivery: Result<()> = match request {
                    inspection::Request::TransportFailed(error) => Err(error.into()),
                    request => {
                        if let Some(id) = request.id() {
                            closing_context.borrow_mut().request_id = Some(id.clone());
                            terminal.reply(id).map_err(Into::into)
                        } else {
                            Ok(())
                        }
                    }
                };
                if let Err(cause) = delivery {
                    if let Some(fault) = &mut fault {
                        fault.deliver(|_| Err(cause));
                    } else {
                        fault = Some(closing_context.borrow().fault(cause));
                    }
                }
            }
            if let Some(fault) = fault {
                return Err(Box::new(fault));
            }
        }
        result
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use std::{
        future::Future,
        pin::pin,
        task::{Context as TaskContext, Waker},
    };

    #[test]
    fn checked_trap_preserves_export_and_original_error() {
        let context = Rc::new(RefCell::new(Context::default()));
        context.borrow_mut().tick = Some(2);
        let mut program = Program {
            context: context.clone(),
            module: Module::compile_compact("v2 (pub app_frame (n:i64) i64 = (/ 1 n))").unwrap(),
            workspace: Workspace::default(),
            keyboard: false,
            clock: false,
            scene_geometry: false,
            samples: 1,
            frame_limits: Limits::default(),
        };
        let cause = program.invoke("app_frame", &[Value::I64(0)]).unwrap_err();
        let expected = cause.to_string();
        let fault = context.borrow().fault(cause);
        assert_eq!(fault.stage, "vm");
        assert_eq!(fault.tick, Some(2));
        assert_eq!(fault.export.as_deref(), Some("app_frame"));
        assert_eq!(fault.source().unwrap().to_string(), expected);
    }

    #[test]
    fn absent_mesh_and_invalid_draw_fail_before_gpu_work() {
        let point =
            |x, y, z| Value::Record(vec![Value::I64(x), Value::I64(y), Value::I64(z)].into());
        let mesh = Value::Variant(
            8,
            Some(Arc::new(Value::Record(
                vec![
                    Value::I64(0),
                    point(0, 0, 0),
                    Value::I64(0),
                    Value::I64(1_000_000),
                    Value::Bool(false),
                    point(0, 1, 0),
                ]
                .into(),
            ))),
        );
        for (draw, expected) in [
            (mesh, "unknown mesh index"),
            (Value::I64(9), "invalid draw effect"),
        ] {
            let mut meshes = mesh::Catalog::new(vec![], Geometry::default(), vec![]);
            let error = canvas::render(&[draw], &[], None, 1.0, &mut meshes, None)
                .err()
                .expect("render must reject before GPU work");
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn missing_audio_catalog_is_a_preparation_failure() {
        // Empty path deterministically names no file; no sound/device API is reached.
        let future = Mixer::load(Path::new(""), Path::new(""));
        let mut future = pin!(future);
        let result = future
            .as_mut()
            .poll(&mut TaskContext::from_waker(Waker::noop()));
        assert!(matches!(result, std::task::Poll::Ready(Ok(None))));
    }
}

struct Program {
    context: Rc<RefCell<Context>>,
    module: Module,
    workspace: Workspace,
    keyboard: bool,
    clock: bool,
    scene_geometry: bool,
    samples: i32,
    frame_limits: Limits,
}

impl Program {
    fn invoke(&mut self, export: &str, arguments: &[Value]) -> Result<Value> {
        self.invoke_with(export, arguments, Limits::default())
    }

    fn invoke_with(&mut self, export: &str, arguments: &[Value], limits: Limits) -> Result<Value> {
        let previous_stage = {
            let mut context = self.context.borrow_mut();
            let previous_stage = context.stage;
            context.stage("vm");
            context.export = Some(export.to_owned());
            previous_stage
        };
        let result = self.module.run_with(
            Invocation {
                export,
                arguments,
                inputs: &[],
                limits,
            },
            &mut self.workspace,
        )?;
        self.context.borrow_mut().stage(previous_stage);
        Ok(result)
    }
}

struct Connections {
    #[cfg(fluxr_dev_overlay)]
    source_path: PathBuf,
    #[cfg(fluxr_dev_overlay)]
    source_digest: Option<String>,
    inspector: Option<Rc<inspection::Inspection>>,
    service: Option<Service>,
    peer: Option<Peer>,
}

async fn run_frames(
    mut program: Program,
    mut state: Value,
    labels: &[String],
    font: Option<&Font>,
    mut mixer: Option<&mut Mixer>,
    meshes: &mut mesh::Catalog,
    connections: Connections,
) -> Result<()> {
    let Connections {
        #[cfg(fluxr_dev_overlay)]
        source_path,
        #[cfg(fluxr_dev_overlay)]
        source_digest,
        inspector,
        mut service,
        peer,
    } = connections;
    let context = program.context.clone();
    let mut previous_mouse = mouse_position();
    let mut index = 0_u64;
    let mut geometry_key = None;
    let mut timing = inspection::FrameTiming::default();
    #[cfg(fluxr_dev_overlay)]
    let mut panel=super::development::Panel::new(source_path.display().to_string(),"native application",
        "Send the complete checked compact module assembled from the program manifest. Preserve its interface. A preview is evaluated against the current state before activation.".into())?;
    #[cfg(fluxr_dev_overlay)]
    let mut snapshot = if panel.session.config.preview_protocol == 2 {
        use crate::dev_overlay::{HostSnapshot, executable_digest, protocol::*};
        Some(HostSnapshot {
            code: CodePin {
                generation: 1,
                source_sha256: source_digest
                    .ok_or("Version 2 requires loading the authored source")?,
                native_digest: sha256(b"fluxr-native-bindings-v1\0"),
                compiler_sha256: executable_digest()?,
            },
            module: None,
            state_revision: None,
            presentation: None,
            format: PayloadFormat::ModuleSource,
        })
    } else {
        None
    };
    #[cfg(fluxr_dev_overlay)]
    let mut prep =
        crate::native_preview_worker::Worker::<crate::dev_overlay::Delivery, Module>::default();
    #[cfg(fluxr_dev_overlay)]
    let mut last_input = None;
    #[cfg(fluxr_dev_overlay)]
    let mut last_draws = Arc::new(Vec::new());
    #[cfg(fluxr_dev_overlay)]
    let mut paused_seconds = 0.;
    loop {
        #[cfg(fluxr_dev_overlay)]
        {
            if let Some(snapshot) = &mut snapshot {
                snapshot.state_revision = Some(index.to_string());
                panel.session.bind_report(snapshot.clone());
            }
            use crate::dev_overlay::protocol::{ErrorCode, Problem, next_counter};
            if prep.pending()
                && is_key_pressed(KeyCode::F9)
                && (is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl))
            {
                prep.fence().cancel();
            }
            if let Some((delivery, compiled)) = prep.take() {
                let outcome = (|| {
                    let candidate = compiled?;
                    let next = if let Some(s) = &snapshot {
                        delivery.recheck(s)?;
                        Some(
                            next_counter(s.code.generation)
                                .map_err(|e| Problem::new(ErrorCode::ResourceLimit, &e))?,
                        )
                    } else {
                        None
                    };
                    delivery
                        .mark_prepared()
                        .map_err(|e| Problem::new(ErrorCode::Delivery, &e))?;
                    let mut frame = preview::PreviewFrame {
                        program: &mut program,
                        state: &state,
                        labels,
                        font,
                        mixer: mixer.as_deref_mut(),
                        meshes,
                        geometry_key: &mut geometry_key,
                    };
                    let fence = prep.fence();
                    fence.check()?;
                    last_draws = frame
                        .admit(candidate, last_input.as_ref(), &fence)
                        .map_err(|e| Problem::new(ErrorCode::Validation, &e.to_string()))?;
                    if let (Some(s), Some(next)) = (&mut snapshot, next) {
                        s.code.generation = next;
                        s.code.source_sha256 =
                            crate::dev_overlay::protocol::sha256(delivery.payload().as_bytes());
                        s.presentation = None;
                    }
                    Ok(snapshot.as_ref().map(|s| s.code.clone()))
                })();
                prep.settle();
                let activated = outcome.is_ok();
                let result = panel.session.finish_candidate(delivery, outcome);
                if activated {
                    panel.update_components(&last_draws, labels, font, index);
                }
                if let Some(s) = &snapshot {
                    panel.session.bind_report(s.clone());
                }
                panel.feedback(result);
            } else if !prep.pending() && panel.session.patch_ready() {
                match panel.session.begin_candidate(|_| {
                    snapshot
                        .clone()
                        .ok_or_else(|| "Missing application identity".into())
                }) {
                    Ok(Some(delivery)) => {
                        let source = delivery.payload().to_owned();
                        let base = program.module.clone();
                        if let Err((d, error)) = prep.start(delivery, move |_| {
                            preview::compile(&base, &source)
                                .map_err(|e| Problem::new(ErrorCode::Validation, &e.to_string()))
                        }) {
                            let result = panel.session.finish_candidate(d, Err(error));
                            panel.feedback(result);
                        } else {
                            panel.progress(
                                "Preparing application preview",
                                "Ctrl+F9 cancels this attempt",
                            );
                        }
                    }
                    Ok(None) => {
                        panel.progress("Preview receipt replayed", "Existing outcome delivered")
                    }
                    Err(e) => panel.feedback(Err(e)),
                }
            }
            if panel.input(&last_draws, labels, font, index) {
                if let Some(request) = inspector
                    .as_ref()
                    .and_then(|ctl| ctl.requests.try_recv().ok())
                {
                    if inspection::paused(request, index)? {
                        if let Some(d) = prep.close() {
                            let _ = panel.session.finish_candidate(
                                d,
                                Err(Problem::new(ErrorCode::Cancelled, "Application closed")),
                            );
                        }
                        return Ok(());
                    }
                }
                previous_mouse = mouse_position();
                paused_seconds += f64::from(get_frame_time());
                if !last_draws.is_empty() {
                    let mut frozen = canvas::prepare(&last_draws, labels, font, meshes, None)?;
                    frozen.publish();
                    frozen.dispatch(screen_dpi_scale(), None)?;
                }
                panel.draw();
                next_frame().await;
                if !last_draws.is_empty()
                    && let Some(s) = &mut snapshot
                {
                    s.presentation = Some(format!("frame-{index}-code-{}", s.code.generation));
                }
                continue;
            }
        }
        context.borrow_mut().stage("inspection_read");
        context.borrow_mut().tick = None;
        context.borrow_mut().committed = false;
        let request = inspector.as_ref().and_then(|i| i.requests.try_recv().ok());
        {
            let mut context = context.borrow_mut();
            context.pending = request.as_ref().and_then(|request| request.id());
            context.request_id = context.pending.clone();
        }
        let (id, frame) = match request {
            Some(inspection::Request::Frame(id, frame)) => (Some(id), frame),
            Some(inspection::Request::Close(_)) => {
                #[cfg(fluxr_dev_overlay)]
                if let Some(d) = prep.close() {
                    use crate::dev_overlay::protocol::*;
                    let _ = panel.session.finish_candidate(
                        d,
                        Err(Problem::new(ErrorCode::Cancelled, "Application closed")),
                    );
                }
                context.borrow_mut().stage("inspection_reply");
                context
                    .borrow_mut()
                    .reply(|id| Ok(inspection::result(id, json!({"closed":true}))?))?;
                return Ok(());
            }
            Some(inspection::Request::TransportFailed(error)) => return Err(error.into()),
            None => (None, inspection::Frame::default()),
        };
        context.borrow_mut().tick = Some(index + 1);
        context.borrow_mut().stage("frame_input");
        if let Some([w, h]) = frame.resize {
            request_new_screen_size(w as f32, h as f32);
            // Allow the platform to deliver its resize before sampling the input dimensions.
            for _ in 0..4 {
                next_frame().await;
                if (screen_width() - w as f32).abs() < 1.0
                    && (screen_height() - h as f32).abs() < 1.0
                {
                    break;
                }
            }
        }
        let dpi = screen_dpi_scale();
        let (w, h) = (
            screen_width().round() as i64,
            screen_height().round() as i64,
        );
        let frame_seconds = get_frame_time();
        let profile = timing.frame(frame.profile, frame_seconds);
        let dt = frame_seconds.clamp(0.0, 0.25);
        let native_mouse = mouse_position();
        let delta = (
            native_mouse.0 - previous_mouse.0,
            native_mouse.1 - previous_mouse.1,
        );
        previous_mouse = native_mouse;
        let mouse = frame
            .pointer
            .map_or(native_mouse, |[x, y]| (x as f32, y as f32));
        let [dx, dy] = frame.drag.unwrap_or([delta.0, delta.1]);
        let wheel = frame.wheel.unwrap_or_else(|| {
            let wheel = mouse_wheel().1;
            if cfg!(windows) { wheel / 120.0 } else { wheel }
        });
        let mut characters: Vec<_> = frame.text.chars().map(|c| Value::I64(c as i64)).collect();
        while characters.len() < 128 {
            let Some(c) = get_char_pressed() else {
                break;
            };
            characters.push(Value::I64(c as i64));
        }
        use Value::{Bool, F32, I64, List, Record};
        let mut fields = vec![
            I64(w),
            I64(h),
            F32(dpi.to_bits()),
            F32(dt.to_bits()),
            I64(mouse.0.round() as i64),
            I64(mouse.1.round() as i64),
            F32(dx.to_bits()),
            F32(dy.to_bits()),
            F32(wheel.to_bits()),
            Bool(frame.click || is_mouse_button_pressed(MouseButton::Left)),
            Bool(frame.drag.is_some() || is_mouse_button_down(MouseButton::Right)),
            Bool(is_key_pressed(KeyCode::Escape)),
            Bool(is_key_pressed(KeyCode::Backspace)),
            Bool(is_key_pressed(KeyCode::Enter)),
            List(Arc::new(characters)),
            I64(frame.action),
            I64(frame.arg),
        ];
        if program.keyboard {
            let mut pressed: Vec<i64> = get_keys_pressed()
                .into_iter()
                .map(|key| key as i64)
                .collect();
            pressed.extend(frame.pressed);
            pressed.sort_unstable();
            pressed.dedup();
            let mut held: Vec<i64> = get_keys_down().into_iter().map(|key| key as i64).collect();
            held.sort_unstable();
            fields.push(List(Arc::new(pressed.into_iter().map(I64).collect())));
            fields.push(List(Arc::new(held.into_iter().map(I64).collect())));
        }
        let now = (get_time() * 1000.0) as i64;
        #[cfg(fluxr_dev_overlay)]
        let now = now - (paused_seconds * 1000.) as i64;
        if program.clock {
            fields.push(I64(now));
        }
        context.borrow_mut().stage("service");
        if let Some(service) = &mut service {
            let limits = program.frame_limits;
            service.pump(&mut state, now, &mut |export, arguments| {
                program.invoke_with(export, arguments, limits)
            })?;
        }
        let input = Record(fields.into());
        #[cfg(fluxr_dev_overlay)]
        {
            last_input = Some(input.clone());
        }
        let (peer_report, peer_error) = if let Some(peer) = &peer {
            let (snapshot, error) = peer.snapshot();
            let report = if let Some((snapshot, report)) = snapshot {
                state = program.invoke("app_peer_view", &[state, snapshot, input.clone()])?;
                Some(report)
            } else {
                None
            };
            if error.is_some() {
                state = program.invoke("app_peer_failed", &[state])?;
            }
            (report, error)
        } else {
            (None, None)
        };
        // Transaction entry: earlier service/peer updates are independently committed.
        // Keep the recoverable state while the VM evaluates a candidate.
        context.borrow_mut().stage("frame_evaluate");
        let next =
            program.invoke_with("app_frame", &[state.clone(), input], program.frame_limits)?;
        context.borrow_mut().stage("frame_validation");
        let Record(fields) = next else {
            return Err("expected an application frame".into());
        };
        let (next_state, draws, audio, marker, key) = match fields.as_ref() {
            [state, List(draws), audio, I64(marker)] if !program.scene_geometry => {
                (state, draws, audio, marker, None)
            }
            [state, List(draws), audio, I64(marker), List(key)] if program.scene_geometry => {
                (state, draws, audio, marker, Some(key))
            }
            _ => {
                return Err(
                    "expected state, draws, audio, frame marker and configured geometry key".into(),
                );
            }
        };
        let mut candidate_geometry = None;
        if let Some(key) = key {
            if key.len() > 16 || !key.iter().all(|value| matches!(value, I64(_))) {
                return Err("geometry key must contain up to 16 integers".into());
            }
            if geometry_key.as_ref() != Some(key) {
                let scene = program.invoke_with(
                    "app_geometry",
                    &[List(key.clone())],
                    Limits {
                        cells: 18_000_000,
                        ..GEOMETRY_LIMITS
                    },
                )?;
                context.borrow_mut().stage("geometry_prepare");
                candidate_geometry = Some(Geometry::load(&scene, &meshes.textures)?);
            }
        }
        let mut candidate_state = next_state.clone();
        context.borrow_mut().stage("peer_prepare");
        let peer_order = if peer.is_some() {
            let result = program.invoke("app_peer_order", &[candidate_state])?;
            let Record(result) = result else {
                return Err("expected an application peer order".into());
            };
            let [next, Value::List(orders)] = result.as_ref() else {
                return Err("expected application state and optional peer order".into());
            };
            candidate_state = next.clone();
            match orders.as_slice() {
                [] => None,
                [I64(order)] => Some(*order),
                _ => return Err("application queued an invalid peer order".into()),
            }
        } else {
            None
        };
        context.borrow_mut().stage("audio_prepare");
        let mix = Mix::from_value(audio)?;
        let levels = id.as_ref().map(|_| mix.levels().to_vec());
        let cues = id.as_ref().map(|_| mix.cues().to_vec());
        let prepared = PreparedFrame::prepare(
            &context,
            candidate_state,
            key.cloned().or_else(|| geometry_key.clone()),
            || canvas::prepare(draws, labels, font, meshes, candidate_geometry),
            || audio::prepare(mixer.as_deref_mut(), mix),
            || {
                peer_order
                    .map(|order| peer.as_ref().expect("peer intent").reserve(order))
                    .transpose()
            },
        )?;
        let mut contacts = id.as_ref().map(|_| Vec::new());
        if let Some(contacts) = &mut contacts {
            context.borrow_mut().stage("render_prepare");
            contacts.try_reserve_exact(draws.len())?;
        }
        let (mesh_draws, camera) = prepared.commit(
            &context,
            &mut state,
            &mut geometry_key,
            &mut index,
            |render| render.publish(),
            |reservation| {
                if let Some(reservation) = reservation {
                    reservation.publish();
                }
                Ok(())
            },
            |audio| {
                audio.dispatch(dt);
                Ok(())
            },
            |render| render.dispatch(dpi, contacts.as_mut()),
        )?;
        #[cfg(fluxr_dev_overlay)]
        {
            last_draws = draws.clone();
        }
        if let (Some(inspector), Some(_id)) = (&inspector, id) {
            let path = frame
                .capture
                .map(|name| inspector.root.join(format!("{name}.png")));
            if path.as_ref().is_some_and(|path| path.exists()) {
                context.borrow_mut().stage("inspection_reply");
                context
                    .borrow_mut()
                    .reply(|id| Ok(inspection::fail(id, "capture already exists")?))?;
            } else {
                context.borrow_mut().stage("capture");
                if let Some(path) = &path {
                    let path = path.to_str().ok_or("capture path must be UTF-8")?;
                    get_screen_data().export_png(path);
                }
                let (pixel_w, pixel_h) = macroquad::miniquad::window::screen_size();
                context.borrow_mut().stage("inspection_prepare");
                let service = service
                    .as_ref()
                    .map(|service| {
                        service.inspect(&state, now, &mut |export, arguments| {
                            program.invoke(export, arguments)
                        })
                    })
                    .transpose()?;
                let peer_scene = peer
                    .as_ref()
                    .map(|_| {
                        super::application_peer::numbers(
                            &program.invoke("app_peer_inspect", std::slice::from_ref(&state))?,
                        )
                    })
                    .transpose()?;
                context.borrow_mut().stage("inspection_reply");
                context.borrow_mut().reply(|id| Ok(inspection::result(
                    id,
                    json!({
                        "frame": index, "logical": [w, h], "framebuffer": [pixel_w as u32, pixel_h as u32],
                        "dpi": dpi, "clock_ms": now, "profile": profile,
                        "marker": marker, "audio_loaded": mixer.is_some(), "audio_targets": levels,
                    "audio_cues": cues, "mesh_draws": mesh_draws, "contacts": contacts,
                        "capture": path, "camera": camera, "requested_samples": program.samples,
                        "service": service,
                        "peer": peer_report, "peer_error": peer_error, "peer_scene": peer_scene,
                        "geometry_key": geometry_key.as_ref().map(|key| key.iter().filter_map(|value| {
                            if let I64(value) = value { Some(*value) } else { None }
                        }).collect::<Vec<_>>()),
                    }),
                )?))?;
            }
        }
        #[cfg(fluxr_dev_overlay)]
        panel.draw();
        next_frame().await;
        #[cfg(fluxr_dev_overlay)]
        if let Some(s) = &mut snapshot {
            s.presentation = Some(format!("frame-{index}-code-{}", s.code.generation));
        }
    }
}
