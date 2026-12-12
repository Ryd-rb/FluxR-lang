//! A bounded machine-readable frontend mode. Protocol output is stdout only;
//! main's ordinary error/telemetry rendering remains on stderr.
use fluxr::structured::{
    SourceDocument,
    diagnostics::{DiagnosticRequest, MAX_JSON_BYTES, diagnose_source},
    frontend::MAX_SOURCE_BYTES,
};
use std::{error::Error, fs::File, io::Read};

fn read_source(path: &str) -> Result<String, Box<dyn Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err("FluxR source exceeds byte limit".into());
    }
    Ok(String::from_utf8(bytes)?)
}

pub fn check(args: &[String]) -> Result<(), Box<dyn Error>> {
    if let [path, flag, revision, budget] = args
        && flag == "--repair"
    {
        let report = diagnose_source(DiagnosticRequest {
            document: path,
            source: &read_source(path)?,
            expected_revision: Some(revision),
            max_json_bytes: budget.parse()?,
        })?;
        // The report has already been checked against the exact wire budget.
        // A trailing newline would exceed it at the boundary.
        serde_json::to_writer(std::io::stdout().lock(), &report)?;
        return match report.status {
            "checked" => Ok(()),
            "stale_source" => Err("stale source digest, refresh the source".into()),
            _ => Err("source rejected, see repair diagnostic".into()),
        };
    }
    let result = (|| {
        let [path] = args else {
            return Err("usage: fluxr-cli check-json SOURCE".into());
        };
        SourceDocument::parse_named(path, &read_source(path)?)?.compile()?;
        Ok::<(), Box<dyn Error>>(())
    })();
    match &result {
        Ok(()) => println!("{{\"ok\":true}}"),
        Err(error) => {
            if let Some(diagnostic) = error
                .downcast_ref::<fluxr::Error>()
                .and_then(fluxr::Error::diagnostic)
            {
                println!(
                    "{{\"ok\":false,\"diagnostic\":{}}}",
                    diagnostic
                        .to_json_limited(MAX_JSON_BYTES - 64)
                        .expect("fixed valid diagnostic budget")
                );
            } else {
                println!(
                    "{{\"ok\":false,\"diagnostic\":null,\"error\":\"source unavailable or invalid input\"}}"
                );
            }
        }
    }
    result
}
