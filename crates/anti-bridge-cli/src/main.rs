use anti_bridge_core::{
    default_app_data_dir, load_app_config, render_terminal_qr, save_app_config,
    start_bridge_server, BridgeOptions, BRIDGE_VERSION,
};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "anti-bridge",
    version = BRIDGE_VERSION,
    about = "Cross-platform native Rust remote control bridge CLI for Google Antigravity (agy) & AntiRemote iOS"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Bind address (default from config.json or 0.0.0.0)
    #[arg(long)]
    host: Option<String>,

    /// Listen port (default from config.json or 8787)
    #[arg(long)]
    port: Option<u16>,

    /// Trusted workspace directory (repeatable)
    #[arg(long = "workspace")]
    workspaces: Vec<String>,

    /// CLI execution adapter: auto | agy | mock
    #[arg(long)]
    adapter: Option<String>,

    /// Display name shown on iPhone
    #[arg(long)]
    name: Option<String>,

    /// Explicit bearer token (min 16 chars)
    #[arg(long, env = "ANTIREMOTE_TOKEN")]
    token: Option<String>,

    /// TLS certificate PEM path (enables HTTPS/WSS)
    #[arg(long)]
    tls_cert: Option<String>,

    /// TLS private key PEM path
    #[arg(long)]
    tls_key: Option<String>,

    /// Config and state directory override
    #[arg(long, env = "ANTIBRIDGE_HOME")]
    state_dir: Option<PathBuf>,

    /// Pass --dangerously-skip-permissions to agy headless runs
    #[arg(long)]
    allow_skip_permissions: bool,

    /// Persist passed flags to shared GUI/CLI config.json
    #[arg(long)]
    save_config: bool,

    /// Skip terminal QR output on startup
    #[arg(long)]
    no_qr: bool,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start the headless remote bridge server (default)
    Start,
    /// Print active persisted config file path and JSON
    Config,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let state_dir = cli.state_dir.unwrap_or_else(default_app_data_dir);
    let (config_path, mut cfg) = load_app_config(&state_dir);

    if let Some(h) = cli.host {
        cfg.host = h;
    }
    if let Some(p) = cli.port {
        cfg.port = p;
    }
    if let Some(n) = cli.name {
        cfg.host_name = n;
    }
    if let Some(a) = cli.adapter {
        cfg.adapter = a;
    }
    if !cli.workspaces.is_empty() {
        cfg.workspaces = cli.workspaces;
    }
    if let Some(cert) = cli.tls_cert {
        cfg.tls_cert_path = cert;
    }
    if let Some(key) = cli.tls_key {
        cfg.tls_key_path = key;
    }
    if cli.allow_skip_permissions {
        cfg.allow_skip_permissions = true;
    }
    cfg = cfg.sanitized();

    if cli.save_config {
        match save_app_config(&state_dir, cfg.clone()) {
            Ok((p, saved)) => {
                cfg = saved;
                println!("Saved config to {}", p.display());
            }
            Err(e) => {
                eprintln!("Failed to save config: {e}");
                std::process::exit(1);
            }
        }
    }

    if matches!(cli.command, Some(Commands::Config)) {
        println!("Config path: {}", config_path.display());
        println!(
            "{}",
            serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| "{}".to_string())
        );
        return;
    }

    let mut opts = BridgeOptions::from_config(cfg, state_dir);
    opts.explicit_token = cli.token;

    let handle = match start_bridge_server(opts).await {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Fatal error: {e}");
            std::process::exit(1);
        }
    };

    let info = handle.info();
    let ws_paths: Vec<&str> = handle.workspaces().iter().map(|w| w.path.as_str()).collect();

    println!(
        "\nAntiBridge v{} ({}-{}) listening on {}",
        BRIDGE_VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH,
        info.base_url
    );
    println!("Config:      {}", config_path.display());
    println!(
        "Adapter:     {} (agy installed: {})",
        info.adapter_mode,
        if info.agy_installed { "yes" } else { "no" }
    );
    println!("Workspaces:  {}", ws_paths.join(", "));
    println!(
        "Pair Code:   {} (single-use, expires {})",
        info.pairing_code, info.pairing_expires_at
    );
    println!("Pair URI:    {}", info.pairing_uri);

    if !cli.no_qr {
        println!("\nScan this QR code in AntiRemote iOS (Settings -> Pair via QR):\n");
        println!("{}\n", render_terminal_qr(&info.pairing_uri));
    }

    let _ = tokio::signal::ctrl_c().await;
    println!("\nShutting down AntiBridge...");
    handle.stop().await;
}
