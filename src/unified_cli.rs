//! The public command interface uses the same runtime as embedded applications.
//! Historical encoders remain compatibility readers in the legacy CLI module.
use fluxr::runtime::{
    Command, ControlRequest, ControlResponse, ImportKind, ModulePin, PINNED_CONTROL_PROTOCOL,
    PinnedCall, PinnedControlRequest, PinnedControlResponse, Runtime, RuntimeError,
    edit_session::{self, EditSession, StructureEdit},
    encode_control_line, handle_control_line, import_source,
};
use fluxr::structured::{Limits, Value};
use std::{
    error::Error,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_SOURCE: usize = 8 * 1024 * 1024;
const MAX_WIRE: usize = 2 * 1024 * 1024;

pub const USAGE: &str = "FluxR — one language, one injectable runtime\n\
usage: fluxr-cli version\n\
       fluxr-cli frontend-json < REQUEST.json\n\
       fluxr-cli check-json SOURCE [--repair SOURCE_SHA256 MAX_BYTES]\n\
       fluxr-cli type-codes SOURCE\n\
       fluxr-cli edit-context SOURCE DECLARATION_JSON [--brief]\n\
       fluxr-cli edit-context SOURCE DECLARATION_JSON --agent [SOURCE_SHA256 SELECTION_JSON]\n\
       fluxr-cli edit-context SOURCE DECLARATION_JSON --blocks SOURCE_SHA256\n\
       fluxr-cli edit-context SOURCE DECLARATION_JSON --complete SOURCE_SHA256 REQUEST_JSON\n\
       fluxr-cli edit-context SOURCE DECLARATION_JSON --suggest SOURCE_SHA256 REQUEST_JSON\n\
       fluxr-cli edit-node SOURCE DECLARATION_JSON SOURCE_SHA256 EDIT_JSON\n\
       fluxr-cli edit-structure SOURCE DECLARATION_JSON SOURCE_SHA256 EDIT_JSON\n\
       fluxr-cli edit-session SOURCE\n\
       fluxr-cli run SOURCE EXPORT [ARGUMENTS_JSON] [INPUTS_JSON]\n\
       fluxr-cli test-suite CATALOG [OPTIONS]\n\
       fluxr-cli test SOURCE REPLAY\n\
       fluxr-cli serve\n\
       fluxr-cli serve-tasks CONFIG.json\n\
       fluxr-cli install ADDRESS NAME <new|REVISION> SOURCE\n\
       fluxr-cli call ADDRESS NAME EXPORT [ARGUMENTS_JSON] [INPUTS_JSON]\n\
       fluxr-cli call-pinned ADDRESS PIN_JSON EXPORT [ARGUMENTS_JSON] [INPUTS_JSON]\n\
       fluxr-cli inspect ADDRESS NAME\n\
       fluxr-cli list ADDRESS\n\
       fluxr-cli remove ADDRESS NAME REVISION\n\
       fluxr-cli import <fa1|compact|fsm|wk1> SOURCE OUTPUT\n\
       fluxr-cli build PROJECT OUTPUT --target-dir TARGET --logs LOGS [OPTIONS]\n\n\
Current source starts with `fluxr 1`. Compilation retains the runtime.\n\
`edit-session` reads checked edits over stdin and publishes in memory only.\n\
`serve` accepts bounded ControlRequest JSON lines over inherited stdin/stdout.\n\
TCP client commands require FLUXR_CONTROL_TOKEN and a loopback ADDRESS.\n\
Historical encoding/migration commands remain compatibility adapters.";

pub fn accepts(args: &[String]) -> bool {
    args.is_empty()
        || args.first().is_some_and(|x| {
            matches!(
                x.as_str(),
                "help"
                    | "--help"
                    | "-h"
                    | "version"
                    | "--version"
                    | "run"
                    | "test-suite"
                    | "serve"
                    | "serve-tasks"
                    | "install"
                    | "call"
                    | "call-pinned"
                    | "inspect"
                    | "list"
                    | "remove"
                    | "import"
                    | "build"
                    | "internal-emit-aot"
                    | "frontend-json"
                    | "type-codes"
                    | "edit-context"
                    | "edit-node"
                    | "edit-structure"
                    | "edit-session"
            )
        })
}

fn read_bounded(reader: impl Read, limit: usize) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err("input exceeds its byte limit".into());
    }
    Ok(bytes)
}

fn source(path: &str) -> Result<String, Box<dyn Error>> {
    Ok(String::from_utf8(read_bounded(
        fs::File::open(path)?,
        MAX_SOURCE,
    )?)?)
}

fn values(text: Option<&String>) -> Result<Vec<Value>, Box<dyn Error>> {
    match text {
        None => Ok(Vec::new()),
        Some(text) if text.len() <= MAX_WIRE => Ok(serde_json::from_str(text)?),
        Some(_) => Err("argument JSON exceeds its byte limit".into()),
    }
}

fn write_json(out: &mut impl Write, value: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn failure(code: &str, message: impl Into<String>) -> ControlResponse {
    ControlResponse {
        version: 1,
        ok: false,
        result: None,
        error: Some(RuntimeError::new(code, message)),
    }
}

fn report(response: ControlResponse) -> Result<(), Box<dyn Error>> {
    write_json(&mut io::stdout().lock(), &response)?;
    if response.ok {
        Ok(())
    } else {
        Err("runtime request was rejected; see the structured response".into())
    }
}

fn revision(text: &str) -> Result<u64, Box<dyn Error>> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("revision must be an unsigned decimal integer".into());
    }
    Ok(text.parse()?)
}

fn remote(address: &str, command: Command) -> Result<(), Box<dyn Error>> {
    let address: SocketAddr = address.parse()?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("control address must be a loopback IP and nonzero port".into());
    }
    let token = std::env::var("FLUXR_CONTROL_TOKEN")
        .map_err(|_| "FLUXR_CONTROL_TOKEN is required for TCP control")?;
    if token.is_empty() {
        return Err("FLUXR_CONTROL_TOKEN must not be empty".into());
    }
    let request = ControlRequest {
        version: 1,
        token,
        command,
    };
    let line = exchange(address, &request)?;
    let response: ControlResponse = serde_json::from_slice(&line)?;
    if response.version != 1 {
        return Err("unsupported control response version".into());
    }
    report(response)
}

fn exchange(
    address: SocketAddr,
    request: &impl serde::Serialize,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut payload = serde_json::to_vec(request)?;
    if payload.len() + 1 > MAX_WIRE {
        return Err("control request exceeds its byte limit".into());
    }
    payload.push(b'\n');
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.write_all(&payload)?;
    let mut line = Vec::new();
    let size = BufReader::new(stream)
        .take(MAX_WIRE as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if size == 0 || size > MAX_WIRE || !line.ends_with(b"\n") {
        return Err("control response is missing, truncated, or oversized".into());
    }
    Ok(line)
}

fn pinned_response(
    line: &[u8],
    expected: &ModulePin,
) -> Result<PinnedControlResponse, Box<dyn Error>> {
    let response: PinnedControlResponse = serde_json::from_slice(line).map_err(
        |_| "peer does not support the required pinned control profile; evaluation was not retried",
    )?;
    if response.protocol != PINNED_CONTROL_PROTOCOL
        || response.receipt.requested != *expected
        || response
            .receipt
            .executed
            .as_ref()
            .is_some_and(|pin| pin != expected)
        || response.receipt.result.is_some() == response.receipt.error.is_some()
        || (response.receipt.result.is_some()
            && response.receipt.executed.as_ref() != Some(expected))
        || (response.receipt.executed.is_some()
            && response.receipt.observed.as_ref() != Some(expected))
    {
        return Err("pinned control response protocol or identity differs".into());
    }
    Ok(response)
}

fn remote_pinned(address: &str, call: PinnedCall) -> Result<(), Box<dyn Error>> {
    let address: SocketAddr = address.parse()?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("control address must be a loopback IP and nonzero port".into());
    }
    let token = std::env::var("FLUXR_CONTROL_TOKEN")
        .map_err(|_| "FLUXR_CONTROL_TOKEN is required for TCP control")?;
    if token.is_empty() {
        return Err("FLUXR_CONTROL_TOKEN must not be empty".into());
    }
    let request = PinnedControlRequest {
        protocol: PINNED_CONTROL_PROTOCOL.into(),
        token,
        call,
    };
    let line = exchange(address, &request)?;
    let response = pinned_response(&line, &request.call.expected)?;
    write_json(&mut io::stdout().lock(), &response)?;
    if response.receipt.error.is_some() {
        return Err("pinned evaluation failed; see the structured receipt".into());
    }
    Ok(())
}

enum Frame {
    End,
    Invalid,
    Request(Vec<u8>),
}

fn read_frame(input: &mut impl BufRead, limit: usize) -> io::Result<Frame> {
    let mut line = Vec::new();
    let count = input.take(limit as u64 + 1).read_until(b'\n', &mut line)?;
    Ok(if count == 0 {
        Frame::End
    } else if count > limit || !line.ends_with(b"\n") {
        Frame::Invalid
    } else {
        Frame::Request(line)
    })
}

fn serve(
    runtime: &Runtime,
    input: impl BufRead,
    mut output: impl Write,
) -> Result<(), Box<dyn Error>> {
    let token = std::env::var("FLUXR_CONTROL_TOKEN").unwrap_or_default();
    let mut input = input;
    loop {
        let line = match read_frame(&mut input, MAX_WIRE)? {
            Frame::End => return Ok(()),
            Frame::Invalid => {
                write_json(
                    &mut output,
                    &failure("input_limit", "control line is oversized or incomplete"),
                )?;
                return Err("control input framing failed".into());
            }
            Frame::Request(line) => line,
        };
        let response = handle_control_line(runtime, &line, &token);
        output.write_all(&encode_control_line(response)?)?;
        output.flush()?;
    }
}

fn compiler_digest() -> Result<[u8; 32], Box<dyn Error>> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(fs::read(std::env::current_exe()?)?).into())
}

/// Host-owned bootstrap, independent of released synchronous v1 requests.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskServerConfig {
    listen: SocketAddr,
    control_listen: SocketAddr,
    credentials: std::collections::BTreeMap<String, String>,
    modules: Vec<TaskModuleConfig>,
    worlds: Vec<TaskWorldConfig>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskModuleConfig {
    name: String,
    source: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskWorldConfig {
    owner: String,
    pin: fluxr::tasks::WorldPin,
    schema: fluxr::tasks::step::StateSchema,
    memory: std::collections::BTreeMap<String, i32>,
}
fn serve_tasks(path: &str) -> Result<(), Box<dyn Error>> {
    let config: TaskServerConfig =
        serde_json::from_slice(&read_bounded(fs::File::open(path)?, MAX_SOURCE)?)?;
    if config.modules.len() > 256 || config.worlds.len() > 128 || config.credentials.len() > 128 {
        return Err("task bootstrap exceeds bounds".into());
    }
    let runtime = std::sync::Arc::new(Runtime::new());
    for module in config.modules {
        runtime.install(&module.name, None, &module.source)?;
    }
    let control = fluxr::tasks::control::Control::new(runtime, Default::default())?;
    for world in config.worlds {
        control.register_world(world.owner, world.pin, world.schema, world.memory)?;
    }
    let (server, reserved) = fluxr::tasks::transport::Server::start(
        control,
        config.listen,
        config.control_listen,
        config.credentials,
        Default::default(),
    )?;
    write_json(
        &mut io::stdout().lock(),
        &serde_json::json!({"protocol":fluxr::tasks::control::PROTOCOL,"address":server.address(),"control_address":reserved}),
    )?;
    // The parent owns session lifetime through inherited stdin. No checked code
    // executes here, and shutdown joins the finite checked worker lane.
    io::copy(&mut io::stdin().lock(), &mut io::sink())?;
    drop(server);
    Ok(())
}

fn build_arguments(
    args: &[String],
    default_compiler: impl FnOnce() -> io::Result<PathBuf>,
) -> io::Result<Vec<OsString>> {
    // The suffix after the first literal separator belongs solely to libtest.
    // It must neither suppress frontend defaults nor receive frontend options.
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let explicit_compiler = args[..separator]
        .iter()
        .any(|arg| arg == "--compiler" || arg.starts_with("--compiler="));
    let mut forwarded: Vec<OsString> = args.iter().map(OsString::from).collect();
    if !explicit_compiler {
        forwarded.splice(
            separator..separator,
            [
                OsString::from("--compiler"),
                default_compiler()?.into_os_string(),
            ],
        );
    }
    Ok(forwarded)
}

fn build(args: &[String]) -> Result<(), Box<dyn Error>> {
    // This command is a build-time convenience. Application execution never
    // invokes Python. The exact source-local implementation is the sole builder.
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/fluxr.py");
    if !tool.is_file() {
        return Err("build frontend is not installed beside this compiler; use the source checkout's tools/fluxr.py".into());
    }
    let python = std::env::var_os("FLUXR_PYTHON").unwrap_or_else(|| "python3".into());
    let mut command = std::process::Command::new(python);
    command
        .arg("-B")
        .arg(tool)
        .arg("build")
        .args(build_arguments(args, std::env::current_exe)?);
    let status = command.status()?;
    if !status.success() {
        return Err(format!("build frontend exited with {status}").into());
    }
    Ok(())
}

fn emit_aot(path: &str, output: &str) -> Result<(), Box<dyn Error>> {
    use sha2::{Digest, Sha256};
    let text = source(path)?;
    let document = fluxr::runtime::Document::parse(&text)?;
    let module = document.compile()?;
    let mut emitted = String::from("// Generated from checked FluxR by the shared compiler.\n");
    let mut bindings = String::new();
    let mut exports = Vec::new();
    for (index, name) in module.export_signatures().keys().enumerate() {
        match module.emit_native_binding(name) {
            Ok(code) => {
                emitted.push_str(&format!(
                    "#[allow(dead_code)]\nmod export_{index} {{\n{code}\n}}\n"
                ));
                bindings.push_str(&format!(
                    "    export_{index}::bind(runtime, name, revision)?;\n"
                ));
                exports.push(serde_json::json!({"name":name,"status":"aot"}));
            }
            Err(error) => exports.push(serde_json::json!({
                "name":name,"status":"vm","reason":error.to_string()
            })),
        }
        if emitted.len() > 16 * 1024 * 1024 {
            return Err("generated AOT code exceeds its byte limit".into());
        }
    }
    emitted.push_str("pub fn bind(runtime: &fluxr::runtime::Runtime, name: &str, revision: u64) -> Result<(), fluxr::runtime::RuntimeError> {\n");
    emitted.push_str(&bindings);
    emitted.push_str("    let _ = (runtime, name, revision);\n    Ok(())\n}\n");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    file.write_all(emitted.as_bytes())?;
    file.sync_all()?;
    write_json(
        &mut io::stdout().lock(),
        &serde_json::json!({
            "language_version":fluxr::runtime::LANGUAGE_VERSION,
            "compiler_contract":fluxr::structured::frontend::COMPILER_CONTRACT,
            "source_sha256":format!("{:x}",Sha256::digest(text.as_bytes())),
            "exports":exports,"output":output
        }),
    )?;
    Ok(())
}

fn serve_edits(
    path: &str,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), Box<dyn Error>> {
    let text = String::from_utf8(read_bounded(
        fs::File::open(path)?,
        edit_session::MAX_SOURCE_BYTES,
    )?)?;
    let mut session = EditSession::open(path, &text, compiler_digest()?)?;
    drop(text);
    // One inherited transport owns one opaque client. No JSON field selects
    // another client. Errors and EOF also drop all process-local state.
    let client = session.connect()?;
    let mut send = |response: Vec<u8>| -> io::Result<()> {
        output.write_all(&response)?;
        output.write_all(b"\n")?;
        output.flush()
    };
    send(session.ready())?;
    loop {
        match read_frame(&mut input, edit_session::MAX_REQUEST_BYTES + 1)? {
            Frame::End => {
                session.disconnect(&client);
                return Ok(());
            }
            Frame::Invalid => {
                send(session.framing_error("oversized or incomplete edit-session frame"))?;
                return Err("edit-session input framing failed".into());
            }
            Frame::Request(mut line) => {
                line.pop(); // LF. A preceding CR is JSON whitespace.
                send(session.handle_line(&client, &line))?;
            }
        }
    }
}

pub fn run(args: &[String]) -> Result<(), Box<dyn Error>> {
    let Some(command) = args.first() else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = &args[1..];
    match (command.as_str(), rest) {
        ("edit-session", [path]) => {
            serve_edits(path, io::stdin().lock(), io::stdout().lock())?;
        }
        ("type-codes", [path]) => {
            let document = fluxr::structured::SourceDocument::parse_named(path, &source(path)?)?;
            if document.has_native_items() {
                return Err("type-codes requires checked-only source".into());
            }
            let text = document.compile()?.unified_text_with_type_codes()?;
            io::stdout().lock().write_all(text.as_bytes())?;
        }
        ("edit-context", [path, declaration])
        | ("edit-context", [path, declaration, _])
        | ("edit-context", [path, declaration, _, _])
        | ("edit-context", [path, declaration, _, _, _])
        | ("edit-node" | "edit-structure", [path, declaration, _, _]) => {
            // Offline inspection only. Persistent hosts retain the actual
            // CurrentContext ticket and use the library preparation API.
            use fluxr::collaboration::{DeclarationKey, Mode, Snapshot, Target, VersionedProgram};
            use fluxr::structured::{
                SourceDocument,
                authoring::{
                    Cancellation, QueryLimits,
                    current::{
                        CompletionRequest, ContextSelection, CurrentSource, MAX_REPORT_BYTES,
                        SourcePins,
                    },
                },
            };
            use sha2::{Digest, Sha256};
            if declaration.len() > 1024 {
                return Err("declaration selector exceeds byte limit".into());
            }
            let key: DeclarationKey = serde_json::from_str(declaration)?;
            let (pin, query) = match &rest[2..] {
                [] => (None, None),
                [flag] if matches!(flag.as_str(), "--brief" | "--agent") => (None, None),
                [flag, pin, query]
                    if matches!(flag.as_str(), "--agent" | "--complete" | "--suggest") =>
                {
                    if query.len() > QueryLimits::default().max_bytes {
                        return Err("context query exceeds byte limit".into());
                    }
                    (Some(pin), Some((flag.as_str(), query)))
                }
                [flag, pin] if command == "edit-context" && flag == "--blocks" => (Some(pin), None),
                [pin, _] if command != "edit-context" => (Some(pin), None),
                _ => return Err("unknown edit-context option".into()),
            };
            let text = source(path)?;
            if let Some(pin) = pin
                && *pin != format!("{:x}", Sha256::digest(text.as_bytes()))
            {
                return Err("stale source digest, refresh edit-context".into());
            }
            if command != "edit-context" && rest[3].len() > MAX_WIRE {
                return Err("edit JSON exceeds byte limit".into());
            }
            enum Query {
                Expand(ContextSelection),
                Complete(CompletionRequest),
                Suggest(CompletionRequest),
            }
            let query = match query {
                Some(("--complete", json)) => Some(Query::Complete(serde_json::from_str(json)?)),
                Some(("--suggest", json)) => Some(Query::Suggest(serde_json::from_str(json)?)),
                Some((_, json)) => Some(Query::Expand(serde_json::from_str(json)?)),
                None => None,
            };
            let document = SourceDocument::parse_named(path, &text)?;
            document.compile()?;
            if command == "edit-context" && rest.len() == 4 {
                let i = document
                    .source
                    .functions
                    .iter()
                    .position(|f| f.name == key.name && f.receiver == key.receiver)
                    .ok_or("unknown declaration")?;
                let function = &document.source_map().functions()[i];
                let blocks = function.blocks();
                let rows: Vec<_> = blocks
                    .iter()
                    .take(QueryLimits::default().max_items)
                    .map(|block| {
                        (
                            block.span().start,
                            block.span().end,
                            block.statements().len(),
                        )
                    })
                    .collect();
                write_json(
                    &mut io::stdout().lock(),
                    &serde_json::json!({
                        "analysis_only": true, "source": function.identity(),
                        "blocks": rows, "truncated": rows.len() < blocks.len(),
                    }),
                )?;
                return Ok(());
            }
            let pins = SourcePins::from_document(&document, 0, compiler_digest()?)?;
            let targets = document
                .source
                .functions
                .iter()
                .map(|f| {
                    let id = serde_json::to_string(&DeclarationKey {
                        receiver: f.receiver.clone(),
                        name: f.name.clone(),
                    })
                    .expect("declaration key");
                    Target {
                        id,
                        function: f.name.clone(),
                        receiver: f.receiver.clone(),
                        mode: Mode::Exclusive,
                    }
                })
                .collect();
            let program = VersionedProgram::new(Snapshot::new(document.source, targets)?);
            let cancel = Cancellation::default();
            let current = CurrentSource::open(program.capture(), &text, &pins, &cancel)?;
            let draft = current.begin(std::slice::from_ref(&key), &cancel)?;
            let context =
                draft.context(draft.binding(), &key, &[], QueryLimits::default(), &cancel)?;
            if command != "edit-context" {
                let edit = if command == "edit-node" {
                    let [before, after]: [String; 2] = serde_json::from_str(&rest[3])?;
                    StructureEdit::Node(before, after)
                } else {
                    serde_json::from_str(&rest[3])?
                };
                let next = edit.apply(&draft, &context, &cancel)?;
                let proposal = next.finish("offline", &cancel)?;
                let prepared = current.prepare(&[proposal], &cancel)?;
                if prepared.report().accepted.len() != 1 {
                    return Err("change rejected during preparation".into());
                }
                io::stdout()
                    .lock()
                    .write_all(prepared.source().as_bytes())?;
            } else if let Some(query) = query {
                // This offline inspection has no publication authority. A live
                // host retains the expanded ticket for any subsequent edit.
                let limits = QueryLimits::default();
                let (_, report) = match query {
                    Query::Expand(selection) => {
                        draft.expand_context_json(&context, &selection, limits, &cancel)?
                    }
                    Query::Complete(request) => {
                        draft.complete_context_json(&context, &request, limits, &cancel)?
                    }
                    Query::Suggest(request) => {
                        draft.suggest_context_json(&context, &request, limits, &cancel)?
                    }
                };
                println!("{report}");
            } else if rest.len() == 3 {
                println!(
                    "{}",
                    draft.brief_context_json(&context, MAX_REPORT_BYTES, &cancel)?
                );
            } else {
                println!("{}", context.to_json_limited(MAX_REPORT_BYTES)?);
            }
        }
        ("frontend-json", []) => {
            use fluxr::structured::frontend::{MAX_REQUEST_BYTES, handle_json};
            let mut input = Vec::new();
            io::stdin()
                .take(MAX_REQUEST_BYTES as u64 + 1)
                .read_to_end(&mut input)?;
            let output = handle_json(&input);
            io::stdout().lock().write_all(&output)?;
        }
        ("help" | "--help" | "-h", []) => println!("{USAGE}"),
        ("version" | "--version", []) => {
            write_json(
                &mut io::stdout().lock(),
                &serde_json::json!({
                    "language": "FluxR", "language_version": fluxr::runtime::LANGUAGE_VERSION,
                    "runtime": "embedded", "source_header": "fluxr 1"
                }),
            )?;
        }
        ("run", [path, export, tail @ ..]) if tail.len() <= 2 => {
            let runtime = fluxr::runtime::global();
            let install = runtime.execute(Command::Install {
                name: "main".into(),
                expected_revision: None,
                source: source(path)?,
            });
            if !install.ok {
                return report(install);
            }
            return report(runtime.execute(Command::Call {
                name: "main".into(),
                export: export.clone(),
                inputs: values(tail.get(1))?,
                arguments: values(tail.first())?,
                limits: Limits::default(),
            }));
        }
        ("test-suite", rest) => {
            if !fluxr::testing::run_cli(rest)? {
                return Err("FluxR test suite failed; see the test results".into());
            }
        }
        ("serve-tasks", [config]) => return serve_tasks(config),
        ("serve", []) => {
            return serve(
                &fluxr::runtime::global(),
                io::stdin().lock(),
                io::stdout().lock(),
            );
        }
        ("install", [address, name, expected, path]) => {
            return remote(
                address,
                Command::Install {
                    name: name.clone(),
                    expected_revision: if expected == "new" {
                        None
                    } else {
                        Some(revision(expected)?)
                    },
                    source: source(path)?,
                },
            );
        }
        ("call", [address, name, export, tail @ ..]) if tail.len() <= 2 => {
            return remote(
                address,
                Command::Call {
                    name: name.clone(),
                    export: export.clone(),
                    inputs: values(tail.get(1))?,
                    arguments: values(tail.first())?,
                    limits: Limits::default(),
                },
            );
        }
        ("call-pinned", [address, pin, export, tail @ ..]) if tail.len() <= 2 => {
            if pin.len() > MAX_WIRE {
                return Err("pin JSON exceeds its byte limit".into());
            }
            return remote_pinned(
                address,
                PinnedCall {
                    expected: serde_json::from_str(pin)?,
                    export: export.clone(),
                    arguments: values(tail.first())?,
                    inputs: values(tail.get(1))?,
                    limits: Limits::default(),
                },
            );
        }
        ("inspect", [address, name]) => {
            return remote(address, Command::Inspect { name: name.clone() });
        }
        ("list", [address]) => return remote(address, Command::List),
        ("remove", [address, name, expected]) => {
            return remote(
                address,
                Command::Remove {
                    name: name.clone(),
                    expected_revision: revision(expected)?,
                },
            );
        }
        ("import", [kind, path, output]) => {
            let kind = match kind.as_str() {
                "fa1" => ImportKind::Agent,
                "compact" => ImportKind::Compact,
                "fsm" => ImportKind::Fsm,
                "wk1" => ImportKind::Wordcode,
                _ => return Err("import format must be fa1, compact, fsm, or wk1".into()),
            };
            let bytes = read_bounded(fs::File::open(path)?, MAX_SOURCE)?;
            let text = import_source(kind, &bytes)?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(output)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        ("build", rest) if !rest.is_empty() => return build(rest),
        ("internal-emit-aot", [path, output]) => return emit_aot(path, output),
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_client_rejects_legacy_peer_without_downgrade() {
        let runtime = Runtime::new();
        let pin = ModulePin::from(
            &runtime
                .install("hot", None, "fluxr 1\npub value 0 uint ret 1u")
                .unwrap(),
        );
        let legacy = serde_json::to_vec(&failure("invalid_request", "unknown request")).unwrap();
        assert!(
            pinned_response(&legacy, &pin)
                .unwrap_err()
                .to_string()
                .contains("does not support")
        );
        let mut response = fluxr::runtime::handle_pinned_control_request(
            &runtime,
            PinnedControlRequest {
                protocol: PINNED_CONTROL_PROTOCOL.into(),
                token: "".into(),
                call: PinnedCall {
                    expected: pin.clone(),
                    export: "value".into(),
                    inputs: vec![],
                    arguments: vec![],
                    limits: Limits::default(),
                },
            },
            "",
        );
        assert!(pinned_response(&serde_json::to_vec(&response).unwrap(), &pin).is_ok());
        response.receipt.executed.as_mut().unwrap().revision = 2;
        assert!(pinned_response(&serde_json::to_vec(&response).unwrap(), &pin).is_err());
    }

    #[test]
    fn input_reader_stops_after_one_overflow_byte() {
        assert_eq!(read_bounded(&b"1234"[..], 4).unwrap(), b"1234");
        assert!(read_bounded(&b"12345"[..], 4).is_err());
    }

    #[test]
    fn revision_parser_does_not_accept_signs_or_overflow() {
        assert_eq!(revision("9").unwrap(), 9);
        for text in ["", "-1", "+1", " 1", "18446744073709551616"] {
            assert!(revision(text).is_err(), "{text}");
        }
    }

    #[test]
    fn client_rejects_non_loopback_before_reading_token_or_connecting() {
        assert!(
            remote("192.0.2.1:1234", Command::List)
                .unwrap_err()
                .to_string()
                .contains("loopback")
        );
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn os_strings(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn implicit_compiler_precedes_libtest_separator_and_preserves_arguments() {
        let args = strings(&[
            "project.json",
            "output",
            "--test",
            "--",
            "name with spaces",
            "--exact",
        ]);
        let actual = build_arguments(&args, || Ok(PathBuf::from("selected compiler"))).unwrap();
        assert_eq!(
            actual,
            os_strings(&[
                "project.json",
                "output",
                "--test",
                "--compiler",
                "selected compiler",
                "--",
                "name with spaces",
                "--exact",
            ])
        );
        let args = strings(&["project.json", "output"]);
        assert_eq!(
            build_arguments(&args, || Ok(PathBuf::from("selected compiler"))).unwrap(),
            os_strings(&["project.json", "output", "--compiler", "selected compiler"]),
        );
    }

    #[test]
    fn explicit_compiler_in_frontend_prefix_does_not_resolve_a_default() {
        for args in [
            strings(&[
                "project.json",
                "output",
                "--compiler",
                "explicit compiler",
                "--test",
                "--",
                "filter",
            ]),
            strings(&[
                "project.json",
                "output",
                "--compiler=explicit compiler",
                "--test",
                "--",
                "filter",
            ]),
        ] {
            let actual = build_arguments(&args, || {
                panic!("explicit compiler must not resolve a default")
            })
            .unwrap();
            assert_eq!(actual, args.iter().map(OsString::from).collect::<Vec<_>>());
        }
    }

    #[test]
    fn suffix_compiler_spellings_are_preserved_and_do_not_suppress_defaults() {
        for suffix in [
            vec!["--compiler", "literal value"],
            vec!["--compiler=literal value"],
            vec!["--", "--compiler"],
        ] {
            let mut args = strings(&["project.json", "output", "--test", "--"]);
            args.extend(strings(&suffix));
            let actual = build_arguments(&args, || Ok(PathBuf::from("selected compiler"))).unwrap();
            let mut expected = os_strings(&[
                "project.json",
                "output",
                "--test",
                "--compiler",
                "selected compiler",
                "--",
            ]);
            expected.extend(os_strings(&suffix));
            assert_eq!(actual, expected);
        }
    }
}
