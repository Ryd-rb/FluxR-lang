#[path = "experiments/production_provider_fixture.rs"]
mod fixture;
fn main() {
    let root = std::env::var_os("FLUXR_GAME_TEST_ROOT").expect("external qualification root");
    let executable = std::env::current_exe().unwrap();
    let before = fluxr_game_host::digest(&std::fs::read(&executable).unwrap());
    let result = fixture::run(std::path::Path::new(&root));
    assert_eq!(
        before,
        fluxr_game_host::digest(&std::fs::read(&executable).unwrap())
    );
    println!(
        "{}",
        serde_json::json!({"result":result,"executable_sha256":before})
    );
}
