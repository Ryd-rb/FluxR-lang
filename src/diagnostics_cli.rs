//! A bounded machine-readable frontend mode. Protocol output is stdout only;
//! main's ordinary error/telemetry rendering remains on stderr.
use fluxr::structured::{SourceDocument, diagnostics::MAX_JSON_BYTES};
use std::{error::Error, fs::File, io::Read};

pub fn check(args: &[String]) -> Result<(), Box<dyn Error>> {
    let result = (|| {
        let [path] = args else {
            return Err("usage: fluxr-cli check-json SOURCE".into());
        };
        let mut bytes = Vec::new();
        File::open(path)?
            .take(8 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err("FluxR source exceeds byte limit".into());
        }
        let source = std::str::from_utf8(&bytes)?;
        SourceDocument::parse_named(path, source)?.compile()?;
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
