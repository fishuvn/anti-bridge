<div align="center">
  <img src="assets/logo.png" width="128" height="128" alt="AntiBridge Logo" />

  <h1>AntiBridge</h1>

  <p>
    <strong>Native Rust Cross-Platform (Windows / macOS / Linux) System Tray &amp; Menu Bar GUI + Headless CLI Bridge for Google Antigravity (<code>agy</code>)</strong>
  </p>

  <p>
    <a href="https://github.com/fishuvn/anti-bridge/releases/latest">
      <img src="https://img.shields.io/github/v/release/fishuvn/anti-bridge?style=flat-square&color=1D4ED8&label=Release" alt="Latest Release" />
    </a>
    <a href="https://github.com/fishuvn/anti-bridge/actions/workflows/build-release.yml">
      <img src="https://img.shields.io/github/actions/workflow/status/fishuvn/anti-bridge/build-release.yml?branch=main&style=flat-square&label=Multi-OS%20CI" alt="Multi-OS CI" />
    </a>
    <img src="https://img.shields.io/badge/Rust-1.82%2B-DEA584?style=flat-square&logo=rust&logoColor=black" alt="Rust" />
    <img src="https://img.shields.io/badge/GUI-Tauri%20v2%20(Tray%20%2F%20Menu%20Bar)-24C8D8?style=flat-square&logo=tauri&logoColor=black" alt="Tauri v2" />
    <img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux%20(amd64%20%2B%20arm64)-1D4ED8?style=flat-square" alt="Windows macOS Linux amd64 arm64" />
    <img src="https://img.shields.io/github/languages/top/fishuvn/anti-bridge?style=flat-square&color=DEA584" alt="Top Language" />
  </p>
</div>

---

Native Rust companion bridge for [AntiRemote iOS](https://github.com/fishuvn/anti-ios). Compiles to lightweight native binaries for **Windows**, **macOS**, and **Linux** — both a desktop **Taskbar Tray / macOS Menu Bar GUI** and a zero-GUI **headless CLI** for servers and SSH sessions.

## Languages & Architecture

| Crate / Layer | Language | Stack | Purpose |
| :--- | :--- | :--- | :--- |
| **`crates/anti-bridge-core`** | **Rust** | `axum 0.8`, `tokio`, `axum-server` (Rustls), `subtle`, `qrcode`, `serde` | Authenticated REST `/v1/*` + WebSocket `/v1/stream`, `agy` CLI + mock adapter, jailed files/git, MCP/settings |
| **`crates/anti-bridge-cli`** | **Rust** | `clap 4` + `anti-bridge-core` | Standalone headless CLI binary with terminal QR pairing and shared OS `config.json` |
| **`crates/anti-bridge-gui`** | **Rust + WebView** | **Tauri v2**, `tray-icon`, `tauri-plugin-dialog`, `clipboard-manager`, `opener` | Native Windows Taskbar Tray / macOS Menu Bar (auto-hides Dock) / Linux System Tray GUI with live SVG QR, Config, Logs, and Exit |
| **CI/CD & Auto Release** | **YAML + JS** | GitHub Actions (`windows-latest`, `windows-11-arm`, `macos-15`, `ubuntu-24.04`, `ubuntu-24.04-arm`) | Automated `cargo test`, 6-target (`amd64` + `arm64` on Win/macOS/Linux) GUI + CLI builds, and auto GitHub Releases with Vietnamese changelogs |

## Desktop GUI & Tray / Menu Bar

- **Minimize / Close to Tray or Menu Bar**: Closing the window hides AntiBridge silently to your Windows Taskbar Tray, macOS Menu Bar (`ActivationPolicy::Accessory` hides the Dock icon), or Linux System Tray while the bridge keeps serving iOS connections.
- **Native Tray Menu**: Live endpoint & connected iOS count, Open / Minimize, Start / Stop / Restart, Copy Pairing URI, Mint New Pairing Code, Open Config Folder, and clean **Quit AntiBridge**.
- **Shared Persisted Config**: Both GUI and CLI read/write the OS-standard config file:
  - Windows: `%APPDATA%\AntiBridge\config.json`
  - macOS: `~/Library/Application Support/AntiBridge/config.json`
  - Linux: `~/.config/antibridge/config.json`

## Download Prebuilt Binaries

Grab the latest Windows `.exe`, macOS `.dmg`, Linux `.deb` / `.AppImage`, or standalone CLI archive from [GitHub Releases](https://github.com/fishuvn/anti-bridge/releases/latest).

## Build From Source

```bash
# Run core unit & E2E tests (REST, WebSocket streaming, security jail, QR)
cargo test -p anti-bridge-core

# Run standalone headless CLI
cargo run --release -p anti-bridge-cli -- --workspace /path/to/your/project

# Run Tauri v2 Desktop GUI (requires Tauri OS prerequisites on Linux)
npx @tauri-apps/cli@2 dev --manifest-path crates/anti-bridge-gui/Cargo.toml
```

## Security Controls

- Constant-time bearer token verification (`subtle::ConstantTimeEq`) with `0600` token persistence.
- Single-use 10-minute pairing codes with per-IP rate limiting.
- Strict canonical workspace path jail blocking `..` traversal, symlinks, Windows drive prefixes (`C:\...`), and UNC paths (`\\server\share`).
- Optional native Rustls HTTPS/WSS (`--tls-cert` + `--tls-key`).
