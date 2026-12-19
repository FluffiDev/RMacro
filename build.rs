// Embeds the application icon (and version info) into the Windows executable,
// so Explorer, shortcuts and the taskbar show it.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/rmacro.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/rmacro.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to embed the Windows icon resource");
    }
}
