fn main() {
    // `tauri dev` runs the bare binary (no .app bundle), so also embed the
    // usage strings in the executable; macOS needs them before it will show
    // the audio-capture and local-network permission prompts.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Info.plist");
        println!("cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
        println!("cargo:rerun-if-changed=Info.plist");
    }
    tauri_build::build()
}
