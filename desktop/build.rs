fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=assets/tdt.ico");
    println!("cargo:rerun-if-changed=assets/tdt.rc");
    embed_resource::compile("assets/tdt.rc", embed_resource::NONE)
        .manifest_optional()
        .ok();
}
