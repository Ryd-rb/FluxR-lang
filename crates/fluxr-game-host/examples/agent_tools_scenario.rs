#[path = "inspection/fixture.rs"]
mod fixture;
fn main() {
    let root = std::env::args_os().nth(1).expect("external fixture root");
    println!("{}", fixture::scenario(std::path::Path::new(&root)));
}
