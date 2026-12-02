//! Launch a manifest-declared loopback service for the lifetime of a host command.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::process::Command;

#[derive(Deserialize)]
struct Companion {
    program: String,
    arguments: Vec<String>,
    url_env: String,
    token_file_env: String,
    health_path: String,
}

pub async fn run(args: &[String]) -> Result<()> {
    let bundle = args
        .get(usize::from(args.first().is_some_and(|s| s == "test")))
        .context("Expected bundle")?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&fluxr_app_host::read(&Path::new(bundle).join("app.json"))?)?;
    let service: Companion = serde_json::from_value(manifest["companion"].clone())
        .context("Missing companion service")?;
    ensure!(
        service.health_path.starts_with('/') && !service.health_path.starts_with("//"),
        "Invalid readiness path"
    );
    let session = tempfile::Builder::new()
        .prefix("fluxr-service-")
        .tempdir()?;
    let token_path = session.path().join("socket.token");
    let mut random = [0u8; 32];
    getrandom::fill(&mut random)
        .map_err(|e| anyhow::anyhow!("Cannot generate service credential: {e}"))?;
    let token = STANDARD.encode(random);
    use sha2::Digest;
    let digest = format!("{:x}", sha2::Sha256::digest(token.as_bytes()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&token_path)?;
    use std::io::Write;
    file.write_all(token.as_bytes())?;
    drop(file);
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let url = format!("ws://127.0.0.1:{port}");
    let readiness = format!("http://127.0.0.1:{port}{}", service.health_path);
    let mut command = Command::new(service.program);
    for arg in service.arguments {
        command.arg(match arg.as_str() {
            "{url}" => &url,
            "{token_sha256}" => &digest,
            _ => &arg,
        });
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    drop(listener);
    let mut server = command
        .current_dir(session.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let outcome = async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(1))
            .build()?;
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                ensure!(
                    server.try_wait()?.is_none(),
                    "Companion exited during startup"
                );
                if client
                    .get(&readiness)
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success())
                {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .context("Companion readiness timed out")??;
        let mut host = Command::new(std::env::current_exe()?)
            .args(args)
            .env(service.url_env, url)
            .env(service.token_file_env, &token_path)
            .kill_on_drop(true)
            .spawn()?;
        tokio::select! {
            result=host.wait()=>ensure!(result?.success(),"FluxR host failed"),
            result=server.wait()=>{host.kill().await?;bail!("Companion exited: {}",result?);},
            result=tokio::signal::ctrl_c()=>{result?;host.kill().await?;},
        }
        Ok(())
    }
    .await;
    if server.try_wait()?.is_none() {
        server.kill().await?;
    }
    outcome
}
