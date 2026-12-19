use anyhow::Result;
use clap::{Parser, Subcommand};

use sc_wisp::{daemon, dbus, profile::ProfileStore};

#[derive(Parser, Debug)]
#[command(
    name = "sc-wisp",
    version,
    about = "Steam-free 2026 Steam Controller mapper daemon"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the background input mapper daemon and org.soltra.Input1 D-Bus service.
    Daemon {
        /// Profile active when no game lease is held.
        #[arg(long, default_value = "desktop")]
        default_profile: String,
    },
    /// Show connected controllers, active profile, and masked hidraw paths.
    Status,
    /// List available built-in and user YAML profiles.
    Profiles,
    /// Change the running daemon's base profile.
    SetProfile { name: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Daemon { default_profile } => daemon::run_daemon(default_profile).await,
        Command::Status => {
            let (active, controllers, masked) = dbus::client_status().await?;
            println!("Active profile: {active}");
            if controllers.is_empty() {
                println!("Controllers: none connected");
            } else {
                println!("Controllers:");
                for c in controllers {
                    let state = if c.charging { "charging" } else { "battery" };
                    println!(
                        "  slot {} [{}] {}% ({state}) — {}",
                        c.slot, c.transport, c.battery_pct, c.hidraw_path
                    );
                }
            }
            if !masked.is_empty() {
                println!("Masked hidraw paths: {}", masked.join(", "));
            }
            Ok(())
        }
        Command::Profiles => {
            let store = ProfileStore::load()?;
            for name in store.names() {
                println!("{name}");
            }
            if let Some(dir) = ProfileStore::user_profiles_dir() {
                println!("\nUser profiles folder: {}", dir.display());
            }
            Ok(())
        }
        Command::SetProfile { name } => {
            dbus::client_set_base_profile(&name).await?;
            println!("Base profile set to '{name}'.");
            Ok(())
        }
    }
}
