//! Checked integration tests for an application with real standard-library services.
use super::*;
mod services;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) struct Fixture {
    live: bool,
    services: Mutex<services::Services>,
    project: PathBuf,
    data: PathBuf,
    program: Arc<Program>,
    app: Mutex<Option<App>>,
}

impl Fixture {
    pub(super) fn call(&self, name: &str, args: &[Vm], arena: &Arena) -> Result<Value> {
        let arg = |i| arena.get(args.get(i).context("Missing fixture argument")?);
        match name {
            "test_root" => Ok(json!(self.project)),
            "test_invoke" | "test_error" => {
                let mut app = self.app.lock().unwrap();
                let result = app
                    .as_mut()
                    .context("Application is closed")?
                    .invoke(text(arg(0)?)?, arg(1)?.clone());
                if name == "test_error" {
                    Ok(json!(format!(
                        "{:#}",
                        result.err().context("Expected application failure")?
                    )))
                } else {
                    result
                }
            }
            "test_write" => {
                let path = join(&self.project, text(arg(0)?)?)?;
                fs::write(path, text(arg(1)?)?)?;
                Ok(Value::Null)
            }
            "test_mkdir" | "test_remove" | "test_read" | "test_base64" => {
                let path = join(&self.project, text(arg(0)?)?)?;
                match name {
                    "test_base64" => return Ok(json!(STANDARD.encode(read(&path)?))),
                    "test_read" => return Ok(json!(String::from_utf8(read(&path)?)?)),
                    "test_remove" => fs::remove_file(path)?,
                    _ => fs::create_dir_all(path)?,
                }
                Ok(Value::Null)
            }
            "test_git" => {
                let dir = join(&self.project, text(arg(0)?)?)?;
                services::git(&dir, arg(1)?)
            }
            "test_suite_load"
            | "test_suite_run"
            | "test_daemon"
            | "test_http"
            | "test_git_server"
            | "test_endpoint"
            | "test_endpoint_routes"
            | "test_requests" => {
                let input = if args.is_empty() {
                    &Value::Null
                } else {
                    arg(0)?
                };
                self.services.lock().unwrap().dispatch(name, self, input)
            }
            "test_wait" => {
                let ms = arg(0)?.as_u64().context("Expected milliseconds")?;
                ensure!(ms <= 250, "Fixture wait limit");
                std::thread::sleep(std::time::Duration::from_millis(ms));
                Ok(Value::Null)
            }
            "test_move" => {
                let from = join(&self.project, text(arg(0)?)?)?;
                let to = join(&self.project, text(arg(1)?)?)?;
                ensure!(
                    from != self.project && to != self.project && !to.exists(),
                    "Invalid fixture move"
                );
                fs::rename(from, to)?;
                Ok(Value::Null)
            }
            "test_restart" => {
                let mut app = self.app.lock().unwrap();
                drop(app.take());
                *app = Some(App::start(self.program.clone(), &self.data)?);
                Ok(Value::Null)
            }
            "test_exchange" => {
                ensure!(self.live, "Provider tests require --live");
                tokio::runtime::Handle::current()
                    .block_on(transport::exchange(arg(0)?, &self.program.config))
            }
            _ => bail!("Unknown test service {name}"),
        }
    }
}

fn case(program: &Arc<Program>, module: &Module, name: &str, live: bool) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("project");
    fs::create_dir(&project)?;
    let data = dir.path().join("state");
    let app = App::start(program.clone(), &data)?;
    let db = &mut Connection::open(data.join("state.sqlite3"))?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    let fixture = Fixture {
        live,
        services: Mutex::default(),
        project,
        data,
        program: program.clone(),
        app: Mutex::new(Some(app)),
    };
    let live = Mutex::default();
    let host = Bindings {
        runtime: &program.config["runtime"],
        live: &live,
        arena: Mutex::new(Arena {
            values: vec![Value::Null],
            bytes: 0,
        }),
        controls: Mutex::default(),
        fixture: Some(&fixture),
        db: Mutex::new(db),
        bundle: &program.bundle,
        assets: &program.assets,
        data: &fixture.data,
        error: Mutex::new(None),
    };
    let result = module.run_with_host(
        Invocation {
            export: name,
            inputs: &[],
            arguments: &[],
            limits: Limits {
                instructions: 2_000_000,
                cells: 2_000_000,
                frames: 64,
            },
        },
        &mut Workspace::default(),
        &host,
    );
    if let Some(error) = host.error.into_inner().unwrap() {
        bail!("{error}")
    }
    ensure!(result? == Vm::Bool(true), "Expected test to return true");
    Ok(())
}

/// Link checked helpers and tests together. Production code is linked separately
/// and cannot call test exports or use fixture services.
pub fn run(bundle: &Path, suite: &Path, live: bool) -> Result<()> {
    let program = Program::load(bundle)?;
    let mut paths = Vec::new();
    if suite.is_file() {
        ensure!(
            suite.extension().is_some_and(|s| s == "fluxr"),
            "Expected a FluxR suite"
        );
        paths.push(suite.to_owned());
    } else {
        for entry in fs::read_dir(suite)? {
            let entry = entry?;
            if entry.path().extension().is_some_and(|s| s == "fluxr") {
                ensure!(
                    entry.file_type()?.is_file(),
                    "Expected a regular suite file"
                );
                ensure!(paths.len() < 256, "Too many suite files");
                paths.push(entry.path());
            }
        }
        paths.sort();
        if let Some(common) = suite
            .parent()
            .map(|p| p.join("common.fluxr"))
            .filter(|p| p.is_file())
        {
            paths.push(common);
        }
    }
    let mut sources = application::sources(&program.bundle, &program.config)?;
    let mut size = 0;
    for path in paths {
        let source = read(&path)?;
        size += source.len();
        ensure!(size <= 32 * 1024 * 1024, "Suite exceeds size limit");
        sources.push(application::checked_text(source)?);
    }
    let modules: BTreeMap<_, _> = SourceDocument::compile_selected_entry_modules(
        sources.iter().map(String::as_str),
        |name| name.starts_with("test_") && !program.modules.contains_key(name),
    )?;
    let mut total = 0;
    let mut failed = 0;
    for (name, module) in &modules {
        total += 1;
        match case(&program, module, name, live) {
            Ok(()) => println!("PASS {name}"),
            Err(error) => {
                failed += 1;
                eprintln!("FAIL {name}: {error:#}");
            }
        }
    }
    ensure!(total > 0, "No test_ exports in suite");
    println!("{} passed, {failed} failed", total - failed);
    ensure!(failed == 0, "Application test failures");
    Ok(())
}
