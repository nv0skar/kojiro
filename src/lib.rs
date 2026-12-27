//! kojiro GUI (gpui) as a library: desktop's `main.rs` calls [`run`]; the iOS/Android shell
//! (`mobile`) hands its platform to [`launch`]. All non-UI logic lives in
//! `kojiro-commons`, re-exported so UI code keeps its `crate::store` / `crate::acp` / … paths.

pub use kojiro_commons::{acp, adopt_login_path, db, io, llm, mcp, skills, store};

mod ui;

pub use ui::set_safe_area;

/// Start the UI on an already-constructed gpui application (any platform backend). The kernel
/// runs in-process there (no `ipc` feature).
pub fn launch(app: gpui_kit::Application) {
    if let Err(e) = ui::connect() {
        eprintln!("kojiro: kernel: {e:#}");
    }
    ui::launch(app)
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
/// Desktop entry (`kojiro_gui`). Also `kojiro_gui mcp` for the settings MCP server, and
/// `kojiro_gui kernel`, which the app runs when no kernel is up (the CLI's `kojiro kernel` is the
/// same kernel).
pub fn run() -> anyhow::Result<()> {
    adopt_login_path();
    match std::env::args().nth(1).as_deref() {
        Some("mcp") => return tokio::runtime::Runtime::new()?.block_on(mcp::serve()),
        #[cfg(feature = "ipc")]
        Some("kernel") => return kojiro_commons::ipc::run(),
        // Dictation's recognizer on a WAV, printed (checks it without a microphone).
        Some("--transcribe") => {
            // `--transcribe <in.wav> [out.txt]`: with `open -a Kojiro --args …` (so macOS asks on
            // Kojiro's behalf, not the terminal's) stdout goes nowhere, hence the file.
            let wav = std::fs::read(std::env::args().nth(2).ok_or_else(|| anyhow::anyhow!("--transcribe <in.wav> [out.txt]"))?)?;
            // The recognizer may answer on the main run loop: keep it turning while a thread waits.
            let job = std::thread::spawn(move || futures::executor::block_on(ui::transcribe(wav)));
            while !job.is_finished() {
                #[cfg(target_os = "macos")]
                objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.1));
                #[cfg(not(target_os = "macos"))]
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let text = job.join().map_err(|_| anyhow::anyhow!("transcription panicked"))?.unwrap_or_else(|e| format!("error: {e:#}"));
            match std::env::args().nth(3) {
                Some(out) => std::fs::write(out, &text)?,
                None => println!("{text}"),
            }
            return Ok(());
        }
        _ => {}
    }
    ui::run()
}
