//! kojiro-commons: everything that isn't UI. The kernel (the one owner of the chat database) and
//! the link UIs reach it by, storage (Turso), settings, import/export, providers (OpenAI-compatible,
//! ACP over stdio or WebSocket), MCP, skills. Shared by the gpui app (desktop and mobile), the `kojiro`
//! CLI/TUI and the WebSocket bridge.

pub mod acp;
pub mod claude;
pub mod client;
pub mod db;
pub mod dictate;
pub mod distill;
pub mod docs;
pub mod embed;
pub mod engine;
pub mod env;
pub mod git;
pub mod io;
#[cfg(feature = "ipc")]
pub mod ipc;
pub mod kernel;
pub mod llm;
pub mod mcp;
pub mod peer;
pub mod memory;
pub mod prompt;
pub mod proto;
pub mod report;
/// Every prompt kojiro sends, from `prompts.json` (checked and turned into constants by build.rs).
pub mod prompts {
    include!(concat!(env!("OUT_DIR"), "/prompts.rs"));
}
pub mod scan;
pub mod skills;
pub mod store;
pub mod ws;

pub use env::adopt_login_path;
