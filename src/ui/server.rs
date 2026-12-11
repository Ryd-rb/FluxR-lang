//! Loopback browser and stateless Streamable HTTP MCP endpoints for one running UI.
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::Semaphore};

use crate::ui::{
    live::{LiveUi, UiEvent},
    mcp, web,
};

/// Entry point for `fluxr-cli ui APPLICATION.fluxr [PORT]`.
pub fn run(args: &[String]) -> Result<()> {
    let (ui, port) = load_application(args, "ui")?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async {
            let listener = bind(port).await?;
            let addr = listener.local_addr()?;
            eprintln!("FluxR UI  http://{addr}/\nMCP       http://{addr}/mcp");
            serve(listener, ui).await
        })
}

pub(super) fn load_application(args: &[String], command: &str) -> Result<(LiveUi, u16)> {
    use anyhow::Context;
    use std::io::Read;
    ensure!(
        (1..=2).contains(&args.len()),
        "usage: fluxr-cli {command} APPLICATION.fluxr [PORT]"
    );
    let path = &args[0];
    let port: u16 = args
        .get(1)
        .map_or("0", String::as_str)
        .parse()
        .context("port must be 0..65535")?;
    let mut source = String::new();
    let limit = crate::ui::language::MAX_APPLICATION_SOURCE_BYTES;
    std::fs::File::open(path)
        .with_context(|| format!("open {path}"))?
        .take(limit as u64 + 1)
        .read_to_string(&mut source)?;
    ensure!(
        source.len() <= limit,
        "application source exceeds {} KiB",
        limit / 1024
    );
    let ui = LiveUi::from_source(&source)?;
    Ok((ui, port))
}

pub type SharedUi = Arc<Mutex<LiveUi>>;

#[derive(Clone)]
struct Host {
    ui: SharedUi,
    authority: String,
    origin: String,
    requests: Arc<Semaphore>,
    watches: Arc<Semaphore>,
}

type Failure = (StatusCode, Json<Value>);
fn failure(status: StatusCode, message: impl ToString) -> Failure {
    (status, Json(json!({"error":message.to_string()})))
}

pub async fn bind(port: u16) -> Result<TcpListener> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?)
}

/// Serve until the listener or wrapping task is dropped. An embedding host can retain
/// a clone of the same handle to publish feed updates or consume the current layout.
pub async fn serve_shared(listener: TcpListener, ui: SharedUi) -> Result<()> {
    let addr = listener.local_addr()?;
    ensure!(
        addr.ip().is_loopback(),
        "UI listener must use a loopback address"
    );
    axum::serve(listener, router(addr, ui)).await?;
    Ok(())
}

pub async fn serve(listener: TcpListener, ui: LiveUi) -> Result<()> {
    serve_shared(listener, Arc::new(Mutex::new(ui))).await
}

fn router(addr: SocketAddr, ui: SharedUi) -> Router {
    let host = Host {
        ui,
        authority: addr.to_string(),
        origin: format!("http://{addr}"),
        requests: Arc::new(Semaphore::new(8)),
        watches: Arc::new(Semaphore::new(32)),
    };
    Router::new()
        .route("/", get(async || Html(web::INDEX_HTML)))
        .route(
            "/client.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    web::CLIENT_JS,
                )
            }),
        )
        .route(
            "/style.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    web::STYLE_CSS,
                )
            }),
        )
        .route("/state", get(view))
        .route("/revision", get(revision))
        .route("/changes", get(changes))
        .route("/event", post(event))
        .route("/mcp", post(rpc))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(middleware::from_fn_with_state(host.clone(), same_origin))
        .with_state(host)
}

async fn same_origin(State(host): State<Host>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let mut authorities = headers.get_all(header::HOST).iter();
    let mut origins = headers.get_all(header::ORIGIN).iter();
    if authorities.next().map(HeaderValue::as_bytes) != Some(host.authority.as_bytes())
        || authorities.next().is_some()
        || origins
            .next()
            .is_some_and(|v| v.as_bytes() != host.origin.as_bytes())
        || origins.next().is_some()
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let slots = if request.uri().path() == "/changes" {
        host.watches
    } else {
        host.requests
    };
    let Ok(_permit) = slots.try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; form-action 'none'; base-uri 'none'; frame-ancestors 'none'"
    ));
    response
}

async fn with_ui<T: Send + 'static>(
    host: Host,
    work: impl FnOnce(&mut LiveUi) -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(move || {
        let mut ui = host
            .ui
            .lock()
            .map_err(|_| failure(StatusCode::INTERNAL_SERVER_ERROR, "UI thread failed"))?;
        Ok(work(&mut ui))
    })
    .await
    .map_err(|e| failure(StatusCode::INTERNAL_SERVER_ERROR, e))?
}

#[derive(Deserialize)]
struct ViewQuery {
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct Since {
    since: u64,
}
async fn changes(
    State(host): State<Host>,
    Query(since): Query<Since>,
) -> Result<Json<Value>, Failure> {
    let mut watch = with_ui(host, |ui| ui.subscribe()).await?;
    if *watch.borrow_and_update() == since.since {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(25), watch.changed()).await;
    }
    Ok(Json(json!({"revision":*watch.borrow()})))
}

async fn view(
    State(host): State<Host>,
    Query(size): Query<ViewQuery>,
) -> Result<Json<Value>, Failure> {
    with_ui(host, move |ui| ui.view(size.width, size.height))
        .await?
        .map(Json)
        .map_err(|e| failure(StatusCode::BAD_REQUEST, e))
}
async fn revision(State(host): State<Host>) -> Result<Json<Value>, Failure> {
    Ok(Json(
        with_ui(host, |ui| json!({"revision":ui.document().revision()})).await?,
    ))
}
async fn event(
    State(host): State<Host>,
    Json(input): Json<UiEvent>,
) -> Result<Json<Value>, Failure> {
    with_ui(host, move |ui| ui.event(input))
        .await?
        .map(Json)
        .map_err(|e| failure(StatusCode::CONFLICT, e))
}

async fn rpc(
    State(host): State<Host>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Response, Failure> {
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
        })
    {
        return Err(failure(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected application/json",
        ));
    }
    if headers.get("MCP-Protocol-Version").is_some_and(|v| {
        !mcp::VERSIONS
            .iter()
            .any(|version| v.as_bytes() == version.as_bytes())
    }) {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            "unsupported MCP protocol version",
        ));
    }
    let request = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(_) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Json(mcp::error(Value::Null, -32700, "Parse error")),
            )
                .into_response());
        }
    };
    let reply = with_ui(host, move |ui| mcp::handle(ui, request)).await?;
    Ok(match reply {
        Some(json) => Json(json).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    })
}
