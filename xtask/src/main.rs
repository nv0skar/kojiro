//! - `cargo xtask bundle [--install]`: release build → Kojiro.app + .dmg via cargo-packager.
//! - `cargo xtask mobile-deps`: fetch longbridge's `gpui-pre-mobile` 0.1.0 from crates.io into
//!   `target/gpui-pre-mobile` (checksum-verified) and bump its exact `gpui-pre` pins to the
//!   version gpui-kit uses. `crates/kojiro-mobile` builds against that copy, so no third-party
//!   source lives in this repository.

use std::{path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use cargo_packager::{
    PackageFormat, package,
    config::{AppCategory, Binary, ConfigBuilder, MacOsConfig},
};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().context("workspace root")?;
    match args.first().map(String::as_str) {
        Some("bundle") => bundle(root, &args),
        Some("mobile-deps") => mobile_deps(root),
        _ => anyhow::bail!("usage: cargo xtask bundle [--install] | cargo xtask mobile-deps"),
    }
}

/// Upstream pins `gpui-pre = "=0.3.5"`; gpui-kit 0.13 needs 0.3.16 (same API surface it uses).
const MOBILE: (&str, &str) = ("gpui-pre-mobile", "0.1.0");
const MOBILE_SHA256: &str = "edbbaa43d24f63e75b1134a2ddcf3d7b47d9d8f132f1a4fa269153dd48a88789";
const PIN: (&str, &str) = ("\"=0.3.5\"", "\"=0.3.16\"");

fn mobile_deps(root: &Path) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let (name, ver) = MOBILE;
    let url = format!("https://static.crates.io/crates/{name}/{name}-{ver}.crate");
    let mut bytes = Vec::new();
    ureq::get(&url).set("User-Agent", "kojiro-xtask").call()?.into_reader().read_to_end(&mut bytes)?;
    let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(sum == MOBILE_SHA256, "checksum mismatch for {name} {ver}: {sum}");
    let dest = root.join("target");
    let dir = dest.join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..])).unpack(&dest)?;
    std::fs::rename(dest.join(format!("{name}-{ver}")), &dir)?;
    let manifest = dir.join("Cargo.toml");
    let src = std::fs::read_to_string(&manifest)?;
    let n = src.matches(PIN.0).count();
    ensure!(n > 0, "no {} pins found; upstream changed?", PIN.0);
    std::fs::write(&manifest, src.replace(PIN.0, PIN.1))?;
    println!("{name} {ver} → {} ({n} pins bumped to {})", dir.display(), PIN.1);
    Ok(())
}

fn bundle(root: &Path, args: &[String]) -> Result<()> {

    let manifest: toml::Table = std::fs::read_to_string(root.join("Cargo.toml"))?.parse()?;
    let version = manifest["package"]["version"].as_str().context("package.version")?;

    let ok = Command::new(env!("CARGO")).args(["build", "--release", "-p", "kojiro"]).current_dir(root).status()?.success();
    ensure!(ok, "release build failed");

    let mut config = ConfigBuilder::new()
        .product_name("Kojiro")
        .identifier("dev.kojiro")
        .version(version)
        .description("Native chat client")
        .binaries([Binary::new("kojiro").main(true)])
        // `.icns` slots: 1x sizes plus 512@2x (density is read from the `@2x` suffix).
        .icons(["icon-16.png", "icon-32.png", "icon-128.png", "icon-256.png", "icon.png", "icon@2x.png"].map(|f| root.join("assets").join(f).to_string_lossy().into_owned()))
        .formats([PackageFormat::App, PackageFormat::Dmg])
        .out_dir(root.join("target/dist"))
        .macos(MacOsConfig::new().minimum_system_version("13.0"))
        .config()
        .clone();
    config.binaries_dir = Some(root.join("target/release"));
    config.category = Some(AppCategory::Productivity);

    let outputs = package(&config)?;
    for o in &outputs {
        for p in &o.paths {
            println!("{}", p.display());
        }
    }

    if args.iter().any(|a| a == "--install") {
        let app = outputs.iter().flat_map(|o| &o.paths).find(|p| p.extension().is_some_and(|e| e == "app")).context("no .app produced")?;
        let dest = Path::new("/Applications/Kojiro.app");
        // ditto preserves bundle metadata and code signature.
        let _ = std::fs::remove_dir_all(dest);
        ensure!(Command::new("ditto").arg(app).arg(dest).status()?.success(), "install failed");
        println!("installed {}", dest.display());
    }
    Ok(())
}
