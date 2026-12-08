//! Trusted local multiplexed JSON-lines front door. Every request authenticates
//! its principal; credentials are never echoed or logged. One existing Tools
//! owner pump owns all worlds, publications, playtests and render requests.
use crate::{
    Fault, Result,
    experiments::{Budget, Client, Manager},
    inspection::{self, CaptureStore, Project, Tools, authoring},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

pub const PROTOCOL: &str = "fluxr-game-authoring-v1";
pub const LOCAL_PROFILE: &str = "trusted-local-authors-v1";
/// Frozen host profile: private decoding workspace is independently reserved
/// from retained semantic CPU roots. Device projection has its own sink budget.
pub fn local_budget() -> Budget {
    Budget {
        asset_bytes: 4 * 1024 * 1024,
        asset_import_bytes: 80 * 1024 * 1024,
        ..Budget::default()
    }
}
pub fn capabilities() -> Json {
    let budget = local_budget();
    json!({"protocol":PROTOCOL,"schema":serde_json::from_str::<Json>(include_str!("../../../schemas/game-authoring-v1.json")).expect("authoring schema"),
        "authentication":"trusted local named authors; credential required on every envelope","request_bytes":inspection::MAX_BYTES,
        "stdio_queue":4,"rust_compilation_during_edits":false,"native_fault_sandbox":false,
        "profile":{"name":LOCAL_PROFILE,"worlds":budget.worlds,"worlds_per_author":budget.worlds_per_agent,
            "sessions":budget.sessions,"retained_asset_bytes_per_world":budget.asset_bytes,
            "asset_import_bytes_per_job":budget.asset_import_bytes,"native_jobs_per_world":budget.native_jobs,
            "world_reservation_bytes":budget.world_reservation(),"global_reserved_bytes":budget.global_reserved_bytes,
            "bytes_per_author":budget.bytes_per_agent,"manager_gpu_bytes":budget.gpu_bytes}})
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub manifest: PathBuf,
    pub checkpoint_schema: Option<crate::state_schema::Schema>,
    #[serde(default)]
    pub conformance_checkpoints: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Hex credentials provisioned by the trusted local owner; never print.
    pub authors: BTreeMap<String, String>,
    pub projects: BTreeMap<String, ProjectConfig>,
    pub capture_root: Option<PathBuf>,
}
fn fail(code: &str, message: &str) -> Fault {
    Fault::new(code, "author_transport", message)
}
fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}
fn secret(s: &str) -> Result<Vec<u8>> {
    if s.len() < 32
        || s.len() > 512
        || s.len() % 2 != 0
        || !s.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(fail("unauthorized", "invalid author credential"));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| fail("unauthorized", "invalid author credential"))
        })
        .collect()
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    protocol: String,
    request_id: String,
    author: String,
    credential_hex: String,
    action: Action,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Connect {},
    Tools { request: inspection::Request },
    Author { operation: authoring::Operation },
    Disconnect {},
}
#[derive(Serialize)]
pub struct Response {
    pub protocol: &'static str,
    pub request_id: String,
    pub outcome: &'static str,
    pub result: Option<Json>,
    pub error: Option<Fault>,
}
pub struct Session<'a> {
    manager: &'a Manager,
    pub tools: Tools<'a>,
    digests: BTreeMap<String, String>,
    clients: BTreeMap<String, Client>,
}
impl<'a> Session<'a> {
    /// Embedding supplies the same credentials used to construct Manager.
    pub fn new(
        manager: &'a Manager,
        tools: Tools<'a>,
        credentials: &BTreeMap<String, Vec<u8>>,
    ) -> Self {
        Self {
            manager,
            tools,
            digests: credentials
                .iter()
                .map(|(p, s)| (p.clone(), crate::digest(s)))
                .collect(),
            clients: BTreeMap::new(),
        }
    }
    pub fn handle(&mut self, bytes: &[u8], now: u64) -> Response {
        let mut request_id = String::new();
        let result = (|| {
            if bytes.len() > inspection::MAX_BYTES {
                return Err(fail("capacity", "request byte bound"));
            }
            let header: Json = serde_json::from_slice(bytes)
                .map_err(|_| fail("invalid_argument", "invalid authoring envelope"))?;
            if let Some(id) = header
                .get("request_id")
                .and_then(Json::as_str)
                .filter(|id| name(id))
            {
                request_id = id.into();
            }
            // Deliberately do not retain serde's input-bearing diagnostic here.
            let envelope: Envelope = serde_json::from_slice(bytes)
                .map_err(|_| fail("invalid_argument", "invalid authoring envelope"))?;
            if envelope.protocol != PROTOCOL
                || !name(&envelope.request_id)
                || !name(&envelope.author)
            {
                return Err(fail("invalid_argument", "protocol or correlation identity"));
            }
            request_id = envelope.request_id;
            let credential = secret(&envelope.credential_hex)?;
            let digest = crate::digest(&credential);
            if self.digests.get(&envelope.author).is_none_or(|expected| {
                expected
                    .bytes()
                    .zip(digest.bytes())
                    .fold(0u8, |d, (a, b)| d | (a ^ b))
                    != 0
            }) {
                return Err(fail("unauthorized", "invalid author credential"));
            }
            match envelope.action {
                Action::Connect {} => {
                    if let Some(old) = self
                        .clients
                        .get(&envelope.author)
                        .cloned()
                        .filter(|c| !self.tools.author_client_live(c))
                    {
                        self.tools.disconnect_author(&old, now);
                        self.clients.remove(&envelope.author);
                    }
                    let client = if let Some(c) = self.clients.get(&envelope.author) {
                        c.clone()
                    } else {
                        let c = self.manager.authenticate(&envelope.author, &credential)?;
                        self.clients.insert(envelope.author.clone(), c.clone());
                        c
                    };
                    let id = self.tools.connect(&client)?;
                    Ok(
                        json!({"client":id,"author":envelope.author,"pid":std::process::id(),"capabilities":self.tools.author_capabilities()}),
                    )
                }
                action => {
                    let client = self.clients.get(&envelope.author).cloned().ok_or_else(|| {
                        fail("unauthorized", "connect the authenticated author first")
                    })?;
                    match action {
                        Action::Tools { request } => {
                            let raw = inspection::bounded_json(&request, inspection::MAX_BYTES)?;
                            let response = self.tools.handle(&client, &raw, now);
                            match (response.result, response.error) {
                                (Some(result), None) => Ok(result),
                                (_, Some(error)) => Err(error),
                                _ => Err(fail("invalid_argument", "invalid tool response")),
                            }
                        }
                        Action::Author { operation } => self.tools.author(&client, operation, now),
                        Action::Disconnect {} => {
                            self.tools.disconnect_author(&client, now);
                            self.clients.remove(&envelope.author);
                            Ok(json!({"disconnected":true}))
                        }
                        _ => unreachable!(),
                    }
                }
            }
        })();
        match result {
            Ok(result) => Response {
                protocol: PROTOCOL,
                request_id,
                outcome: "ok",
                result: Some(result),
                error: None,
            },
            Err(mut error) => {
                error.message = error.message.chars().take(1024).collect();
                Response {
                    protocol: PROTOCOL,
                    request_id,
                    outcome: "error",
                    result: None,
                    error: Some(error),
                }
            }
        }
    }
    pub fn disconnect_all(&mut self, now: u64) {
        for (_, client) in std::mem::take(&mut self.clients) {
            self.tools.disconnect_author(&client, now);
        }
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        self.disconnect_all(0);
    }
}

fn load(
    path: &Path,
) -> Result<(
    Manager,
    BTreeMap<String, Vec<u8>>,
    BTreeMap<String, Project>,
    Option<CaptureStore>,
)> {
    let bytes = crate::manifest::read(path, inspection::MAX_BYTES as u64)?;
    let config: Config = serde_json::from_slice(&bytes).map_err(|_| {
        fail(
            "invalid_argument",
            "invalid trusted authoring configuration",
        )
    })?;
    if config.authors.is_empty() || config.authors.len() > 16 {
        return Err(fail("capacity", "configure 1..16 named authors"));
    }
    if config.authors.keys().any(|p| !name(p)) {
        return Err(fail("invalid_argument", "invalid configured author name"));
    }
    let credentials = config
        .authors
        .into_iter()
        .map(|(p, s)| Ok((p, secret(&s)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let base = path
        .canonicalize()
        .map_err(|_| fail("invalid_argument", "configuration path"))?
        .parent()
        .unwrap()
        .to_path_buf();
    let projects = config
        .projects
        .into_iter()
        .map(|(name, p)| {
            (
                name,
                Project {
                    manifest: if p.manifest.is_absolute() {
                        p.manifest
                    } else {
                        base.join(p.manifest)
                    },
                    checkpoint_schema: p.checkpoint_schema,
                    conformance_checkpoints: p.conformance_checkpoints,
                },
            )
        })
        .collect();
    let captures = config
        .capture_root
        .map(|p| CaptureStore::open(&if p.is_absolute() { p } else { base.join(p) }))
        .transpose()?;
    let manager = Manager::new(credentials.clone(), local_budget())?;
    Ok((manager, credentials, projects, captures))
}
struct Intake {
    receive: mpsc::Receiver<Vec<u8>>,
}
impl Intake {
    fn stdin() -> Result<Self> {
        let (send, receive) = mpsc::sync_channel(4);
        std::thread::Builder::new()
            .name("authoring-intake".into())
            .spawn(move || {
                let mut input = std::io::stdin().lock();
                loop {
                    let mut line = Vec::new();
                    match (&mut input)
                        .take((inspection::MAX_BYTES + 1) as u64)
                        .read_until(b'\n', &mut line)
                    {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let oversized = line.len() > inspection::MAX_BYTES;
                            if send.send(line).is_err() || oversized {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|_| fail("capacity", "authoring intake unavailable"))?;
        Ok(Self { receive })
    }
}
fn write(output: &mut impl Write, response: &Response) -> Result<()> {
    let bytes = inspection::bounded_json(response, inspection::MAX_BYTES)?;
    output
        .write_all(&bytes)
        .and_then(|_| output.write_all(b"\n"))
        .and_then(|_| output.flush())
        .map_err(|_| fail("disconnected", "authoring output disconnected"))
}
/// No submitted operation opens files outside the allowlisted project API or
/// configures the machine. Render mode owns one real native window/context.
pub fn serve(path: PathBuf, rendered: bool) -> Result<()> {
    let (manager, credentials, projects, captures) = load(&path)?;
    if rendered && captures.is_none() {
        return Err(fail(
            "invalid_argument",
            "render mode needs a dedicated capture_root",
        ));
    }
    let intake = Intake::stdin()?;
    let origin = Instant::now();
    if !rendered {
        let tools = Tools::new(&manager, projects, captures, false)?;
        let mut session = Session::new(&manager, tools, &credentials);
        let mut output = std::io::stdout().lock();
        loop {
            let now = origin.elapsed().as_nanos().min(u64::MAX as u128) as u64;
            match intake.receive.recv_timeout(Duration::from_millis(1)) {
                Ok(line) => {
                    let response = session.handle(&line, now);
                    if write(&mut output, &response).is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
            session.tools.advance(now, None);
            session.tools.reap_author_retirements(now);
        }
        session.disconnect_all(origin.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        return Ok(());
    }
    // This local future borrows the owner roots; Window drives it until EOF or
    // user closure. No separate render loop, simulator, task scheduler or UI bot.
    let completion = std::rc::Rc::new(std::cell::RefCell::new(None));
    let result = completion.clone();
    macroquad::Window::from_config(
        macroquad::prelude::Conf {
            window_title: "FluxR local authoring".into(),
            window_width: 960,
            window_height: 640,
            sample_count: 1,
            ..Default::default()
        },
        async move {
            let outcome = async {
                let tools = Tools::new(&manager, projects, captures, true)?;
                let mut session = Session::new(&manager, tools, &credentials);
                let mut output = std::io::stdout().lock();
                let mut effects = crate::simulation::Effects::rendered();
                macroquad::prelude::next_frame().await;
                loop {
                    let now = origin.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                    let _ = session.tools.acknowledge_render_boundary();
                    match intake.receive.try_recv() {
                        Ok(line) => {
                            let response = session.handle(&line, now);
                            if write(&mut output, &response).is_err() {
                                break;
                            }
                        }
                        Err(mpsc::TryRecvError::Disconnected) => break,
                        Err(mpsc::TryRecvError::Empty) => (),
                    }
                    session.tools.advance(now, Some(&mut effects));
                    session.tools.reap_author_retirements(now);
                    if macroquad::prelude::is_quit_requested() {
                        break;
                    }
                    macroquad::prelude::next_frame().await;
                }
                session.disconnect_all(origin.elapsed().as_nanos().min(u64::MAX as u128) as u64);
                Ok(())
            }
            .await;
            *completion.borrow_mut() = Some(outcome);
        },
    );
    result.borrow_mut().take().unwrap_or_else(|| {
        Err(fail(
            "backend_closed",
            "native authoring owner closed before cleanup",
        ))
    })
}
