//! Bounded, one-process observation example; no new scheduling or transport.
use fluxr::{
    runtime::Runtime,
    structured::{Limits, Value, Workspace},
    tasks::telemetry::*,
};
use sha2::{Digest, Sha256};
use std::{
    error::Error,
    io::{Read, Write},
};

pub fn run(args: &[String]) -> Result<(), Box<dyn Error>> {
    let [path, export, arguments, rest @ ..] = args else {
        return Err("usage: observe-json SOURCE EXPORT JSON_ARGUMENTS [JSON_LIMITS]".into());
    };
    if rest.len() > 1 {
        return Err("expected at most one limits object".into());
    }
    let arguments: Vec<Value> = serde_json::from_str(arguments)?;
    let limits = rest
        .first()
        .map(|text| serde_json::from_str::<Limits>(text))
        .transpose()?
        .unwrap_or_default();
    let mut source = String::new();
    std::fs::File::open(path)?
        .take(256 * 1024 + 1)
        .read_to_string(&mut source)?;
    if source.len() > 256 * 1024 {
        return Err("source exceeds byte limit".into());
    }
    // Host identity is the actual executable digest, not a package version or
    // a source revision misrepresented as a binary build identifier.
    let mut binary = std::fs::File::open(std::env::current_exe()?)?;
    let mut digest = Sha256::new();
    let mut chunk = [0; 64 * 1024];
    loop {
        let n = binary.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        digest.update(&chunk[..n]);
    }
    let mut recorder = Recorder::new(
        Box::new(MonotonicClock::new(format!("cli:{}", std::process::id()))),
        format!("sha256:{:x}", digest.finalize()),
        16,
        1,
    )?;
    let runtime = Runtime::new();
    let installed = runtime.install_observed("observed", None, &source, &mut recorder);
    let result = installed
        .and_then(|_| runtime.snapshot("observed"))
        .and_then(|snapshot| {
            snapshot.call_observed(
                export,
                &[],
                &arguments,
                limits,
                &mut Workspace::default(),
                &mut recorder,
            )
        });
    // Values/errors remain in normal call results; observations retain no user
    // arguments, state, host payloads, tokens, or arbitrary error messages.
    let bytes = recorder.inspect_json(0, 4)?;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&bytes)?;
    stdout.write_all(b"\n")?;
    result?;
    Ok(())
}
