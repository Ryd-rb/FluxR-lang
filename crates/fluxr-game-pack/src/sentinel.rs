//! Qualification-only fail-and-log helper. Never included in the distribution.
fn main() {
    use std::io::Write;
    let result = (|| -> std::io::Result<()> {
        let destination = std::env::var_os("FLUXR_SENTINEL_LOG")
            .ok_or_else(|| std::io::Error::other("FLUXR_SENTINEL_LOG required"))?;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(destination)?;
        writeln!(
            file,
            "compiler sentinel invoked: {} pid={}",
            std::env::current_exe()?.display(),
            std::process::id()
        )?;
        file.sync_all()
    })();
    if result.is_err() {
        std::process::exit(88);
    }
    std::process::exit(87);
}
