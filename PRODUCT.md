# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Stack

- **Core Engine (`crates/anti-bridge-core`)**: Rust (Axum 0.8 REST + WebSocket, Tokio async runtime, Rustls optional TLS, Subtle constant-time auth, QRCode SVG/Unicode renderer).
- **Headless CLI (`crates/anti-bridge-cli`)**: Standalone native Rust binary (`anti-bridge`) with Clap CLI and zero GUI dependencies for Windows, macOS, and Linux servers.
- **Desktop GUI (`crates/anti-bridge-gui`)**: Native Rust Tauri v2 application (`AntiBridge`) with Windows taskbar tray, macOS menu bar (`ActivationPolicy::Accessory`), Linux system tray, native OS folder/file dialogs, clipboard & folder opener, minimize-to-tray background runtime, live pairing QR, config editor, and clean Exit.

## Users

- **Primary User**: Technical operator controlling Google Antigravity (`agy`) on Windows, macOS, or Linux workstations from AntiRemote iOS.

## Product Purpose

Deliver a fast, small native Rust binary for Windows, macOS, and Linux that runs either as a background taskbar-tray/menubar desktop app with live QR pairing & configuration or as a standalone headless CLI daemon.
