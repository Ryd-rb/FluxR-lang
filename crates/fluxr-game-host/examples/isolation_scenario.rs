#[path = "experiments/fixture.rs"]
mod fixture;
fn main() {
    let root = std::path::PathBuf::from(
        std::env::args_os()
            .nth(1)
            .expect("absolute external scenario output root"),
    );
    let result = fixture::four_clients(&root);
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}
