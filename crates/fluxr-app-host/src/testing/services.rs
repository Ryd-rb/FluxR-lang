use super::*;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn first_line(command: &mut Command) -> Result<(Process, String)> {
    let mut child = Process(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let output = child.0.stdout.take().context("Missing fixture stdout")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(output)
            .take(8192)
            .read_line(&mut line)
            .map(|_| line);
        let _ = tx.send(result);
    });
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .context("Fixture startup timed out")??;
    ensure!(!line.trim().is_empty(), "Fixture exited before startup");
    Ok((child, line.trim().to_owned()))
}

pub(super) fn git(dir: &Path, args: &Value) -> Result<Value> {
    let args: Vec<&str> = args
        .as_array()
        .context("Expected Git arguments")?
        .iter()
        .map(text)
        .collect::<Result<_>>()?;
    let (op, rest) = args.split_first().context("Missing Git fixture command")?;
    ensure!(
        matches!(
            *op,
            "init"
                | "add"
                | "commit"
                | "rev-parse"
                | "status"
                | "show"
                | "diff"
                | "branch"
                | "checkout"
                | "ls-files"
                | "log"
                | "tag"
                | "rm"
        ),
        "Unsupported Git fixture command"
    );
    ensure!(
        rest.len() <= 32
            && rest.iter().all(|v| v.len() <= 4096
                && !v.contains(['\0', '\r', '\n', '\\'])
                && !Path::new(v).is_absolute()
                && !v.split('/').any(|p| p == "..")
                && (!v.starts_with('-')
                    || matches!(
                        *v,
                        "-b" | "-B"
                            | "-q"
                            | "-m"
                            | "-M"
                            | "-d"
                            | "-D"
                            | "-a"
                            | "-f"
                            | "--"
                            | "--bare"
                            | "--initial-branch=main"
                            | "--short"
                            | "--porcelain"
                            | "--cached"
                            | "--staged"
                            | "--detach"
                            | "--name-only"
                            | "--oneline"
                            | "--allow-empty"
                            | "--stage"
                            | "--hard"
                            | "--verify"
                            | "--quiet"
                    ))),
        "Unsupported Git fixture argument"
    );
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "--no-pager",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            &format!("core.hooksPath={null}"),
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    ensure!(
        out.status.success(),
        "Git fixture failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    ensure!(out.stdout.len() <= LIMIT, "Git fixture output limit");
    Ok(json!(String::from_utf8(out.stdout)?.trim()))
}

#[derive(Default)]
pub(super) struct Services {
    suite: Option<fluxr::testing::Suite>,
    daemon: Option<Process>,
    git_server: Option<Process>,
    endpoint_url: String,
    replies: Arc<Mutex<Value>>,
    endpoint: Option<tokio::task::JoinHandle<()>>,
    requests: Arc<Mutex<Vec<Value>>>,
    origin: String,
    token: String,
}
impl Drop for Services {
    fn drop(&mut self) {
        if let Some(task) = self.endpoint.take() {
            task.abort();
        }
    }
}
impl Services {
    pub(super) fn dispatch(&mut self, name: &str, fixture: &Fixture, arg: &Value) -> Result<Value> {
        let dir = fixture.data.parent().context("Missing fixture directory")?;
        match name {
            "test_suite_load" => {
                let path = join(&fixture.project, text(arg)?)?;
                self.suite = None;
                match fluxr::testing::load(&path) {
                    Ok(suite) => {
                        self.suite = Some(suite);
                        Ok(Value::Null)
                    }
                    Err(e) => Ok(json!({"error":e.to_string()})),
                }
            }
            "test_suite_run" => {
                let options = serde_json::from_value(arg.clone())?;
                match fluxr::testing::run(
                    self.suite.as_ref().context("No loaded test suite")?,
                    &options,
                ) {
                    Ok(report) => Ok(serde_json::to_value(report)?),
                    Err(e) => Ok(json!({"error":e.to_string()})),
                }
            }
            "test_git_server" => {
                ensure!(
                    self.git_server.is_none() && self.daemon.is_none(),
                    "Start the Git fixture before the daemon"
                );
                let repo = dir.join("sample.git");
                git(
                    dir,
                    &json!(["init", "--bare", "--initial-branch=main", "sample.git"]),
                )?;
                let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])?;
                let pem = dir.join("cert.pem");
                let key = dir.join("key.pem");
                fs::write(&pem, cert.cert.pem())?;
                fs::write(&key, cert.key_pair.serialize_pem())?;
                // Only expose the disposable bare repository to git-http-backend.
                let http = dir.join("remote");
                fs::create_dir(&http)?;
                fs::rename(repo, http.join("sample.git"))?;
                let (server, line) = first_line(
                    Command::new("python")
                        .args(["-I", "-c", include_str!("git_server.py")])
                        .arg(http)
                        .arg(pem)
                        .arg(key),
                )?;
                let port: u16 = line.parse()?;
                self.git_server = Some(server);
                Ok(json!(format!("https://localhost:{port}/sample.git")))
            }
            "test_daemon" => {
                ensure!(self.daemon.is_none(), "Daemon already started");
                drop(fixture.app.lock().unwrap().take());
                let mut cmd = Command::new(std::env::current_exe()?);
                cmd.arg(&fixture.program.bundle)
                    .arg(&fixture.data)
                    .args(["--headless", "0"]);
                for dest in fixture.program.config["destinations"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(_, v)| v)
                {
                    for key in ["key_env", "url_env", "token_file_env"] {
                        if let Some(var) = dest[key].as_str() {
                            cmd.env_remove(var);
                        }
                    }
                }
                for setting in ["connector_credentials", "git_credentials"] {
                    if let Some(prefix) = fixture.program.config["runtime"][setting].as_str()
                        && !prefix.is_empty()
                    {
                        for (name, _) in std::env::vars_os() {
                            if name
                                .to_string_lossy()
                                .to_ascii_uppercase()
                                .starts_with(&prefix.to_ascii_uppercase())
                            {
                                cmd.env_remove(name);
                            }
                        }
                    }
                }
                if self.git_server.is_some()
                    && let Some(var) = fixture.program.config["runtime"]["git_ca_file"].as_str()
                {
                    cmd.env(var, dir.join("cert.pem"));
                }
                if !arg.is_null() {
                    let name = text(&arg["destination"])?;
                    let var = text(&fixture.program.config["destinations"][name]["url_env"])?;
                    let path = text(&arg["path"])?;
                    ensure!(
                        !self.endpoint_url.is_empty()
                            && path.starts_with('/')
                            && !path.starts_with("//"),
                        "Expected a local test endpoint"
                    );
                    cmd.env(var, format!("{}{path}", self.endpoint_url));
                }
                let (daemon, line) = first_line(&mut cmd)?;
                let (origin, token) = line
                    .strip_prefix("Open ")
                    .and_then(|v| v.split_once("/#"))
                    .context("Missing daemon address")?;
                self.origin = origin.into();
                self.token = token.into();
                self.daemon = Some(daemon);
                Ok(json!(origin))
            }
            "test_http" => {
                ensure!(self.daemon.is_some(), "Start the test daemon first");
                let path = text(&arg["path"])?;
                ensure!(
                    path.starts_with('/') && !path.starts_with("//"),
                    "Expected a relative HTTP path"
                );
                tokio::runtime::Handle::current().block_on(async {
                    let client = reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .timeout(Duration::from_secs(30))
                        .build()?;
                    let url = format!("{}{path}", self.origin);
                    let mut request = if arg["method"] == "GET" {
                        client.get(url)
                    } else {
                        client.post(url).json(&arg["body"])
                    };
                    if arg["auth"] != false {
                        request = request.bearer_auth(&self.token);
                    }
                    for key in ["host", "origin"] {
                        if let Some(v) = arg[key].as_str() {
                            request = request.header(key, v);
                        }
                    }
                    let response = request.send().await?;
                    let status = response.status().as_u16();
                    let raw = response.bytes().await?;
                    ensure!(raw.len() <= LIMIT, "HTTP fixture response limit");
                    let body: Value = serde_json::from_slice(&raw)
                        .unwrap_or_else(|_| json!(String::from_utf8_lossy(&raw)));
                    Ok(json!({"status":status,"body":body}))
                })
            }
            "test_endpoint_routes" => {
                *self.replies.lock().unwrap() = arg.clone();
                Ok(Value::Null)
            }
            "test_endpoint" => {
                ensure!(self.endpoint.is_none(), "Endpoint already started");
                *self.replies.lock().unwrap() = arg.clone();
                let state = (self.replies.clone(), self.requests.clone());
                tokio::runtime::Handle::current().block_on(async {
                    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
                    let addr = listener.local_addr()?;
                    let app = axum::Router::new()
                        .fallback(endpoint_reply)
                        .with_state(state);
                    self.endpoint = Some(tokio::spawn(async move {
                        let _ = axum::serve(listener, app).await;
                    }));
                    self.endpoint_url = format!("http://{addr}");
                    Ok(json!(self.endpoint_url))
                })
            }
            "test_requests" => Ok(json!(*self.requests.lock().unwrap())),
            _ => bail!("Unknown fixture operation"),
        }
    }
}

type EndpointState = (Arc<Mutex<Value>>, Arc<Mutex<Vec<Value>>>);

async fn endpoint_reply(
    axum::extract::State((replies, requests)): axum::extract::State<EndpointState>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    bytes: axum::body::Bytes,
) -> (axum::http::StatusCode, String) {
    use axum::http::StatusCode;
    let mut log = requests.lock().unwrap();
    if log.len() >= 256 {
        return (StatusCode::TOO_MANY_REQUESTS, String::new());
    }
    log.push(json!({"method":method.as_str(),"path":uri.to_string(),"body":String::from_utf8_lossy(&bytes),
                    "idempotency":headers.get("idempotency-key").and_then(|h|h.to_str().ok())}));
    let mut replies = replies.lock().unwrap();
    let Some(route) = replies.get_mut(uri.path()) else {
        return (StatusCode::NOT_FOUND, String::new());
    };
    let reply = if let Some(sequence) = route.as_array_mut() {
        if sequence.is_empty() {
            return (StatusCode::GONE, String::new());
        }
        sequence.remove(0)
    } else {
        route.clone()
    };
    let status = reply["status"]
        .as_u64()
        .unwrap_or(200)
        .try_into()
        .ok()
        .and_then(|code| StatusCode::from_u16(code).ok())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        reply["body"]
            .as_str()
            .map_or_else(|| reply["body"].to_string(), str::to_owned),
    )
}
