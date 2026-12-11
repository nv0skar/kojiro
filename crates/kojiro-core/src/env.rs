//! Process environment helpers shared by the GUI, CLI and bridge.

/// GUI apps launched from Finder/Dock get a bare PATH (/usr/bin:/bin:…), so agents installed via
/// Homebrew, bun, npm, cargo… aren't found. Adopt the login shell's PATH, like VS Code and Zed.
pub fn adopt_login_path() {
    // Finder-launched apps may lack $SHELL: fall back to the account's login shell.
    let shell = std::env::var("SHELL").ok().or_else(|| {
        let user = std::env::var("USER").ok()?;
        let out = std::process::Command::new("dscl").args([".", "-read", &format!("/Users/{user}"), "UserShell"]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).split_whitespace().nth(1).map(String::from)
    });
    let shell = shell.unwrap_or_else(|| "/bin/zsh".into());
    // `printenv` prints the colon-joined form in every shell (fish's $PATH is a list).
    let Ok(out) = std::process::Command::new(&shell).args(["-l", "-c", "printenv PATH"]).output() else { return };
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && path.contains('/') {
        // SAFETY: called first thing in `main`, before any other thread exists.
        unsafe { std::env::set_var("PATH", path) };
    }
}

