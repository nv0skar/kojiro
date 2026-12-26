//! SF Symbols as gpui icons, rendered at runtime through AppKit (never shipped in the bundle,
//! which keeps within the SF Symbols licence for Apple-platform apps). Elsewhere (Linux: GNOME,
//! KDE, COSMIC) each name maps to the Lucide glyph that gpui-kit ships, embedded in `ui/mod.rs`.
//!
//! `sf("doc.on.doc")` is an [`Icon`] whose path `sf/doc.on.doc.svg` is served by [`load`]:
//! the symbol is drawn large as a template image and wrapped as an SVG alpha mask, so gpui tints
//! it with the current text colour like any other icon. Results are cached per symbol.

use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

#[cfg(target_os = "macos")]
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use gpui_kit::component::Icon;

pub fn sf(name: &str) -> Icon {
    if cfg!(target_os = "macos") {
        Icon::empty().path(format!("sf/{name}.svg"))
    } else {
        Icon::empty().path(format!("icons/{}.svg", lucide(name)))
    }
}

/// The Lucide stand-in for an SF Symbol (keep in step with `SfStandIns` in `ui/mod.rs`).
fn lucide(name: &str) -> &'static str {
    match name {
        "xmark" => "x",
        "plus" => "plus",
        "folder" => "folder",
        "folder.badge.plus" => "folder-plus",
        "doc.on.doc" => "copy",
        "magnifyingglass" => "search",
        "tray.and.arrow.down" => "inbox",
        "chevron.right" => "chevron-right",
        "chevron.left" => "chevron-left",
        "chevron.down" => "chevron-down",
        "text.cursor" => "text-cursor",
        "arrow.triangle.branch" => "git-branch",
        "photo" => "image",
        "gearshape" => "settings",
        "sidebar.left" => "panel-left",
        "sidebar.right" => "panel-right",
        "paperclip" => "paperclip",
        "bubble.left" => "message-square",
        "arrowshape.turn.up.left" => "reply",
        "pin" | "pin.fill" => "pin",
        "ellipsis" => "ellipsis",
        "arrow.up" => "arrow-up",
        "arrow.clockwise" => "rotate-cw",
        "trash" => "trash",
        "square.and.pencil" => "square-pen",
        "return" => "corner-down-left",
        "plus.square.on.square" => "copy-plus",
        "play.rectangle" => "square-play",
        "pencil" => "pencil",
        "info.circle" => "info",
        "exclamationmark.triangle" => "triangle-alert",
        "checkmark" => "check",
        "arrow.up.left.and.arrow.down.right" => "maximize-2",
        "square.and.arrow.up" => "share",
        "terminal" => "terminal",
        "doc.text" => "file-text",
        "globe" => "globe",
        "person.2" => "users",
        "brain" => "brain",
        "arrow.right" => "arrow-right",
        _ => "circle",
    }
}

static CACHE: LazyLock<Mutex<HashMap<String, Option<Vec<u8>>>>> = LazyLock::new(Default::default);

/// Asset hook: `sf/<symbol>.svg` → SVG bytes (None for unknown symbols / non-macOS).
pub fn load(path: &str) -> Option<Cow<'static, [u8]>> {
    let name = path.strip_prefix("sf/")?.strip_suffix(".svg")?;
    let mut cache = CACHE.lock().ok()?;
    let svg = cache.entry(name.to_string()).or_insert_with(|| render(name)).clone()?;
    Some(Cow::Owned(svg))
}

#[cfg(target_os = "macos")]
fn render(name: &str) -> Option<Vec<u8>> {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSFontWeightRegular, NSImage, NSImageSymbolConfiguration};
    use objc2_foundation::{NSDictionary, NSString};

    const POINTS: f64 = 44.0; // drawn big, shown at ~15px: crisp on Retina
    let img: Retained<NSImage> = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)?;
    let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(POINTS, unsafe { NSFontWeightRegular });
    let img = img.imageWithSymbolConfiguration(&cfg)?;
    let size = img.size();
    let tiff = img.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }?;
    let (w, h) = (size.width, size.height);
    // Square viewBox so symbols of different aspect ratios centre consistently.
    let s = w.max(h);
    let (x, y) = ((s - w) / 2., (s - h) / 2.);
    Some(
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {s} {s}"><image x="{x}" y="{y}" width="{w}" height="{h}" href="data:image/png;base64,{}"/></svg>"#,
            B64.encode(png.to_vec())
        )
        .into_bytes(),
    )
}

#[cfg(not(target_os = "macos"))]
fn render(_: &str) -> Option<Vec<u8>> {
    None
}
