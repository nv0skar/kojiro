//! kojiro-core: everything that isn't UI. Storage (Turso), settings, import/export, providers
//! (OpenAI-compatible, ACP over stdio or WebSocket), MCP, skills. Shared by the gpui app (desktop
//! and mobile), the `kj` CLI/TUI and the WebSocket bridge.

pub mod acp;
pub mod db;
pub mod env;
pub mod io;
pub mod llm;
pub mod mcp;
pub mod scan;
pub mod skills;
pub mod store;
pub mod ws;

pub use env::adopt_login_path;
