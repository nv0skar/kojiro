//! `cargo xtask bundle [--install]`: release build → Kojiro.app + .dmg via cargo-packager.

use std::{path::Path, process::Command};

use anyhow::{Context, Result, ensure};
use cargo_packager::{
    PackageFormat, package,
    config::{AppCategory, Binary, ConfigBuilder, MacOsConfig},
};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ensure!(args.first().map(String::as_str) == Some("bundle"), "usage: cargo xtask bundle [--install]");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().context("workspace root")?;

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
