fn main() {
    println!("cargo:rerun-if-changed={}", file!());
    println!("cargo:rustc-check-cfg=cfg(fluxr_dev_overlay)");
    if std::env::var("PROFILE").as_deref() == Ok("debug") {
        println!("cargo:rustc-cfg=fluxr_dev_overlay");
    }
}
