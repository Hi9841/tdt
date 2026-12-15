fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Match macOS/Linux's 8 MB main-thread stack so unoptimized debug builds
        // running Rune's layout/renderer frames never hit Windows' 1 MB default.
        println!("cargo:rustc-link-arg-bin=TDT=/STACK:8388608");
    }
    println!("cargo:rerun-if-changed=assets/tdt.ico");
    println!("cargo:rerun-if-changed=assets/tdt.rc");
    embed_resource::compile("assets/tdt.rc", embed_resource::NONE)
        .manifest_optional()
        .ok();
}
