//! - `cargo xtask bundle [--install]`: release build → Kojiro.app + .dmg via cargo-packager.
//! - `cargo xtask ios [--no-build]`: the iOS app, unsigned: `mobile` built for `aarch64-apple-ios`
//!   (iOS 18 SDK, deployment target 18.0), assembled as `target/ios/Kojiro.app` with its
//!   Info.plist and icons, and zipped as `target/ios/Kojiro.ipa`. Signing is left to Xcode or
//!   whatever installs it.
//! - `cargo xtask icon`: the app icon's PNGs from `assets/src/icon.svg` (and `icon-small.svg` for
//!   16 and 32 px), rendered with resvg.
//! - `cargo xtask mobile-deps`: fetch longbridge's `gpui-pre-mobile` 0.1.0 from crates.io into
//!   `target/gpui-pre-mobile` (checksum-verified) and bump its exact `gpui-pre` pins to the
//!   version gpui-kit uses, then apply `mobile/gpui-pre-mobile.patch` (its port to that gpui's
//!   platform traits). `mobile` builds against that copy, so no third-party source lives in
//!   this repository.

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
        Some("icon") => icon(root),
        Some("ios") => ios(root, &args),
        _ => anyhow::bail!("usage: cargo xtask bundle [--install] | cargo xtask icon | cargo xtask mobile-deps"),
    }
}

/// Bundle id, name and version of the iOS app.
const IOS_ID: &str = "dev.nv0skar.kojiro";

fn ios(root: &Path, args: &[String]) -> Result<()> {
    use resvg::{tiny_skia, usvg};
    let mobile = root.join("mobile");
    if !args.iter().any(|a| a == "--no-build") {
        ensure!(
            Command::new("cargo").args(["build", "--release", "--target", "aarch64-apple-ios"]).current_dir(&mobile).env("IPHONEOS_DEPLOYMENT_TARGET", "18.0").status()?.success(),
            "cargo build for aarch64-apple-ios failed"
        );
    }
    let exe = mobile.join("target/aarch64-apple-ios/release/kojiro-mobile");
    ensure!(exe.exists(), "no {} (build it first)", exe.display());
    let out = root.join("target/ios");
    let app = out.join("Payload/Kojiro.app");
    if out.exists() {
        std::fs::remove_dir_all(&out)?;
    }
    std::fs::create_dir_all(&app)?;
    std::fs::copy(&exe, app.join("Kojiro"))?;
    // Icons: iPhone 60 pt @2x/@3x, iPad 76 pt @2x, 83.5 pt @2x, and the App Store 1024.
    let svg = std::fs::read(root.join("assets/src/icon.svg"))?;
    let tree = usvg::Tree::from_data(&svg, &usvg::Options::default())?;
    let icons = [("AppIcon60x60@2x.png", 120), ("AppIcon60x60@3x.png", 180), ("AppIcon76x76@2x~ipad.png", 152), ("AppIcon83.5x83.5@2x~ipad.png", 167), ("AppIcon1024.png", 1024)];
    for (name, size) in icons {
        let mut pixmap = tiny_skia::Pixmap::new(size, size).context("pixmap")?;
        let scale = size as f32 / tree.size().width();
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        pixmap.save_png(app.join(name))?;
    }
    let sdk = String::from_utf8(Command::new("xcrun").args(["--sdk", "iphoneos", "--show-sdk-version"]).output()?.stdout)?.trim().to_string();
    let version = env!("CARGO_PKG_VERSION");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>en</string>
	<key>CFBundleDisplayName</key><string>Kojiro</string>
	<key>CFBundleExecutable</key><string>Kojiro</string>
	<key>CFBundleIdentifier</key><string>{IOS_ID}</string>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>Kojiro</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>{version}</string>
	<key>CFBundleVersion</key><string>{version}</string>
	<key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>
	<key>CFBundleIcons</key>
	<dict><key>CFBundlePrimaryIcon</key><dict><key>CFBundleIconFiles</key><array><string>AppIcon60x60</string></array></dict></dict>
	<key>CFBundleIcons~ipad</key>
	<dict><key>CFBundlePrimaryIcon</key><dict><key>CFBundleIconFiles</key><array><string>AppIcon60x60</string><string>AppIcon76x76</string><string>AppIcon83.5x83.5</string></array></dict></dict>
	<key>DTPlatformName</key><string>iphoneos</string>
	<key>DTSDKName</key><string>iphoneos{sdk}</string>
	<key>DTPlatformVersion</key><string>{sdk}</string>
	<key>MinimumOSVersion</key><string>18.0</string>
	<key>LSRequiresIPhoneOS</key><true/>
	<key>UIDeviceFamily</key><array><integer>1</integer><integer>2</integer></array>
	<key>UIRequiredDeviceCapabilities</key><array><string>arm64</string></array>
	<key>UILaunchScreen</key><dict/>
	<key>UIApplicationSupportsIndirectInputEvents</key><true/>
	<key>UIStatusBarStyle</key><string>UIStatusBarStyleLightContent</string>
	<key>UIViewControllerBasedStatusBarAppearance</key><false/>
	<key>UIUserInterfaceStyle</key><string>Dark</string>
	<key>UISupportedInterfaceOrientations</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
	<key>UISupportedInterfaceOrientations~ipad</key><array><string>UIInterfaceOrientationPortrait</string><string>UIInterfaceOrientationPortraitUpsideDown</string><string>UIInterfaceOrientationLandscapeLeft</string><string>UIInterfaceOrientationLandscapeRight</string></array>
	<key>NSMicrophoneUsageDescription</key><string>Kojiro listens while you dictate a message.</string>
	<key>NSSpeechRecognitionUsageDescription</key><string>Kojiro turns your dictation into text, on this device when it can.</string>
	<key>NSLocalNetworkUsageDescription</key><string>Kojiro reaches agents and models on your network (kojiro bridge, local servers).</string>
</dict>
</plist>
"#
    );
    std::fs::write(app.join("Info.plist"), plist)?;
    std::fs::write(app.join("PkgInfo"), "APPL????")?;
    // Unsigned: an .ipa is the Payload folder, zipped.
    ensure!(
        Command::new("ditto").args(["-c", "-k", "--keepParent"]).arg(out.join("Payload")).arg(out.join("Kojiro.ipa")).status()?.success(),
        "zipping the .ipa failed"
    );
    println!("{}", app.display());
    println!("{} (unsigned)", out.join("Kojiro.ipa").display());
    Ok(())
}

/// The katana: every size the bundle lists, from the 1024 px drawing; the two smallest from a
/// simpler one (no hamon, no wrap) that stays legible at 16 px.
fn icon(root: &Path) -> Result<()> {
    use resvg::{tiny_skia, usvg};
    let assets = root.join("assets");
    let jobs: [(&str, &[(u32, &str)]); 2] = [
        ("icon.svg", &[(1024, "icon@2x.png"), (512, "icon.png"), (256, "icon-256.png"), (128, "icon-128.png")]),
        ("icon-small.svg", &[(32, "icon-32.png"), (16, "icon-16.png")]),
    ];
    for (svg, sizes) in jobs {
        let data = std::fs::read(assets.join("src").join(svg)).with_context(|| format!("assets/src/{svg}"))?;
        let tree = usvg::Tree::from_data(&data, &usvg::Options::default())?;
        for (size, out) in sizes {
            let mut pixmap = tiny_skia::Pixmap::new(*size, *size).context("pixmap")?;
            let scale = *size as f32 / tree.size().width();
            resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
            pixmap.save_png(assets.join(out))?;
            println!("{out} ({size} px)");
        }
    }
    Ok(())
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
    // Ported to that gpui's platform traits (refresh interval, platform info, display changes,
    // the atlas's new methods, shaped glyphs, the renderer's wgpu): kojiro's own patch, applied
    // exactly; a hunk that no longer fits fails the fetch instead of building something else.
    let patch = root.join("mobile/gpui-pre-mobile.patch");
    ensure!(
        Command::new("patch").args(["-p1", "--forward", "--silent", "-d"]).arg(&dir).arg("-i").arg(&patch).status()?.success(),
        "{} doesn't apply to {name} {ver}",
        patch.display()
    );
    println!("{name} {ver} → {} ({n} pins bumped to {}, ported by {})", dir.display(), PIN.1, patch.display());
    Ok(())
}

fn bundle(root: &Path, args: &[String]) -> Result<()> {

    let manifest: toml::Table = std::fs::read_to_string(root.join("Cargo.toml"))?.parse()?;
    let version = manifest["package"]["version"].as_str().context("package.version")?;

    let ok = Command::new(env!("CARGO")).args(["build", "--release", "-p", "kojiro", "-p", "kojiro-cli"]).current_dir(root).status()?.success();
    ensure!(ok, "release build failed");

    let mut config = ConfigBuilder::new()
        .product_name("Kojiro")
        .identifier("dev.kojiro")
        .version(version)
        .description("Native chat client")
        // The app, and the CLI / TUI / kernel beside it (`kojiro`), so the bundle is the whole tool.
        .binaries([Binary::new("kojiro_gui").main(true), Binary::new("kojiro")])
        // `.icns` slots: 1x sizes plus 512@2x (density is read from the `@2x` suffix).
        .icons(["icon-16.png", "icon-32.png", "icon-128.png", "icon-256.png", "icon.png", "icon@2x.png"].map(|f| root.join("assets").join(f).to_string_lossy().into_owned()))
        // macOS: the app and a disk image; Linux: a .deb and an AppImage (each with a desktop entry).
        .formats(if cfg!(target_os = "linux") { vec![PackageFormat::Deb, PackageFormat::AppImage] } else { vec![PackageFormat::App, PackageFormat::Dmg] })
        .out_dir(root.join("target/dist"))
        // Usage strings for dictation (microphone, speech recognition), merged into Info.plist.
        .macos(MacOsConfig::new().minimum_system_version("13.0").info_plist_path(root.join("assets/Info.plist")))
        .config()
        .clone();
    config.binaries_dir = Some(root.join("target/release"));
    config.category = Some(AppCategory::Productivity);

    if cfg!(target_os = "linux") {
        apprun()?;
    }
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
        // `kojiro` on the PATH: a link into the app, so reinstalling updates it. A real file
        // there is someone else's and stays.
        let bin = dirs_home()?.join(".local/bin");
        let link = bin.join("kojiro");
        let target = dest.join("Contents/MacOS/kojiro");
        if link.symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink()) {
            println!("left {} alone (not a link)", link.display());
        } else {
            std::fs::create_dir_all(&bin)?;
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&target, &link)?;
            println!("linked {} → {}", link.display(), target.display());
        }
    }
    Ok(())
}

/// cargo-packager's AppImage `AppRun`, fetched into its tool cache ahead of it as packager would,
/// but executable by everyone: packager saves it `0764`, and appimagetool refuses an AppDir whose
/// `AppRun` others can't run. Packager uses the cached file as it is.
fn apprun() -> Result<()> {
    use std::{io::Read as _, os::unix::fs::PermissionsExt as _};
    let cache = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from).map_or_else(|| dirs_home().map(|h| h.join(".cache")), Ok)?;
    let dir = cache.join(".cargo-packager/AppImage");
    let arch = std::env::consts::ARCH;
    let path = dir.join(format!("AppRun-{arch}"));
    if !path.exists() {
        std::fs::create_dir_all(&dir)?;
        let url = format!("https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-{arch}");
        let mut bytes = Vec::new();
        ureq::get(&url).set("User-Agent", "kojiro-xtask").call()?.into_reader().read_to_end(&mut bytes)?;
        std::fs::write(&path, bytes)?;
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn dirs_home() -> Result<std::path::PathBuf> {
    std::env::var_os("HOME").map(std::path::PathBuf::from).context("HOME is not set")
}
