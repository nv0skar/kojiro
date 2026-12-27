# Installation

## The CLI, TUI and kernel

The `kojiro` binary is the kernel, the terminal UI and the CLI in one. Release builds for macOS (Apple silicon) and Linux (x86-64, ARM64) are on the [releases page](https://github.com/nv0skar/kojiro/releases/latest), with a shell installer:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/nv0skar/kojiro/releases/latest/download/kojiro-cli-installer.sh | sh
```

From source:

```sh
cargo install --git https://github.com/nv0skar/kojiro kojiro-cli
```

## The app

Each [release](https://github.com/nv0skar/kojiro/releases/latest) has the app, unsigned. The macOS and Linux bundles also ship `kojiro`.

| Platform | Download |
|---|---|
| macOS (Apple silicon) | `kojiro-app-aarch64-apple-darwin.dmg` (or `.app.zip`): drag Kojiro to Applications; the first launch needs *Open Anyway* in System Settings › Privacy & Security |
| Linux (x86-64) | `kojiro-app-x86_64-unknown-linux-gnu.deb` or `.AppImage` |
| iOS | `kojiro-app-aarch64-apple-ios.ipa`: sign and install it yourself (Xcode, AltStore, Sideloadly) |

To build it from source, use [gpui_universal](https://github.com/nv0skar/gpui_universal)'s `cargo universal` (`cargo install --git https://github.com/nv0skar/gpui_universal cargo-universal`):

```sh
cargo universal bundle --install    # Kojiro.app + .dmg (macOS), installed to /Applications
```

On Linux the same command produces a `.deb` and an AppImage. The app bundle also ships `kojiro` and links it into `~/.local/bin`.

## Starting the kernel at login

Clients start the kernel when it isn't running, so this is optional. To have it from login:

```sh
# macOS (launchd)
cp kojiro_kernel.plist ~/Library/LaunchAgents/dev.nv0skar.kojiro-kernel.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.nv0skar.kojiro-kernel.plist

# Linux (systemd)
cp kojiro_kernel.service ~/.config/systemd/user/kojiro-kernel.service
systemctl --user enable --now kojiro-kernel
```

`kojiro kernel status` shows what it is doing; `kojiro kernel stop` stops it.

## Shell integration

```sh
kojiro shell-init fish | source     # or zsh / bash, in your shell's config
```

This adds `kq`: `kq <question>` asks from the prompt (inside a git repository, the chat works there), `kq` alone opens the TUI.
