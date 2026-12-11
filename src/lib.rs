//! kojiro GUI (gpui) as a library: desktop's `main.rs` calls [`run`]; the iOS/Android shell
//! (`crates/kojiro-mobile`) hands its platform to [`launch`]. All non-UI logic lives in
//! `kojiro-core`, re-exported so UI code keeps its `crate::store` / `crate::acp` / … paths.

pub use kojiro_core::{acp, adopt_login_path, db, io, llm, mcp, skills, store};

mod ui;

/// Start the UI on an already-constructed gpui application (any platform backend).
pub fn launch(app: gpui_kit::Application) {
    ui::launch(app)
}

/// Desktop entry (also `kojiro mcp` for the settings MCP server).
pub fn run() -> anyhow::Result<()> {
    adopt_login_path();
    if std::env::args().nth(1).as_deref() == Some("mcp") {
        return tokio::runtime::Runtime::new()?.block_on(mcp::serve());
    }
    ui::run();
    Ok(())
}
