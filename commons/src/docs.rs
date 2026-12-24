//! Knowledge folders ("roots"): files kojiro reads, searches and cites without owning them.
//! The database keeps references and metadata (path, size, modification time, pages, how each
//! page was read) and vectors; each page's text lives as Markdown in `<data>/docs/<doc>/<page>.md`.
//!
//! A PDF page is read from its text layer when that is enough, and by a vision model
//! ([`crate::store::Vision`]) when the page is a scan, uses TeX math fonts or carries a large
//! image ([`triage`]). Pages are rendered with `hayro` (pure Rust); no poppler.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{Context, Result};
use uuid::Uuid;

use crate::store::dir;

const NS: Uuid = Uuid::from_u128(0x6b6f_6a69_726f_5f64_6f63_735f_6e73_0001);

/// What kojiro reads, by extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Markdown,
    Text,
    Html,
    Image,
}

impl Kind {
    pub fn of(rel: &str) -> Option<Self> {
        Some(match rel.rsplit('.').next()?.to_lowercase().as_str() {
            "pdf" => Self::Pdf,
            "md" | "markdown" => Self::Markdown,
            "txt" => Self::Text,
            "html" | "htm" => Self::Html,
            "png" | "jpg" | "jpeg" | "webp" => Self::Image,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Markdown => "md",
            Self::Text => "txt",
            Self::Html => "html",
            Self::Image => "image",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::of(&format!("x.{s}")).or((s == "image").then_some(Self::Image))
    }
}

/// A document's stable id: the same file always gets the same id.
pub fn id(path: &Path) -> Uuid {
    Uuid::new_v5(&NS, path.to_string_lossy().as_bytes())
}

/// The files under `root` kojiro reads: (relative path, size, mtime seconds). Hidden folders and
/// files, Octobrain's `.box` and files over `max` bytes are skipped.
pub fn scan(root: &Path, max: u64) -> Vec<(String, u64, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let p = e.path();
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().into_owned();
            if Kind::of(&rel).is_none() || meta.len() > max {
                continue;
            }
            let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            out.push((rel, meta.len(), mtime));
        }
    }
    out
}

/// Pages a document has (1 for everything but PDFs).
pub fn pages(path: &Path, kind: Kind) -> Result<usize> {
    Ok(match kind {
        Kind::Pdf => lopdf::Document::load(path)?.get_pages().len(),
        _ => 1,
    })
}

/// A PDF's text layer per page, and which pages need a vision model.
pub struct Triage {
    pub text: Vec<String>,
    pub vision: Vec<bool>,
}

/// Font names of the TeX math families (and common OpenType math fonts): a page set in them has
/// formulas a text layer flattens.
const MATH_FONTS: [&str; 14] = ["cmmi", "cmsy", "cmex", "msam", "msbm", "lmmath", "latinmodernmath", "stixmath", "stixtwomath", "cambriamath", "xitsmath", "eufm", "rsfs", "esint"];

/// Reads a PDF's text layer and decides, per page, whether a vision model must read it: almost no
/// text (a scan), TeX math fonts, or a large image (a figure or a scanned region).
pub fn triage(bytes: &[u8]) -> Triage {
    let doc = lopdf::Document::load_mem(bytes).ok();
    let ids = doc.as_ref().map(|d| d.get_pages()).unwrap_or_default();
    let n = ids.len();
    // pdf-extract can panic on unusual PDFs; then every page goes to vision.
    let text = catch_unwind(AssertUnwindSafe(|| pdf_extract::extract_text_from_mem_by_pages(bytes).ok()))
        .ok()
        .flatten()
        .unwrap_or_default();
    let vision = (0..n.max(text.len()))
        .map(|i| {
            let thin = text.get(i).is_none_or(|t| t.split_whitespace().map(str::len).sum::<usize>() < 200);
            let Some(doc) = &doc else { return true };
            let Some(&page) = ids.get(&(i as u32 + 1)) else { return thin };
            let math = doc.get_page_fonts(page).is_ok_and(|fonts| {
                fonts.values().any(|f| {
                    let name = f.get(b"BaseFont").ok().and_then(|n| n.as_name().ok()).map(|n| String::from_utf8_lossy(n).to_lowercase()).unwrap_or_default();
                    let name = name.split_once('+').map_or(name.as_str(), |(_, n)| n).replace(['-', '_'], "");
                    MATH_FONTS.iter().any(|m| name.starts_with(m))
                })
            });
            let figure = doc.get_page_images(page).is_ok_and(|imgs| imgs.iter().any(|im| im.width * im.height >= 400_000));
            thin || math || figure
        })
        .collect();
    Triage { text, vision }
}

/// Page `page` (1-based) of a PDF as a PNG, `scale`× its size in points.
pub fn render(bytes: std::sync::Arc<Vec<u8>>, page: usize, scale: f32) -> Result<Vec<u8>> {
    let pdf = hayro::hayro_syntax::Pdf::new(bytes).map_err(|e| anyhow::anyhow!("not a readable PDF: {e:?}"))?;
    let p = pdf.pages().get(page - 1).context("no such page")?;
    let pixmap = hayro::render(
        p,
        &hayro::RenderCache::new(),
        &Default::default(),
        &Default::default(),
        &hayro::PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE },
    );
    Ok(pixmap.into_png()?)
}

/// Where a page's text is kept.
pub fn page_path(doc: Uuid, page: usize) -> PathBuf {
    dir().join("docs").join(doc.to_string()).join(format!("{page}.md"))
}

pub fn store_page(doc: Uuid, page: usize, text: &str) -> Result<()> {
    let p = page_path(doc, page);
    std::fs::create_dir_all(p.parent().expect("has a parent"))?;
    Ok(std::fs::write(p, text)?)
}

pub fn read_page(doc: Uuid, page: usize) -> Option<String> {
    std::fs::read_to_string(page_path(doc, page)).ok()
}

/// Pages whose text contains `query` (literal, case-insensitive): (doc, page, the matching line),
/// at most `limit`, one per page. ripgrep's searcher over the stored page text.
pub fn grep(query: &str, limit: usize) -> Vec<(Uuid, usize, String)> {
    use grep_searcher::{Searcher, sinks::UTF8};
    let Ok(matcher) = grep_regex::RegexMatcherBuilder::new().case_insensitive(true).fixed_strings(true).build(query) else { return vec![] };
    let mut out = Vec::new();
    let Ok(docs) = std::fs::read_dir(dir().join("docs")) else { return out };
    for d in docs.flatten() {
        let Ok(doc) = d.file_name().to_string_lossy().parse::<Uuid>() else { continue };
        for p in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            let Some(page) = p.path().file_stem().and_then(|s| s.to_str()?.parse::<usize>().ok()) else { continue };
            let mut line = None;
            Searcher::new()
                .search_path(&matcher, p.path(), UTF8(|_, l| {
                    line = Some(l.trim().chars().take(200).collect::<String>());
                    Ok(false)
                }))
                .ok();
            if let Some(l) = line {
                out.push((doc, page, l));
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

/// A page's text on demand, for a page kojiro hasn't read: the PDF's text layer (formulas and
/// scans may come out incomplete) or the file's text. Whole documents are extracted once and kept
/// for a while (the last 8).
pub fn quick_page(doc: Uuid, path: &Path, page: usize) -> Option<String> {
    // (text per page, whether the page needs a vision model: TeX math fonts, a scan, a figure).
    type Pages = std::sync::Arc<(Vec<String>, Vec<bool>)>;
    static CACHE: std::sync::Mutex<Vec<(Uuid, Pages)>> = std::sync::Mutex::new(Vec::new());
    let hit = CACHE.lock().ok()?.iter().find(|(d, _)| *d == doc).map(|(_, p)| p.clone());
    let pages = match hit {
        Some(p) => p,
        None => {
            let kind = Kind::of(&path.to_string_lossy())?;
            let pages: (Vec<String>, Vec<bool>) = match kind {
                Kind::Pdf => {
                    let t = triage(&std::fs::read(path).ok()?);
                    (t.text, t.vision)
                }
                Kind::Image => return None,
                _ => (vec![plain(path, kind).ok()?], vec![false]),
            };
            let pages = std::sync::Arc::new(pages);
            let mut c = CACHE.lock().ok()?;
            c.push((doc, pages.clone()));
            if c.len() > 8 {
                c.remove(0);
            }
            pages
        }
    };
    let i = page.checked_sub(1)?;
    let text = pages.0.get(i).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())?;
    Some(if pages.1.get(i).copied().unwrap_or(false) {
        format!("[unread page, from the PDF's text layer: its formulas, symbols (∈ ≠ → …) and figures come out garbled here; kojiro is reading it properly now, ask again for the exact text]\n{text}")
    } else {
        text
    })
}

/// The text of a non-PDF document (its only page).
pub fn plain(path: &Path, kind: Kind) -> Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(match kind {
        Kind::Html => html2text::from_read(&bytes[..], 100)?,
        _ => String::from_utf8_lossy(&bytes).into_owned(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use lopdf::{Document, Object, Stream, dictionary};

    /// A one-page PDF with `text` set in `font` (a Type1 name), and optionally a w×h image.
    pub(crate) fn pdf(text: &str, font: &str, image: Option<(i64, i64)>) -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => font });
        let mut xobjects = lopdf::Dictionary::new();
        let mut ops = format!("BT /F1 12 Tf 50 700 Td ({}) Tj ET", text.replace(['(', ')'], ""));
        if let Some((w, h)) = image {
            let img = Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w, "Height" => h, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 }, vec![200u8; (w * h) as usize]);
            xobjects.set("Im1", doc.add_object(img));
            ops.push_str(" q 200 0 0 200 50 300 cm /Im1 Do Q");
        }
        let content = doc.add_object(Stream::new(dictionary! {}, ops.into_bytes()));
        let resources = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id }, "XObject" => xobjects });
        let page = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id, "Contents" => content, "Resources" => resources, "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()] });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    /// `KOJIRO_FIXTURES=<dir> cargo test -p kojiro-commons write_fixtures -- --ignored`: a tiny
    /// knowledge folder for end-to-end runs (plain, math, scanned PDFs; Markdown; HTML).
    #[test]
    #[ignore = "writes fixture files to KOJIRO_FIXTURES"]
    fn write_fixtures() {
        let d = std::path::PathBuf::from(std::env::var("KOJIRO_FIXTURES").unwrap());
        std::fs::create_dir_all(d.join("course")).unwrap();
        std::fs::write(d.join("course/picard.pdf"), pdf(LONG, "Helvetica", None)).unwrap();
        std::fs::write(d.join("course/formulas.pdf"), pdf(LONG, "ABCDEF+CMMI10", None)).unwrap();
        std::fs::write(d.join("course/scan.pdf"), pdf("x", "Helvetica", Some((1000, 800)))).unwrap();
        std::fs::write(d.join("notes.md"), "# Lipschitz\n\nA Lipschitz field gives unique solutions to the initial value problem.\n").unwrap();
        std::fs::write(d.join("page.html"), "<html><body><h1>Banach</h1><p>A contraction on a complete metric space has exactly one fixed point.</p></body></html>").unwrap();
    }

    const LONG: &str = "The fixed point theorem gives existence and uniqueness of solutions for ordinary differential equations when the field is Lipschitz in the state variable, and the iteration converges uniformly on a small interval around the initial time.";

    #[test]
    fn triage_sends_scans_math_and_figures_to_vision() {
        assert!(!super::triage(&pdf(LONG, "Helvetica", None)).vision[0], "plain text: text layer");
        assert!(super::triage(&pdf("x", "Helvetica", None)).vision[0], "almost no text: a scan");
        assert!(super::triage(&pdf(LONG, "ABCDEF+CMMI10", None)).vision[0], "TeX math font");
        assert!(super::triage(&pdf(LONG, "Helvetica", Some((1000, 800)))).vision[0], "large image");
        assert!(!super::triage(&pdf(LONG, "Helvetica", Some((40, 40)))).vision[0], "an icon is not a figure");
    }

    #[test]
    fn renders_a_page_to_png() {
        let png = super::render(std::sync::Arc::new(pdf(LONG, "Helvetica", None)), 1, 1.0).unwrap();
        assert_eq!(&png[1..4], b"PNG");
    }
}

