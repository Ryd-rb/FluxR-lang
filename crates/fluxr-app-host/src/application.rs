use crate::{join, read, text};
use anyhow::{Context, Result, ensure};
#[cfg(any(not(fluxr_dev_overlay), test))]
use fluxr::structured::{Module, SourceDocument};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub(super) fn checked_text(bytes: Vec<u8>) -> Result<String> {
    let mut text = String::from_utf8(bytes)?;
    // The released reader requires an LF header. Keep literal payload bytes intact.
    if text.starts_with("fluxr 1\r\n") {
        text.remove(7);
    }
    Ok(text)
}
pub(super) fn checked_source(path: &Path) -> Result<String> {
    checked_text(read(path)?)
}

#[cfg(any(not(fluxr_dev_overlay), test))]
pub fn link(bundle: &Path, config: &Value) -> Result<BTreeMap<String, Module>> {
    let sources = sources(bundle, config)?;
    Ok(SourceDocument::compile_entry_modules(
        sources.iter().map(String::as_str),
    )?)
}

pub(super) fn sources(bundle: &Path, config: &Value) -> Result<Vec<String>> {
    let modules = config["modules"]
        .as_array()
        .context("Missing module list")?;
    let mut sources = Vec::new();
    if let Some(libraries) = config.get("libraries") {
        for library in libraries.as_array().context("Expected library list")? {
            match text(library)? {
                "std/app" => sources.push(include_str!("../stdlib/app.fluxr").to_owned()),
                other => anyhow::bail!("Unknown standard library {other}"),
            }
        }
    }
    for module in modules {
        let path = join(bundle, text(module)?)?;
        sources.push(checked_source(&path)?);
    }
    Ok(sources)
}

/// A manifest can pin its text resources to the same launch as the linked code.
#[derive(Clone)]
pub struct Assets(Option<BTreeMap<String, String>>);

impl Assets {
    pub fn load(bundle: &Path, config: &Value) -> Result<Self> {
        let Some(list) = config.get("assets") else {
            return Ok(Self(None));
        };
        let mut entries = BTreeMap::new();
        let mut bytes = 0usize;
        for item in list
            .as_array()
            .context("Expected an application asset list")?
        {
            let name = text(item)?;
            let value = String::from_utf8(read(&join(bundle, name)?)?)?;
            bytes = bytes
                .checked_add(value.len())
                .context("Application asset size overflow")?;
            ensure!(
                bytes <= crate::LIMIT,
                "Application assets exceed the bundle byte limit"
            );
            ensure!(
                entries.insert(name.to_owned(), value).is_none(),
                "Duplicate application asset {name}"
            );
        }
        Ok(Self(Some(entries)))
    }

    pub fn get(&self, bundle: &Path, name: &str) -> Result<String> {
        if let Some(entries) = &self.0 {
            return entries
                .get(name)
                .cloned()
                .with_context(|| format!("Unknown application asset {name}"));
        }
        Ok(String::from_utf8(read(&join(bundle, name)?)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::App;
    use serde_json::json;
    use std::fs;

    #[test]
    fn bundle_link_preserves_current_minidx_semantics_and_failed_open_leaves_no_state() -> Result<()>
    {
        use fluxr::structured::{Invocation, Limits, Value as Vm};

        let temp = tempfile::tempdir()?;
        let bundle = temp.path().join("bundle");
        let data = temp.path().join("data");
        fs::create_dir(&bundle)?;
        let config = json!({"modules": ["helper.fluxr", "app.fluxr"]});
        fs::write(bundle.join("app.json"), serde_json::to_vec(&config)?)?;
        fs::write(
            bundle.join("helper.fluxr"),
            "fluxr 1\nfn scan 1 xs list float uint ret minidx xs",
        )?;
        fs::write(
            bundle.join("app.fluxr"),
            "fluxr 1\npub init 1 arg uint uint ret arg\npub pick 1 xs list float uint ret call scan 1 xs",
        )?;
        let modules = link(&bundle, &config)?;
        let arguments = [Vm::List(
            vec![Vm::F32(3.0f32.to_bits()), Vm::F32(1.0f32.to_bits())].into(),
        )];
        assert_eq!(
            modules["pick"].run(Invocation {
                export: "pick",
                inputs: &[],
                arguments: &arguments,
                limits: Limits::default(),
            })?,
            Vm::U64(1)
        );

        // Both compilation and parsing failures precede application state setup.
        for invalid in [
            "fluxr 1\npub broken 0 uint ret call missing 0",
            "fluxr 1\npub broken",
        ] {
            fs::write(bundle.join("app.fluxr"), invalid)?;
            assert!(App::open(&bundle, &data).is_err());
            assert!(!data.exists());
            // An already linked bundle remains usable after a failed candidate.
            assert_eq!(
                modules["pick"].run(Invocation {
                    export: "pick",
                    inputs: &[],
                    arguments: &arguments,
                    limits: Limits::default(),
                })?,
                Vm::U64(1)
            );
        }
        Ok(())
    }

    #[test]
    fn asset_version_stays_with_the_open_application_until_restart() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let bundle = temp.path().join("bundle");
        let data = temp.path().join("data");
        fs::create_dir(&bundle)?;
        fs::write(
            bundle.join("app.json"),
            r#"{"modules":["sample.fluxr"],"assets":["message.txt"]}"#,
        )?;
        fs::write(
            bundle.join("sample.fluxr"),
            r#"fluxr 1
pub init 1 arg uint uint ret 0u
pub message 1 arg uint uint ret host asset uint 1 uint host text uint 1 list uint utf8 "message.txt"
"#,
        )?;
        fs::write(bundle.join("message.txt"), "first")?;
        let mut application = App::open(&bundle, &data)?;
        fs::write(bundle.join("message.txt"), "second")?;
        assert_eq!(application.invoke("message", Value::Null)?, json!("first"));
        drop(application);
        assert_eq!(
            App::open(&bundle, &data)?.invoke("message", Value::Null)?,
            json!("second")
        );
        Ok(())
    }

    #[cfg(fluxr_dev_overlay)]
    fn preview_sql_fixture() -> Result<(tempfile::TempDir, App, &'static str)> {
        let temp = tempfile::tempdir()?;
        let bundle = temp.path().join("bundle");
        fs::create_dir(&bundle)?;
        fs::write(
            bundle.join("app.json"),
            r#"{"libraries":["std/app"],"modules":["sample.fluxr"]}"#,
        )?;
        let source = "fluxr 1\npub init 1 arg uint uint ret 0u\npub view 1 arg uint uint ret call query 2 arg call arr 0\n";
        fs::write(bundle.join("sample.fluxr"), source)?;
        let app = App::open(&bundle, &temp.path().join("data"))?;
        Ok((temp, app, source))
    }

    #[cfg(fluxr_dev_overlay)]
    #[test]
    fn staged_preview_keeps_app_accessible_and_rechecks_original_generation() -> Result<()> {
        use fluxr::dev_overlay::protocol::{ErrorCode, Problem};
        use fluxr::native_preview_worker::{Fence, Worker};
        use std::{
            sync::{Arc, Mutex, mpsc::sync_channel},
            time::Duration,
        };
        let (_temp, app, source) = preview_sql_fixture()?;
        app.db
            .execute_batch("CREATE TABLE normal(value INTEGER); INSERT INTO normal VALUES(1)")?;
        let app = Arc::new(Mutex::new(app));
        let capture = app.lock().unwrap().dev_capture();
        let mut worker = Worker::default();
        let (entered, started) = sync_channel(0);
        let (release, gate) = sync_channel(0);
        let text = source;
        worker
            .start(1_u64, move |_| {
                entered.send(()).unwrap();
                gate.recv().unwrap();
                capture
                    .prepare("sample.fluxr", Some(&text))
                    .map_err(|e| Problem::new(ErrorCode::Validation, &e.to_string()))
            })
            .map_err(|(_, p)| anyhow::anyhow!(p.message))?;
        started.recv_timeout(Duration::from_secs(3))?;
        {
            let mut active = app
                .try_lock()
                .expect("preparation cannot own the App mutex");
            let newer = format!("{source}\n");
            active.dev_replace("sample.fluxr", Some(&newer), |_| Ok(()))?;
            assert_eq!(active.dev_source("sample.fluxr")?, newer);
        }
        release.send(())?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let candidate = loop {
            if let Some((id, result)) = worker.take() {
                assert_eq!(id, 1);
                break result.map_err(|p| anyhow::anyhow!(p.message))?;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        };
        let mut live = app.lock().unwrap();
        assert!(
            live.dev_admit(candidate, &Fence::default(), |_| -> Result<()> {
                panic!("stale candidate reached SQL")
            })
            .unwrap_err()
            .to_string()
            .contains("stale_code")
        );
        let candidate = live.dev_capture().prepare("sample.fluxr", Some(&source))?;
        let fence = Fence::default();
        let old = live.dev_source("sample.fluxr")?;
        assert!(
            live.dev_admit(candidate, &fence, |app| {
                app.db.execute("UPDATE normal SET value=9", [])?;
                fence.cancel();
                Ok(())
            })
            .is_err()
        );
        assert_eq!(live.dev_source("sample.fluxr")?, old);
        assert_eq!(
            live.db
                .query_row("SELECT value FROM normal", [], |row| row.get::<_, i64>(0))?,
            1
        );
        Ok(())
    }

    #[cfg(fluxr_dev_overlay)]
    #[test]
    fn preview_sql_work_is_cumulative_and_cancel_is_pinned() -> Result<()> {
        use std::{sync::mpsc, time::Duration};
        let (_temp, mut app, source) = preview_sql_fixture()?;
        let control = app.dev_preview_control();
        let timeout = Duration::from_secs(10);
        let trial = format!("{source}\n");
        app.db
            .execute_batch("CREATE TABLE normal (value INTEGER); INSERT INTO normal VALUES(1)")?;
        app.live
            .get_mut()
            .unwrap()
            .put("draft".into(), json!("live"))?;
        // The recursive step has no natural terminator. This test-only
        // successor raises a separate error at a finite emergency ceiling.
        app.db.create_scalar_function(
            "single_line",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            |ctx| {
                let i = ctx.get::<i64>(0)?;
                if i >= 4096 {
                    return Err(rusqlite::Error::UserFunctionError(
                        "test ceiling reached".into(),
                    ));
                }
                Ok(i + 1)
            },
        )?;
        let long = json!(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT single_line(i) FROM n) SELECT count(*) FROM n"
        );
        for (budget, query, calls, expected_successes) in
            [(128, long, 1, 0), (256, json!("SELECT 1"), 3, 2)]
        {
            let mut completed = 0;
            let err = app
                .dev_replace_bounded("sample.fluxr", Some(&trial), budget, timeout, |app| {
                    app.db.execute("UPDATE normal SET value=2", [])?;
                    app.live
                        .get_mut()
                        .unwrap()
                        .put("draft".into(), json!("trial"))?;
                    for _ in 0..calls {
                        app.invoke("view", query.clone())?;
                        completed += 1;
                    }
                    Ok(())
                })
                .unwrap_err();
            assert!(err.to_string().contains("resource_limit"), "{err}");
            assert_eq!(completed, expected_successes);
            assert!(control.active().is_none());
            assert_eq!(app.live.get_mut().unwrap().get("draft"), json!("live"));
            assert_eq!(app.dev_source("sample.fluxr")?, source);
        }

        // Synchronize at the first row of a finite aggregate, before SQLite
        // can produce its single result. The cancel lane has no access to App.
        let (entered, wait) = mpsc::sync_channel(0);
        let (resume, next) = mpsc::sync_channel(0);
        let first = std::cell::Cell::new(true);
        app.db.create_scalar_function(
            "single_line",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            move |ctx| {
                if first.replace(false) {
                    entered.send(()).unwrap();
                    next.recv_timeout(timeout).unwrap();
                }
                ctx.get::<i64>(0)
            },
        )?;
        let outside = control.clone();
        let thread = std::thread::spawn(move || {
            wait.recv_timeout(timeout).unwrap();
            let pinned = outside.active().unwrap();
            let started = std::time::Instant::now();
            assert!(pinned.cancel());
            resume.send(()).unwrap();
            (pinned, started)
        });
        let aggregate = json!(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<50000) SELECT sum(single_line(i)) FROM n"
        );
        let err = app
            .dev_replace("sample.fluxr", Some(&trial), |app| {
                app.invoke("view", aggregate)
            })
            .unwrap_err();
        let owner_returned = std::time::Instant::now();
        assert!(err.to_string().contains("cancelled"), "{err}");
        let (old_attempt, cancel_started) = thread.join().unwrap();
        if std::env::var_os("FLUXR_OVERLAY_MEASURE").is_some() {
            println!(
                "OVERLAY_CANCEL_NS {}",
                owner_returned.duration_since(cancel_started).as_nanos()
            );
        }
        assert!(control.active().is_none());
        assert!(app.db.is_autocommit());
        assert_eq!(app.dev_source("sample.fluxr")?, source);
        app.invoke("view", json!("INSERT INTO normal VALUES(2)"))?;
        let rows = app.dev_replace("sample.fluxr", Some(&trial), |app| {
            assert!(!old_attempt.cancel());
            app.invoke("view", json!("SELECT value FROM normal ORDER BY value"))
        })?;
        assert_eq!(rows, json!([{"value":1},{"value":2}]));
        assert!(control.active().is_none());
        let last = control.clone();
        let late = app.dev_replace("sample.fluxr", Some(source), |_| {
            assert!(last.active().unwrap().cancel());
            Ok(()) // A successful frame arriving after cancellation.
        });
        assert!(late.unwrap_err().to_string().contains("cancelled"));
        assert_eq!(app.dev_source("sample.fluxr")?, trial);
        let expired =
            app.dev_replace_bounded("sample.fluxr", Some(source), 1024, Duration::ZERO, |_| {
                Ok(())
            });
        assert!(expired.unwrap_err().to_string().contains("resource_limit"));
        assert_eq!(app.dev_source("sample.fluxr")?, trial);
        Ok(())
    }

    #[cfg(fluxr_dev_overlay)]
    #[test]
    fn development_preview_sql_restores_normal_policy_after_each_trial() -> Result<()> {
        let (_temp, mut app, source) = preview_sql_fixture()?;
        app.db
            .execute_batch("CREATE TABLE retained (value INTEGER)")?;
        app.live
            .get_mut()
            .unwrap()
            .put("draft".into(), json!("live"))?;
        for sql in [
            "PRAGMA query_only=ON",
            "/* app */ PRAGMA query_only=ON",
            "EXPLAIN PRAGMA query_only=ON",
            "SAVEPOINT user_trial",
            "DELETE FROM retained",
            "CREATE TABLE another (id)",
            "SELECT missing_column",
        ] {
            assert!(
                app.dev_replace("sample.fluxr", Some(source), |app| {
                    app.live
                        .get_mut()
                        .unwrap()
                        .put("draft".into(), json!("trial"))?;
                    app.invoke("view", json!(sql))
                })
                .is_err(),
                "{sql}"
            );
            assert!(app.db.is_autocommit());
            assert_eq!(app.live.get_mut().unwrap().get("draft"), json!("live"));
            assert_eq!(
                app.invoke("view", json!("INSERT INTO retained VALUES(1)"))?,
                json!(1)
            );
        }
        let rows = app.dev_replace("sample.fluxr", Some(source), |app| {
            app.invoke(
                "view",
                json!("SELECT count(*) n, single_line('ok   now') label FROM retained"),
            )
        })?;
        assert_eq!(rows, json!([{"n":7,"label":"ok now"}]));
        eprintln!("bundled SQLite {}", rusqlite::version());
        Ok(())
    }

    #[cfg(fluxr_dev_overlay)]
    #[test]
    fn development_preview_checks_graph_rolls_back_state_and_retains_last_valid_program()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let bundle = temp.path().join("bundle");
        let data = temp.path().join("data");
        fs::create_dir(&bundle)?;
        fs::write(bundle.join("app.json"), r#"{"modules":["sample.fluxr"]}"#)?;
        let source = |message: &str| {
            format!(
                "fluxr 1\npub init 1 arg uint uint ret 0u\npub message 1 arg uint uint ret host text uint 1 list uint utf8 \"{message}\"\n"
            )
        };
        let original = source("first");
        fs::write(bundle.join("sample.fluxr"), &original)?;
        let mut app = App::open(&bundle, &data)?;
        app.db.execute_batch(
            "CREATE TABLE retained (value TEXT); INSERT INTO retained VALUES ('draft')",
        )?;
        let candidate = source("second");
        let result = app.dev_replace("sample.fluxr", Some(&candidate), |app| {
            app.db.execute("UPDATE retained SET value='preview'", [])?;
            app.invoke("message", Value::Null)
        })?;
        assert_eq!(result, json!("second"));
        assert_eq!(
            app.db
                .query_row("SELECT value FROM retained", [], |row| row
                    .get::<_, String>(0))?,
            "draft"
        );
        assert_eq!(app.invoke("message", Value::Null)?, json!("second"));
        for incompatible in [
            format!("{}pub extra 1 arg uint uint ret arg\n", source("extra")),
            source("signature")
                .replace("pub message 1 arg uint uint", "pub message 1 arg bool uint"),
            source("services").replace(
                "host text uint 1 list uint utf8 \"services\"",
                "host uuid uint 0",
            ),
        ] {
            assert!(
                app.dev_replace("sample.fluxr", Some(&incompatible), |_| Ok(()))
                    .is_err()
            );
        }
        assert!(
            app.dev_replace("sample.fluxr", Some("fluxr 1\npub broken"), |_| Ok(()))
                .is_err()
        );
        assert!(
            app.dev_replace::<()>(
                "sample.fluxr",
                Some(&source("rejected")),
                |_| anyhow::bail!("Rejected native frame")
            )
            .is_err()
        );
        assert_eq!(app.invoke("message", Value::Null)?, json!("second"));
        assert_eq!(fs::read_to_string(bundle.join("sample.fluxr"))?, original);
        app.dev_replace("sample.fluxr", None, |app| {
            assert_eq!(app.invoke("message", Value::Null)?, json!("first"));
            Ok(())
        })?;
        assert_eq!(app.invoke("message", Value::Null)?, json!("first"));
        Ok(())
    }
}
