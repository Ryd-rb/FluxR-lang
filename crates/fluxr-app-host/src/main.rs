mod companion;
#[cfg(windows)]
mod desktop;
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use fluxr_app_host::{App, transport};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
#[derive(Clone)]
struct Server {
    app: Arc<Mutex<App>>,
    token: String,
    origin: String,
}
type Reply = Result<Json<Value>, (StatusCode, String)>;
fn access(s: &Server, h: &HeaderMap) -> bool {
    let header = |k: &str| h.get(k).and_then(|h| h.to_str().ok());
    header("host") == s.origin.strip_prefix("http://")
        && header("origin").is_none_or(|o| o == s.origin)
        && header("authorization").is_some_and(|h| h.strip_prefix("Bearer ") == Some(&s.token))
}
async fn command(
    State(s): State<Server>,
    Path(name): Path<String>,
    h: HeaderMap,
    Json(input): Json<Value>,
) -> Reply {
    if !access(&s, &h) {
        return Err((StatusCode::FORBIDDEN, "Invalid local session".into()));
    }
    #[cfg(windows)]
    if name == "choose_folder" {
        let folder = tokio::task::spawn_blocking(|| rfd::FileDialog::new().pick_folder())
            .await
            .map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Folder selection failed".into(),
                )
            })?;
        return Ok(Json(json!({"path":folder})));
    }
    if !s.app.lock().unwrap().metadata()["public"]
        .as_array()
        .is_some_and(|names| names.contains(&json!(name)))
    {
        return Err((StatusCode::NOT_FOUND, "Unknown action".into()));
    }
    invoke(s.app, &name, input)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("{e:#}")))
}
async fn invoke(app: Arc<Mutex<App>>, name: &str, input: Value) -> Result<Value> {
    let worker = app.clone();
    let export = name.to_owned();
    let v = tokio::task::spawn_blocking(move || worker.lock().unwrap().invoke(&export, input))
        .await??;
    for kind in ["$smart", "$http"] {
        let Some(plan) = v.get(kind) else { continue };
        let (config, private) = {
            let a = app.lock().unwrap();
            (a.metadata()["runtime"].clone(), a.data.clone())
        };
        let transfer = &config["transfers"][kind];
        anyhow::ensure!(
            transfer["allow"]
                .as_array()
                .is_some_and(|names| names.contains(&json!(name))),
            "Unexpected transfer"
        );
        let resume = transfer["resume"]
            .as_str()
            .context("Missing transfer continuation")?;
        let mut receipt = if kind == "$smart" {
            match fluxr_app_host::smart_http::exchange(plan, &private, &config).await {
                Ok(result) => json!({"result":result}),
                Err(error) => json!({"error":format!("{error:#}")}),
            }
        } else {
            fluxr_app_host::network::exchange(plan, &config).await
        };
        receipt["state"] = v["state"].clone();
        return app.lock().unwrap().invoke(resume, receipt);
    }
    Ok(v)
}
async fn work(
    app: Arc<Mutex<App>>,
    changed: Option<std::sync::mpsc::Sender<Value>>,
    #[cfg(fluxr_dev_overlay)] paused: Option<Arc<std::sync::atomic::AtomicBool>>,
) {
    let scheduler = app.lock().unwrap().metadata()["runtime"]["scheduler"].clone();
    let Some(poll) = scheduler["poll"].as_str() else {
        return;
    };
    let slots = Arc::new(tokio::sync::Semaphore::new(3));
    loop {
        #[cfg(fluxr_dev_overlay)]
        if paused
            .as_ref()
            .is_some_and(|p| p.load(std::sync::atomic::Ordering::Acquire))
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        let permit = slots.clone().acquire_owned().await.unwrap();
        let next = {
            let mut a = app.lock().unwrap();
            let before = a.change_count();
            let job = a.invoke(poll, Value::Null);
            if before != a.change_count() {
                notify(&changed);
            }
            job.map(|v| (v, a.metadata().clone()))
        };
        match next {
            Ok((v, config)) if !v.is_null() => {
                let app = app.clone();
                let changed = changed.clone();
                let scheduler = scheduler.clone();
                tokio::spawn(async move {
                    let _slot = permit;
                    if let Some(export) = v["local"].as_str() {
                        let outcome = invoke(
                            app.clone(),
                            export,
                            v.get("arguments").unwrap_or(&v).clone(),
                        )
                        .await;
                        let mut app = app.lock().unwrap();
                        if let Some(then) = v["then"].as_str() {
                            let next = match outcome {
                                Ok(result) => {
                                    json!({"job":v["job"],"state":v["state"],"result":result})
                                }
                                Err(e) => {
                                    json!({"job":v["job"],"state":v["state"],"error":format!("{e:#}")})
                                }
                            };
                            if let Err(e) = app.invoke(then, next) {
                                eprintln!("Local completion: {e:#}")
                            }
                        } else if let Err(e) = outcome {
                            let _ = app.invoke(
                                scheduler["failure"].as_str().unwrap_or(""),
                                json!({"job":v["job"],"state":v["state"],"error":format!("{e:#}")}),
                            );
                        }
                        notify(&changed);
                        return;
                    }
                    let exchange =
                        transport::exchange_with_progress(&v["transport"], &config, |summary| {
                            let mut app = app.lock().unwrap();
                            let before = app.change_count();
                            if let Err(error) = app.invoke(
                                scheduler["progress"].as_str().unwrap_or(""),
                                json!({
                                    "job": v["job"], "attempt": v["attempt"], "summary": summary,
                                }),
                            ) {
                                eprintln!("Provider progress: {error:#}");
                            }
                            if before != app.change_count() {
                                notify(&changed);
                            }
                        });
                    tokio::pin!(exchange);
                    let pulse_period = Duration::from_secs(15);
                    let mut pulse = tokio::time::interval_at(
                        tokio::time::Instant::now() + pulse_period,
                        pulse_period,
                    );
                    pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    let result = loop {
                        tokio::select! {
                            biased;
                            result = &mut exchange => break result,
                            _ = pulse.tick(), if changed.is_some() => notify(&changed),
                        }
                    };
                    let payload = match result {
                        Ok(body) => json!({"job":v["job"],"attempt":v["attempt"],"response":body}),
                        Err(e) => {
                            json!({"job":v["job"],"attempt":v["attempt"],"error":format!("{e:#}")})
                        }
                    };
                    let mut app = app.lock().unwrap();
                    if let Err(e) = app.invoke(
                        scheduler["complete"].as_str().unwrap_or(""),
                        payload.clone(),
                    ) {
                        let _ = app.invoke(
                            scheduler["failure"].as_str().unwrap_or(""),
                            json!({"job":v["job"],"attempt":v["attempt"],"body_received":payload.get("response").is_some(),"error":format!("{e:#}")}),
                        );
                    }
                    notify(&changed);
                });
            }
            result => {
                if let Err(e) = result {
                    eprintln!("Scheduler: {e:#}");
                }
                drop(permit);
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }
}
fn notify(channel: &Option<std::sync::mpsc::Sender<Value>>) {
    if let Some(tx) = channel {
        let _ = tx.send(json!({"type":"refresh"}));
    }
}
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "--version") {
        println!("fluxr-app-host {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.peek().is_some_and(|s| s == "--with-service") {
        args.next();
        return companion::run(&args.collect::<Vec<_>>()).await;
    }
    if args.peek().map(String::as_str) == Some("test") {
        args.next();
        let bundle = PathBuf::from(args.next().context("Expected application bundle")?);
        let tests = PathBuf::from(args.next().context("Expected test suite")?);
        let live = match args.next().as_deref() {
            None => false,
            Some("--live") => true,
            Some(_) => anyhow::bail!("Unexpected test argument"),
        };
        anyhow::ensure!(args.next().is_none(), "Unexpected test argument");
        return tokio::task::spawn_blocking(move || {
            fluxr_app_host::testing::run(&bundle, &tests, live)
        })
        .await?;
    }
    let bundle = PathBuf::from(
        args.next()
            .context("Usage: fluxr-app-host BUNDLE DATA [--view VIEW | --headless [PORT]]")?,
    );
    let data = PathBuf::from(args.next().context("Missing data directory")?);
    let mode = args.next();
    let app = Arc::new(Mutex::new(App::open(&bundle, &data)?));
    let port: u16 = match mode.as_deref() {
        Some("--call") => {
            use std::io::Read;
            let name = args.next().context("Missing public command")?;
            anyhow::ensure!(args.next().is_none(), "Unexpected argument");
            let mut app = app.lock().unwrap();
            anyhow::ensure!(app.metadata()["public"].as_array().is_some_and(|a|
                a.iter().any(|entry| entry.as_str() == Some(&name))), "Unknown public command");
            let mut bytes = Vec::new();
            std::io::stdin().take(1048577).read_to_end(&mut bytes)?;
            let input = fluxr_app_host::checked_data::parse(&bytes)?;
            let output = app.invoke(&name, input)?;
            println!("{}", serde_json::to_string(&output)?);
            return Ok(());
        }
        None | Some("--view") => {
            let view = if mode.is_some() {
                Some(args.next().context("Missing native view name")?)
            } else {
                None
            };
            anyhow::ensure!(args.next().is_none(), "Unexpected argument");
            #[cfg(windows)]
            return desktop::run(app, view.as_deref());
            #[cfg(not(windows))]
            let _ = view;
            #[cfg(not(windows))]
            anyhow::bail!("Native desktop requires Windows. Use --headless for the local API.");
        }
        Some("--headless") => args.next().as_deref().unwrap_or("0").parse()?,
        Some(port) => port.parse()?,
    };
    anyhow::ensure!(args.next().is_none(), "Unexpected argument");
    let socket = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let origin = format!("http://{}", socket.local_addr()?);
    let state = Server {
        app: app.clone(),
        token: uuid::Uuid::new_v4().simple().to_string(),
        origin: origin.clone(),
    };
    println!("Open {origin}/#{}", state.token);
    tokio::spawn(work(
        app,
        None,
        #[cfg(fluxr_dev_overlay)]
        None,
    ));
    let app = Router::new()
        .route("/", get(|| async {
            "FluxR local API\n\nSend POST /api/{operation} with a JSON body and Content-Type: application/json.\nSet Authorization: Bearer <session token>. Use the token after # in the startup URL.\n"
        }))
        .route("/api/{name}", post(command))
        .layer(DefaultBodyLimit::max(18 * 1024 * 1024))
        .with_state(state);
    axum::serve(socket, app).await?;
    Ok(())
}
