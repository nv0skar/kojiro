//! macOS: `assets/Info.plist` (dictation's microphone and speech-recognition usage strings) linked
//! into `kojiro_gui` itself, so the bare binary a release installs can ask for those permissions;
//! the `.app` from `cargo xtask bundle` carries the same strings in its own Info.plist.

fn main() {
    println!("cargo:rerun-if-changed=assets/Info.plist");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/Info.plist");
        println!("cargo:rustc-link-arg-bin=kojiro_gui=-Wl,-sectcreate,__TEXT,__info_plist,{}", plist.display());
    }
}
