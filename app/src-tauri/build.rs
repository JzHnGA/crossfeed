fn main() {
    // `tauri dev` runs the bare binary (no .app bundle), so also embed the
    // usage strings in the executable; macOS needs them before it will show
    // the audio-capture and local-network permission prompts.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Info.plist");
        println!("cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
        println!("cargo:rerun-if-changed=Info.plist");

        // The virtual audio device ships inside the app (see src/driver.rs
        // and tauri.macos.conf.json); build it before tauri_build checks
        // that the resource exists.
        let hal = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../hal");
        println!("cargo:rerun-if-changed={}", hal.join("CrossfeedPlugIn.c").display());
        println!("cargo:rerun-if-changed={}", hal.join("Info.plist").display());
        let ok = std::process::Command::new("make").arg("-C").arg(&hal).status().map(|s| s.success()).unwrap_or(false);
        assert!(ok, "building the HAL driver failed: run `make -C hal` to see why");
    }
    tauri_build::build()
}
