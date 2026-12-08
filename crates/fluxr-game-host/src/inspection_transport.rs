//! Local JSON-lines owner adapter. The stdin peer inherits process authority;
//! remote embeddings authenticate Clients through the experiment broker instead.
use crate::{
    Fault, Result,
    experiments::{Budget, Manager},
    inspection::{self, Project, Tools},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, Read, Write},
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

pub fn serve(manifest: PathBuf, schema: Option<PathBuf>) -> Result<()> {
    let manager = Manager::new(
        BTreeMap::from([("stdio".into(), b"local-process-stdio-authority".to_vec())]),
        Budget::default(),
    )?;
    let client = manager.authenticate("stdio", b"local-process-stdio-authority")?;
    let checkpoint_schema = schema
        .map(|path| {
            serde_json::from_slice(&crate::manifest::read(&path, 65_536)?)
                .map_err(|e| Fault::new("invalid_argument", "agent_tools", e.to_string()))
        })
        .transpose()?;
    let project = Project {
        manifest,
        checkpoint_schema,
        conformance_checkpoints: false,
    };
    let mut tools = Tools::new(
        &manager,
        BTreeMap::from([("game".into(), project)]),
        None,
        false,
    )?;
    tools.connect(&client)?;
    let (send, receive) = mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("agent-tools-intake".into())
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
        .map_err(|e| Fault::new("capacity", "agent_tools", e.to_string()))?;
    let origin = Instant::now();
    let mut stdout = std::io::stdout().lock();
    loop {
        let now = origin.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        match receive.recv_timeout(Duration::from_millis(1)) {
            Ok(line) => {
                let response = tools.handle(&client, &line, now);
                let bytes = inspection::bounded_json(&response, inspection::MAX_BYTES)?;
                if stdout
                    .write_all(&bytes)
                    .and_then(|_| stdout.write_all(b"\n"))
                    .and_then(|_| stdout.flush())
                    .is_err()
                {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
        tools.advance(now, None);
    }
    tools.disconnect(
        &client,
        origin.elapsed().as_nanos().min(u64::MAX as u128) as u64,
    );
    // Drop owns cleanup; no hidden work continues after peer disconnect.
    Ok(())
}
