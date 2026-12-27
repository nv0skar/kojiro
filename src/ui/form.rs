//! Form factors: gpui_universal's [`Form`] and safe area (the keyboard included); the phone's
//! navigation stack is kojiro's. Desktop builds emulate the others with `kojiro --ui phone|tablet`
//! (or `KOJIRO_UI`, which the launcher passes on as `GPUI_UNIVERSAL_UI`).

pub use gpui_universal::form::{Form, safe_area};

/// Phone navigation stack: one screen at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Chat,
    /// Conversation tree or artifact preview.
    Side,
    Settings,
}
