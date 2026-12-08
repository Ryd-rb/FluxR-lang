//! Prebuild once, then run this executable without Cargo/rustc. The library
//! adapter performs no publication. This demonstration's trusted host advances
//! code explicitly to demonstrate epoch conflict and context refresh; FLX-018
//! must additionally couple real world state at its safe point.
use fluxr::{
    collaboration::{DeclarationKey, Mode, Snapshot, Target, VersionedProgram},
    structured::{
        SourceDocument,
        authoring::{
            Cancellation, QueryLimits,
            current::{CurrentProposal, CurrentSource, EditFailure, MAX_REPORT_BYTES, SourcePins},
        },
    },
};
use std::error::Error;

fn key(name: &str) -> DeclarationKey {
    DeclarationKey {
        receiver: None,
        name: name.into(),
    }
}
fn edit(
    source: &CurrentSource,
    author: &str,
    body: &str,
) -> Result<CurrentProposal, Box<dyn Error>> {
    let cancel = Cancellation::default();
    let draft = source.begin(&[key("score")], &cancel)?;
    let context = draft.context(
        draft.binding(),
        &key("score"),
        &[],
        QueryLimits::default(),
        &cancel,
    )?;
    println!("{}", context.to_json_limited(MAX_REPORT_BYTES)?);
    Ok(draft
        .replace_body(&context, body, &cancel)?
        .finish(author, &cancel)?)
}
fn main() -> Result<(), Box<dyn Error>> {
    let text = include_str!("current_source_edit.fluxr");
    let document = SourceDocument::parse_named("score.fluxr", text)?;
    document.compile()?;
    // The host pins its actual compiler executable, rather than inventing a
    // revision for an agent to type. Native hosts provide their producer pin.
    use sha2::{Digest, Sha256};
    let compiler = Sha256::digest(std::fs::read(std::env::current_exe()?)?).into();
    let pins = SourcePins::from_document(&document, 0, compiler)?;
    let mut host = VersionedProgram::new(Snapshot::new(
        document.source,
        vec![Target {
            id: "score".into(),
            function: "score".into(),
            receiver: None,
            mode: Mode::Exclusive,
        }],
    )?);
    let cancel = Cancellation::default();
    let source = CurrentSource::open(host.capture(), text, &pins, &cancel)?;
    println!("{}", source.inspect(QueryLimits::default(), &cancel)?);
    let alice = edit(&source, "alice", "ret 10")?;
    let bob = edit(&source, "bob", "ret 20")?;
    let conflict = source.prepare(&[alice.clone(), bob], &cancel)?;
    assert_eq!(conflict.report().rejected.len(), 2);
    assert!(conflict.report().accepted.is_empty());
    println!("{}", conflict.report().to_json_limited(MAX_REPORT_BYTES)?);
    let stale = source.prepare(&[alice.clone()], &cancel)?;
    let first = source.prepare(&[alice], &cancel)?;
    let (candidate, published_text, report) = first.into_parts();
    // Simulated host boundary only: no game state exists in this example.
    host.activate(candidate, 0)?;
    println!("{}", report.to_json_limited(MAX_REPORT_BYTES)?);
    let error = host.activate(stale.into_parts().0, 1).unwrap_err();
    println!(
        "{}",
        EditFailure::publication(&error).to_json_limited(MAX_REPORT_BYTES)?
    );
    let document = SourceDocument::parse_named("score.fluxr", &published_text)?;
    let pins = SourcePins::from_document(
        &document,
        pins.buffer_version
            .checked_add(1)
            .ok_or("buffer exhausted")?,
        compiler,
    )?;
    let refreshed = CurrentSource::open(host.capture(), &published_text, &pins, &cancel)?;
    let revised = edit(&refreshed, "bob-refreshed", "ret 21")?;
    let prepared = refreshed.prepare(&[revised], &cancel)?;
    assert_eq!(prepared.candidate().base(), host.version());
    assert_eq!(host.version().epoch, 1);
    assert_eq!(prepared.report().accepted.len(), 1);
    println!("{}", prepared.report().to_json_limited(MAX_REPORT_BYTES)?);
    // Leave the refreshed candidate unactivated for a downstream coordinator.
    Ok(())
}
