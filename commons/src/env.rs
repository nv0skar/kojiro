//! Process environment helpers shared by the GUI, CLI and bridge.

/// GUI apps launched from Finder/Dock get a bare PATH (/usr/bin:/bin:…), so agents installed via
/// Homebrew, bun, npm, cargo… aren't found. Adopt the login shell's PATH, like VS Code and Zed.
pub fn adopt_login_path() {
    // Finder-launched apps may lack $SHELL: fall back to the account's login shell.
    let shell = std::env::var("SHELL").ok().or_else(login_shell);
    let shell = shell.unwrap_or_else(|| if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/sh" }.into());
    // `printenv` prints the colon-joined form in every shell (fish's $PATH is a list).
    let Ok(out) = std::process::Command::new(&shell).args(["-l", "-c", "printenv PATH"]).output() else { return };
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && path.contains('/') {
        // SAFETY: called first thing in `main`, before any other thread exists.
        unsafe { std::env::set_var("PATH", path) };
    }
}


#[cfg(target_os = "macos")]
fn login_shell() -> Option<String> {
    let user = std::env::var("USER").ok()?;
    let out = std::process::Command::new("dscl").args([".", "-read", &format!("/Users/{user}"), "UserShell"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).split_whitespace().nth(1).map(String::from)
}

/// The shell field of the account's passwd entry.
#[cfg(not(target_os = "macos"))]
fn login_shell() -> Option<String> {
    let user = std::env::var("USER").ok()?;
    let out = std::process::Command::new("getent").args(["passwd", &user]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).trim().rsplit(':').next().filter(|s| !s.is_empty()).map(String::from)
}
