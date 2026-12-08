//! Build once. This process performs checked edits and safe-point publication
//! with an empty PATH, without starting Cargo/rustc or replacing the executable.
use fluxr_game_host::{
    Host,
    publication::{Bounds, ControlRequest, Coordinator, PrepareRequest},
    simulation::{Configuration, Effects},
};
use sha2::{Digest, Sha256};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: live_patch GAME.json")?;
    let binary = std::fs::read(std::env::current_exe()?)?;
    let compiler: [u8; 32] = Sha256::digest(&binary).into();
    let executable = format!("{:x}", Sha256::digest(&binary));
    let mut host = Host::new();
    let mut c = Coordinator::new(host.load(std::path::Path::new(&path))?, Bounds::default())?;
    let pid = std::process::id();
    let old = c.generation();
    let mut prepared = old.code.prepare(Default::default())?;
    let delayed = prepared.evaluate(&old.world)?;
    let before = c.simulate(Configuration::default(), |sim| {
        sim.step(&[Default::default()], &mut Effects::headless())
    })?;
    if let Some(e) = before.fault {
        return Err(e.into());
    }
    println!(
        "{}",
        serde_json::json!({"event":"before_patch","pid":pid,"world":c.inspect().world,"state":c.generation().world.state(),"executable":executable})
    );
    let capture = c.capture();
    let worker = std::thread::spawn(move || {
        capture.prepare_request(serde_json::from_value::<PrepareRequest>(serde_json::json!({
        "edits":[{"receiver":null,"name":"game_frame","tail":"ret new Frame 3 add state 10 list enum Draw 0 false"}],"state_revision":null
    })).unwrap(),compiler)
    });
    c.queue(worker.join().map_err(|_| "preparation worker panic")??)?;
    println!("{}", c.handle(ControlRequest::ActivateNext {}));
    assert!(c.inspect().last_decision.as_ref().unwrap().accepted);
    assert!(c.commit_frame(delayed).is_err());
    let r = c.simulate(Configuration::default(), |sim| {
        sim.step(&[Default::default()], &mut Effects::headless())
    })?;
    if let Some(e) = r.fault {
        return Err(e.into());
    }
    assert_eq!(
        c.generation().world.state(),
        &fluxr::structured::Value::I64(13)
    );
    let after = std::fs::read(std::env::current_exe()?)?;
    assert_eq!(format!("{:x}", Sha256::digest(after)), executable);
    println!(
        "{}",
        serde_json::json!({"event":"live_patch_complete","pid":pid,"world":c.inspect().world,
        "state":c.generation().world.state(),"executable":executable,"stale_rejected":true})
    );
    Ok(())
}
