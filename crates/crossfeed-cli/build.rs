fn main() {
    // Embed Info.plist so macOS shows the audio-capture / local-network
    // usage strings when the CLI asks for those permissions.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Info.plist");
        println!("cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
        println!("cargo:rerun-if-changed=Info.plist");
    }
}
