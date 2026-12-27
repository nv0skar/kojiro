//! Form factors. The same views (sidebar, thread, composer, tree, preview, settings) are arranged
//! per form factor: Desktop/Tablet use the split layout; Phone uses a navigation stack.
//!
//! Desktop builds can emulate the others for development: `kojiro --ui phone|tablet` or
//! `KOJIRO_UI=phone|tablet`. On iOS/Android the form factor follows the screen width.

/// The platform's safe-area insets `(top, bottom, left, right)` in points (status bar, notch,
/// home indicator), set by the mobile shell; none on desktop.
pub type Insets = fn() -> (f32, f32, f32, f32);

static SAFE_AREA: std::sync::OnceLock<Insets> = std::sync::OnceLock::new();

pub fn set_safe_area(insets: Insets) {
    SAFE_AREA.set(insets).ok();
}

/// Read every frame, so rotation and a call bar resizing the safe area are followed.
pub fn safe_area() -> (f32, f32, f32, f32) {
    SAFE_AREA.get().map_or((0., 0., 0., 0.), |f| f())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Desktop,
    Tablet,
    Phone,
}

/// Phone navigation stack: one screen at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Chat,
    /// Conversation tree or artifact preview.
    Side,
    Settings,
}

impl Form {
    pub fn detect() -> Self {
        let flag = std::env::args().skip_while(|a| a != "--ui").nth(1).or_else(|| std::env::var("KOJIRO_UI").ok());
        match flag.as_deref() {
            Some("phone") => Self::Phone,
            Some("tablet") => Self::Tablet,
            Some("desktop") => Self::Desktop,
            _ if cfg!(any(target_os = "ios", target_os = "android")) => Self::Tablet, // refined by width at runtime
            _ => Self::Desktop,
        }
    }

    /// Mobile builds pick phone vs tablet from the window width (points).
    pub fn for_width(self, width: f32) -> Self {
        if cfg!(any(target_os = "ios", target_os = "android")) && self != Self::Desktop {
            if width < 700. { Self::Phone } else { Self::Tablet }
        } else {
            self
        }
    }

    pub fn touch(self) -> bool {
        self != Self::Desktop
    }

    /// Initial window size when emulating on desktop.
    pub fn window_size(self) -> (f32, f32) {
        match self {
            Self::Desktop => (1240., 820.),
            Self::Tablet => (1024., 768.),
            Self::Phone => (393., 852.),
        }
    }
}
