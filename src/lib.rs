//! kojiro GUI (gpui) as a library: `kojiro_gui`'s `main` calls [`run`] on every platform (the
//! desktop, and iOS through gpui_universal's host). All non-UI logic lives in `kojiro-commons`,
//! re-exported so UI code keeps its `crate::store` / `crate::acp` / … paths.

pub use kojiro_commons::{acp, adopt_login_path, db, io, llm, mcp, skills, store};

mod ui;

/// The app (`kojiro_gui`, on the desktop and on iOS). On the desktop also `kojiro_gui mcp` for the
/// settings MCP server, and `kojiro_gui kernel`, which the app runs when no kernel is up (the CLI's
/// `kojiro kernel` is the same kernel). On iOS the kernel runs in-process.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn run() -> anyhow::Result<()> {
    ui::run()
}

/// See the mobile `run` above.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn run() -> anyhow::Result<()> {
    adopt_login_path();
    // `KOJIRO_UI=phone` (documented) is gpui_universal's `GPUI_UNIVERSAL_UI`.
    if let Some(ui) = std::env::var_os("KOJIRO_UI").filter(|_| std::env::var_os("GPUI_UNIVERSAL_UI").is_none()) {
        // SAFETY: first thing in `main`, before any other thread exists.
        unsafe { std::env::set_var("GPUI_UNIVERSAL_UI", ui) };
    }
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
