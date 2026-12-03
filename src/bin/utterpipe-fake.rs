use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use utterpipe::fake;
use utterpipe::store::FakeStore;

#[derive(Parser)]
#[command(
    name = "utterpipe-fake",
    version,
    about = "Deterministic UtterPipe provider (v1, or v2 with --major 2)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the machine protocol.
    Protocol(ProtocolArgs),
    /// Print provider identity and capabilities.
    Info,
    /// Check that the provider executable can start.
    Doctor,
    /// Internal shared-store test helpers.
    #[command(hide = true)]
    Store(StoreArgs),
}

#[derive(Args)]
struct ProtocolArgs {
    #[arg(long, required = true)]
    stdio: bool,
    /// Protocol major to speak: 1, or 2 (the SPEC-V2 draft).
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=2))]
    major: u32,
}

#[derive(Args)]
struct StoreArgs {
    #[command(subcommand)]
    command: StoreCommand,
}

#[derive(Subcommand)]
enum StoreCommand {
    Install {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        version: String,
    },
    HoldLease {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        ready_file: PathBuf,
        #[arg(long, default_value_t = 2_000)]
        milliseconds: u64,
    },
    Remove {
        #[arg(long)]
        data_dir: PathBuf,
    },
    HoldMutation {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        ready_file: PathBuf,
        #[arg(long, default_value_t = 2_000)]
        milliseconds: u64,
    },
}

#[tokio::main]
async fn main() {
    if let Err(error) = execute(Cli::parse()).await {
        eprintln!("utterpipe-fake: {error}");
        std::process::exit(1);
    }
}

async fn execute(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    match cli.command {
        Command::Protocol(arguments) => {
            if !arguments.stdio {
                return Err("--stdio is required".into());
            }
            if arguments.major == 2 {
                utterpipe::v2::fake::run(tokio::io::stdin(), tokio::io::stdout()).await?;
                // Exit now (v1 §16): Tokio's stdin reader is a blocking
                // thread the runtime would otherwise wait for until the host
                // closes stdin.
                std::process::exit(0);
            }
            fake::run(tokio::io::stdin(), tokio::io::stdout()).await?;
        }
        Command::Info => println!(
            "slug: {}\nversion: {}\nprotocol: utterpipe.tts/1\ndelivery: complete, incremental",
            fake::SLUG,
            fake::VERSION
        ),
        Command::Doctor => println!("ready"),
        Command::Store(arguments) => execute_store(arguments.command).await?,
    }
    Ok(())
}

async fn execute_store(command: StoreCommand) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        StoreCommand::Install { data_dir, version } => {
            FakeStore::management(data_dir)?.install_and_activate(&version, b"fake")?;
        }
        StoreCommand::HoldLease {
            data_dir,
            ready_file,
            milliseconds,
        } => {
            let lease = FakeStore::runtime(data_dir)?.lease_active()?;
            std::fs::write(ready_file, lease.version.as_bytes())?;
            tokio::time::sleep(Duration::from_millis(milliseconds)).await;
            drop(lease);
        }
        StoreCommand::Remove { data_dir } => {
            let version = FakeStore::management(data_dir)?.remove_active()?;
            println!("{version}");
        }
        StoreCommand::HoldMutation {
            data_dir,
            ready_file,
            milliseconds,
        } => {
            let store = FakeStore::management(data_dir)?;
            let guard = store.try_mutation()?;
            std::fs::write(ready_file, b"ready")?;
            tokio::time::sleep(Duration::from_millis(milliseconds)).await;
            drop(guard);
        }
    }
    Ok(())
}
