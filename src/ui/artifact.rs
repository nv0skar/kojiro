//! Inline artifacts: ```svg, ```mermaid and ```html blocks render in place inside messages, with
//! a header to flip to the source or open the live (interactive) preview pane.
//!
//! - SVG is drawn natively (gpui rasterises it).
//! - Mermaid runs mermaid.js in one hidden WKWebView; the resulting SVG is drawn natively, so it
//!   stays crisp and scrolls/clips like any other element.
//! - HTML is laid out in the same hidden webview and snapshotted to a PNG at its content height.
//!   Clicking the snapshot makes that block interactive: a live webview is placed exactly over it
//!   every frame. A native view can't be clipped by gpui, so it hides (the snapshot shows) while
//!   the block isn't wholly inside the visible thread, and goes away when the block isn't drawn.
//!
//! Results are cached by content hash; the webview works through one job at a time.

use std::rc::Rc;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    hash::{Hash, Hasher},
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui_kit::{
    base::text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node},
    component::{ActiveTheme, Sizable, h_flex, v_flex, button::{Button, ButtonVariants}, text::TextView},
    *,
};

use super::{preview::Kind, sf::sf};
use gpui_kit::prelude::FluentBuilder;

/// Width HTML is laid out at before snapshotting (points); tall pages are capped.
const HTML_W: f64 = 720.;
const HTML_MAX_H: f64 = 2400.;

enum State {
    Pending,
    Ready(Arc<Image>),
    Failed(String),
}

/// Opens the live preview pane for a block (set by the app).
type OpenPane = Box<dyn Fn(Kind, &str, &mut App)>;
/// Repaints the messages.
type Repaint = Rc<dyn Fn(&mut App)>;

#[derive(Default)]
struct Store {
    cache: HashMap<u64, State>,
    /// Blocks the user flipped to source.
    source: HashSet<u64>,
    queue: VecDeque<(u64, Kind, String)>,
    busy: bool,
    view: Option<wry::WebView>,
    /// Opens the live preview pane (set by the app).
    open: Option<OpenPane>,
    /// Repaints the messages (their markdown views are cached; `window.refresh` won't reach them).
    changed: Option<Repaint>,
    /// HTML page heights (points), measured when snapshotted.
    heights: HashMap<u64, f32>,
    /// The block made interactive, and the live view over it.
    live: Option<u64>,
    live_view: Option<(u64, wry::WebView)>,
    /// The live block was drawn this frame.
    painted: bool,
    /// The visible part of the thread: above the floating composer.
    viewport: Option<Bounds<Pixels>>,
    floor: Option<Pixels>,
}

/// Start of a frame: the live block counts as gone until it is drawn.
pub fn begin_frame() {
    STORE.with_borrow_mut(|s| s.painted = false);
}

/// End of a frame: hide the live view if its block wasn't drawn (another chat, scrolled away).
pub fn end_frame() -> impl IntoElement {
    canvas(|_, _, _| (), |_, _, _, _| {
        STORE.with_borrow(|s| {
            if !s.painted && let Some((_, v)) = &s.live_view {
                v.set_visible(false).ok();
            }
        })
    })
    .absolute()
    .size_0()
}

/// The thread's bounds, and the top of the composer floating over it.
pub fn viewport() -> impl IntoElement {
    canvas(|_, _, _| (), |b, _, _, _| STORE.with_borrow_mut(|s| s.viewport = Some(b))).absolute().size_full()
}

pub fn floor() -> impl IntoElement {
    canvas(|_, _, _| (), |b, _, _, _| STORE.with_borrow_mut(|s| s.floor = Some(b.origin.y))).absolute().size_full()
}

/// Interactive block `k` (or none): the live view goes when the block stops being it.
fn set_live(k: Option<u64>, cx: &mut App) {
    STORE.with_borrow_mut(|s| {
        s.live = k;
        if s.live_view.as_ref().is_some_and(|(v, _)| Some(*v) != k) {
            s.live_view = None;
        }
    });
    changed(cx);
}

/// Places the live view over block `k`'s bounds, or hides it while the block isn't wholly
/// visible (a native view would draw over the header and the composer).
fn place(k: u64, bounds: Bounds<Pixels>, html: &str, window: &mut Window) {
    STORE.with_borrow_mut(|s| {
        s.painted = true;
        let top = s.viewport.map_or(px(0.), |v| v.origin.y);
        let bottom = s.floor.or(s.viewport.map(|v| v.bottom())).unwrap_or(px(f32::MAX));
        let inside = bounds.origin.y >= top && bounds.bottom() <= bottom;
        let rect = wry::Rect {
            position: wry::dpi::LogicalPosition::new(f32::from(bounds.origin.x) as f64, f32::from(bounds.origin.y) as f64).into(),
            size: wry::dpi::LogicalSize::new(f32::from(bounds.size.width) as f64, f32::from(bounds.size.height) as f64).into(),
        };
        match &s.live_view {
            Some((key, v)) if *key == k => {
                v.set_bounds(rect).ok();
                v.set_visible(inside).ok();
            }
            _ if inside => {
                if let Ok(v) = wry::WebViewBuilder::new().with_bounds(rect).with_html(html).build_as_child(&*window) {
                    s.live_view = Some((k, v));
                }
            }
            _ => {}
        }
    });
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
}

pub fn set_opener(f: impl Fn(Kind, &str, &mut App) + 'static) {
    STORE.with_borrow_mut(|s| s.open = Some(Box::new(f)));
}

pub fn set_changed(f: impl Fn(&mut App) + 'static) {
    STORE.with_borrow_mut(|s| s.changed = Some(Rc::new(f)));
}

fn changed(cx: &mut App) {
    if let Some(f) = STORE.with_borrow(|s| s.changed.clone()) {
        f(cx);
    }
}

fn key(kind: Kind, code: &str) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    (kind as u8, code).hash(&mut h);
    h.finish()
}

pub struct Artifacts;

impl MarkdownPlugin for Artifacts {
    fn is_block(&self) -> bool {
        true
    }
    fn name(&self) -> &str {
        "artifact"
    }
    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Code(c) = node else { return None };
        let lang = c.lang.as_deref()?;
        Kind::of(lang)?;
        Some(MarkdownNode::new("artifact", ()).text(format!("{lang}\n{}", c.value)))
    }
    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let raw = node.as_text().to_string();
        let (lang, code) = raw.split_once('\n').unwrap_or((raw.as_str(), ""));
        let kind = Kind::of(lang).unwrap_or(Kind::Html);
        let (lang, code) = (lang.to_string(), code.to_string());
        let k = key(kind, &code);
        let t = cx.theme().clone();
        let show_source = STORE.with_borrow(|s| s.source.contains(&k));
        if !show_source {
            ensure(k, kind, &code, window, cx);
        }
        let open_code = code.clone();
        // Dev hook: `KOJIRO_LIVE=1` makes the first HTML block interactive (screenshot checks).
        if kind == Kind::Html && std::env::var_os("KOJIRO_LIVE").is_some() {
            STORE.with_borrow_mut(|s| if s.live.is_none() && matches!(s.cache.get(&k), Some(State::Ready(_))) { s.live = Some(k) });
        }
        let live = STORE.with_borrow(|s| s.live == Some(k));
        // Displayed size of an HTML block: its page, at most 560 points tall (scaled down).
        let (w, h) = STORE.with_borrow(|s| {
            let h = s.heights.get(&k).copied().unwrap_or(400.);
            let shown = h.min(560.);
            ((HTML_W as f32) * shown / h, shown)
        });
        let header = h_flex().h(px(28.)).px_2().gap_1().items_center().text_size(px(11.5)).text_color(t.colors.muted_foreground)
            .font_family(t.font_family.clone()).font_weight(FontWeight::NORMAL)
            .border_b_1().border_color(t.colors.border)
            .child(div().flex_1().font_family(t.mono_font_family.clone()).child(lang.clone()))
            .when(live, |d| d.child(Button::new(SharedString::from(format!("art-done-{k}"))).ghost().xsmall().label("Done").tooltip("Back to the snapshot")
                .on_click(|_, _, cx| set_live(None, cx))))
            .child(Button::new(SharedString::from(format!("art-src-{k}"))).ghost().xsmall().label(if show_source { "Rendered" } else { "Source" })
                .on_click(move |_, _, cx| {
                    STORE.with_borrow_mut(|s| if !s.source.remove(&k) { s.source.insert(k); });
                    changed(cx);
                }))
            .child(Button::new(SharedString::from(format!("art-open-{k}"))).ghost().with_size(px(22.)).icon(sf("arrow.up.left.and.arrow.down.right")).tooltip("Open live preview")
                .on_click(move |_, _, cx| {
                    let open = STORE.with_borrow_mut(|s| s.open.take());
                    if let Some(f) = open {
                        f(kind, &open_code, cx);
                        STORE.with_borrow_mut(|s| s.open = Some(f));
                    }
                }));
        let body = if show_source {
            // Nested default rendering: highlighted code block (no artifact plugin inside).
            div().text_size(px(12.5)).child(TextView::markdown(SharedString::from(format!("art-code-{k}")), format!("```{lang}\n{code}\n```"))).into_any_element()
        } else {
            let page = (kind == Kind::Html).then(|| super::preview::page(kind, &code, &super::preview::css(t.colors.background), &super::preview::css(t.colors.foreground)));
            STORE.with_borrow(|s| match s.cache.get(&k) {
                Some(State::Ready(_)) if live && let Some(page) = page => div().p_2().flex().justify_center()
                    .child(div().w(px(w)).max_w_full().h(px(h)).child(canvas(|_, _, _| (), move |b, _, window, _| place(k, b, &page, window)).size_full()))
                    .into_any_element(),
                Some(State::Ready(img)) if kind == Kind::Html => div().id(SharedString::from(format!("art-live-{k}"))).p_2().flex().justify_center().cursor_pointer()
                    .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("Click to interact").build(w, cx))
                    // The PNG is at the screen's density: size it in points, not pixels.
                    .child(gpui_kit::img(img.clone()).w(px(w)).max_w_full().h(px(h)).object_fit(ObjectFit::Contain))
                    .on_click(move |_, _, cx| set_live(Some(k), cx))
                    .into_any_element(),
                Some(State::Ready(img)) => div().p_2().flex().justify_center()
                    .child(gpui_kit::img(img.clone()).max_w_full().max_h(px(560.)).object_fit(ObjectFit::Contain))
                    .into_any_element(),
                Some(State::Failed(e)) => div().p_3().text_size(px(12.)).text_color(t.colors.danger).child(format!("Couldn't render: {e}")).into_any_element(),
                _ => div().h(px(72.)).flex().items_center().justify_center().text_size(px(12.)).text_color(t.colors.muted_foreground)
                    .child("Rendering…").into_any_element(),
            })
        };
        v_flex().my_2().w_full().rounded_lg().overflow_hidden().border_1().border_color(t.colors.border).bg(t.colors.background)
            .child(header)
            .child(body)
    }
}

/// Make sure `k` is rendered or queued.
fn ensure(k: u64, kind: Kind, code: &str, window: &mut Window, cx: &mut App) {
    let fresh = STORE.with_borrow_mut(|s| {
        if s.cache.contains_key(&k) {
            return false;
        }
        if kind == Kind::Svg {
            let img = Arc::new(Image::from_bytes(ImageFormat::Svg, code.as_bytes().to_vec()));
            s.cache.insert(k, State::Ready(img));
            return false;
        }
        s.cache.insert(k, State::Pending);
        s.queue.push_back((k, kind, code.to_string()));
        true
    });
    if fresh {
        pump(window, cx);
    }
}

/// Start the next job if the webview is idle.
fn pump(window: &mut Window, cx: &mut App) {
    let Some((k, kind, code)) = STORE.with_borrow_mut(|s| if s.busy { None } else { s.queue.pop_front() }) else { return };
    let t = cx.theme();
    let html = super::preview::page(kind, &code, &super::preview::css(t.colors.background), &super::preview::css(t.colors.foreground));
    // Hidden off to the side of the window: laid out and rendered, never seen.
    let rect = |w: f64, h: f64| wry::Rect {
        position: wry::dpi::LogicalPosition::new(-(w + 4000.), 0.).into(),
        size: wry::dpi::LogicalSize::new(w, h).into(),
    };
    let ok = STORE.with_borrow_mut(|s| {
        s.busy = true;
        match &s.view {
            // Start tiny: `scrollHeight` never reports less than the viewport, so measuring in a
            // small view gives the content's real height.
            Some(v) => v.set_bounds(rect(HTML_W, 40.)).and_then(|_| v.load_html(&html)).is_ok(),
            None => match wry::WebViewBuilder::new().with_bounds(rect(HTML_W, 40.)).with_transparent(true).with_html(&html).build_as_child(&*window) {
                Ok(v) => {
                    s.view = Some(v);
                    true
                }
                Err(_) => false,
            },
        }
    });
    if !ok {
        finish(k, State::Failed("no webview".into()));
        return;
    }
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let res = run_job(kind, rect, cx).await;
        finish(k, match res {
            Ok((img, h)) => {
                if let Some(h) = h {
                    STORE.with_borrow_mut(|s| s.heights.insert(k, h));
                }
                State::Ready(img)
            }
            Err(e) => State::Failed(e),
        });
        handle.update(cx, |_, window, cx| {
            changed(cx);
            pump(window, cx);
        }).ok();
    })
    .detach();
}

fn finish(k: u64, st: State) {
    STORE.with_borrow_mut(|s| {
        s.cache.insert(k, st);
        s.busy = false;
    });
}

/// Ask the page something; `None` until it answers with a non-empty string.
async fn ask(script: &str, cx: &mut AsyncApp) -> Option<String> {
    let slot: Arc<Mutex<Option<String>>> = Default::default();
    let s2 = slot.clone();
    STORE.with_borrow(|s| s.view.as_ref().map(|v| v.evaluate_script_with_callback(script, move |r| *s2.lock().unwrap() = Some(r))));
    for _ in 0..20 {
        cx.background_executor().timer(Duration::from_millis(25)).await;
        if let Some(r) = slot.lock().unwrap().take() {
            // Results arrive JSON-encoded.
            return serde_json::from_str::<String>(&r).ok().filter(|r| !r.is_empty());
        }
    }
    None
}

/// The rendered image, and for HTML its page height in points.
async fn run_job(kind: Kind, rect: impl Fn(f64, f64) -> wry::Rect, cx: &mut AsyncApp) -> Result<(Arc<Image>, Option<f32>), String> {
    // Poll until the page is ready (Mermaid renders asynchronously after load).
    let probe = match kind {
        Kind::Mermaid => "(()=>{const s=document.querySelector('.mermaid svg');return s?s.outerHTML:''})()",
        _ => "(()=>document.readyState==='complete'?JSON.stringify([document.documentElement.scrollHeight]):'')()",
    };
    let mut answer = None;
    for _ in 0..40 {
        cx.background_executor().timer(Duration::from_millis(150)).await;
        if let Some(a) = ask(probe, cx).await {
            answer = Some(a);
            break;
        }
    }
    let answer = answer.ok_or_else(|| "timed out".to_string())?;
    if kind == Kind::Mermaid {
        return Ok((Arc::new(Image::from_bytes(ImageFormat::Svg, sized(&answer).into_bytes())), None));
    }
    // HTML: grow the view to the content, let it lay out, snapshot.
    let h = serde_json::from_str::<Vec<f64>>(&answer).ok().and_then(|v| v.first().copied()).unwrap_or(400.).clamp(60., HTML_MAX_H);
    STORE.with_borrow(|s| s.view.as_ref().map(|v| v.set_bounds(rect(HTML_W, h))));
    cx.background_executor().timer(Duration::from_millis(250)).await;
    snapshot(cx).await.map(|png| (Arc::new(Image::from_bytes(ImageFormat::Png, png)), Some(h as f32)))
}

#[cfg(target_os = "macos")]
async fn snapshot(cx: &mut AsyncApp) -> Result<Vec<u8>, String> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
    use objc2_foundation::{NSDictionary, NSError};
    use wry::WebViewExtMacOS;

    // The snapshot's PNG, or why it failed, when WebKit calls back.
    type Slot = Arc<Mutex<Option<Result<Vec<u8>, String>>>>;
    let slot: Slot = Default::default();
    let s2 = slot.clone();
    let block = block2::RcBlock::new(move |img: *mut NSImage, err: *mut NSError| {
        let r = unsafe { img.as_ref() }
            .and_then(|img| img.TIFFRepresentation())
            .and_then(|tiff| NSBitmapImageRep::imageRepWithData(&tiff))
            .and_then(|rep| unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) })
            .map(|png| png.to_vec())
            .ok_or_else(|| unsafe { err.as_ref() }.map_or("snapshot failed".into(), |e| e.localizedDescription().to_string()));
        *s2.lock().unwrap() = Some(r);
    });
    STORE.with_borrow(|s| {
        if let Some(v) = &s.view {
            unsafe { v.webview().takeSnapshotWithConfiguration_completionHandler(None, &block) };
        }
    });
    for _ in 0..80 {
        cx.background_executor().timer(Duration::from_millis(25)).await;
        if let Some(r) = slot.lock().unwrap().take() {
            return r;
        }
    }
    Err("snapshot timed out".into())
}

#[cfg(not(target_os = "macos"))]
async fn snapshot(_: &mut AsyncApp) -> Result<Vec<u8>, String> {
    Err("HTML snapshots need macOS for now; open the live preview".into())
}

/// Mermaid emits `width="100%"` plus a CSS max-width; a native rasteriser needs real dimensions.
/// Take them from the viewBox.
fn sized(svg: &str) -> String {
    let Some(vb) = svg.split("viewBox=\"").nth(1).and_then(|r| r.split('"').next()) else { return svg.to_string() };
    let n: Vec<f32> = vb.split([' ', ',']).filter_map(|x| x.parse().ok()).collect();
    let [_, _, w, h] = n[..] else { return svg.to_string() };
    let Some(end) = svg.find('>') else { return svg.to_string() };
    // Rewrite only the root tag's width/height/style.
    let (root, rest) = svg.split_at(end);
    let mut root = root.to_string();
    for attr in ["width", "height", "style"] {
        if let Some(i) = root.find(&format!(" {attr}=\"")) {
            let j = root[i + attr.len() + 3..].find('"').map(|j| i + attr.len() + 4 + j).unwrap_or(root.len());
            root.replace_range(i..j, "");
        }
    }
    format!("{root} width=\"{w}\" height=\"{h}\"{rest}")
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn sizes_mermaid_svg() {
    let out = sized(r#"<svg id="m" width="100%" style="max-width: 300px;" viewBox="-8 -8 300 150"><g/></svg>"#);
    assert_eq!(out, r#"<svg id="m" viewBox="-8 -8 300 150" width="300" height="150"><g/></svg>"#);
}
