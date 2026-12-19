use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

use sc_wisp::{daemon, dbus, inspect, profile::ProfileStore};

#[derive(Parser, Debug)]
#[command(
    name = "sc-wisp",
    version,
    about = "Steam-free Linux input mapper daemon for the 2026 Steam Controller (Triton)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the background input mapper daemon and org.scwisp.Input1 D-Bus service.
    Daemon {
        /// Profile active when no application lease is held.
        #[arg(long, default_value = "desktop")]
        default_profile: String,
    },
    /// Show connected controllers, active profile, and masked hidraw paths.
    Status,
    /// List available built-in and user YAML profiles.
    Profiles,
    /// Change the running daemon's base profile.
    SetProfile { name: String },
    /// Reload user YAML profiles in the running daemon without restarting.
    Reload,
    /// Dump live parsed (and optionally raw hex) HID telemetry from Triton endpoints.
    Inspect {
        /// Specific /dev/hidrawN path to inspect instead of auto-discovering Triton devices.
        #[arg(long)]
        device: Option<PathBuf>,
        /// Also print raw hex bytes of every incoming HID packet.
        #[arg(long)]
        raw: bool,
        /// Do not enable raw IMU streaming in maintenance feature reports.
        #[arg(long)]
        no_imu: bool,
        /// Passive mode: do not send lizard-off/IMU feature reports (safe while daemon runs).
        #[arg(long)]
        passive: bool,
        /// Minimum interval in milliseconds between steady-state summary lines.
        #[arg(long, default_value_t = 100)]
        rate_ms: u64,
    },
    /// Run a command under a crash-safe controller profile lease.
    Run {
        /// Profile to activate while the command runs (e.g. gamepad, kbm, dualsense-gyro).
        #[arg(short, long, default_value = "gamepad")]
        profile: String,
        /// Optional application identifier recorded on the lease.
        #[arg(long)]
        app_id: Option<String>,
        /// Command and arguments to execute.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    match run(Cli::parse()).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::Daemon { default_profile } => {
            daemon::run_daemon(default_profile).await?;
            Ok(ExitCode::SUCCESS)
        }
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
            Ok(ExitCode::SUCCESS)
        }
        Command::Profiles => {
            let store = ProfileStore::load()?;
            for name in store.names() {
                println!("{name}");
            }
            if let Some(dir) = ProfileStore::user_profiles_dir() {
                println!("\nUser profiles folder: {}", dir.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::SetProfile { name } => {
            dbus::client_set_base_profile(&name).await?;
            println!("Base profile set to '{name}'.");
            Ok(ExitCode::SUCCESS)
        }
        Command::Reload => {
            let names = dbus::client_reload_profiles().await?;
            println!("Reloaded {} profiles: {}", names.len(), names.join(", "));
            Ok(ExitCode::SUCCESS)
        }
        Command::Inspect {
            device,
            raw,
            no_imu,
            passive,
            rate_ms,
        } => {
            inspect::run_inspect(inspect::InspectOptions {
                device,
                raw,
                enable_imu: !no_imu,
                passive,
                rate: Duration::from_millis(rate_ms),
            })
            .await?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Run {
            profile,
            app_id,
            command,
        } => {
            let (program, args) = command.split_first().context("Command must not be empty")?;
            let app_id = app_id.unwrap_or_else(|| program.clone());
            let lease = dbus::CliLease::acquire(&profile, &app_id).await?;
            if lease.is_none() {
                tracing::warn!("sc-wisp daemon not running; launching without a profile lease");
            }

            let mut cmd = tokio::process::Command::new(program);
            cmd.args(args);
            // Prevent SDL3 apps from opening raw Triton hidraw alongside sc-wisp's virtual uinput.
            if profile != "passthrough" && std::env::var_os("SDL_JOYSTICK_HIDAPI_STEAM").is_none() {
                cmd.env("SDL_JOYSTICK_HIDAPI_STEAM", "0");
            }
            let status = cmd
                .status()
                .await
                .with_context(|| format!("Failed to spawn '{program}'"))?;

            if let Some(lease) = lease {
                lease.release().await;
            }
            let code = status.code().unwrap_or(1) as u8;
            Ok(ExitCode::from(code))
        }
    }
}
