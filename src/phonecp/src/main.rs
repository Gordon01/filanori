#![forbid(unsafe_code)]

mod copy;
mod endpoint;
mod picker;
mod session;

use std::{io::IsTerminal, process::ExitCode};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use tracing::debug;
use tracing_subscriber::EnvFilter;
use wft::Wft;

/// Copies files between Wi-Fi File Transfer phones and local directories.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// Include technical error reports.
    #[arg(long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Recursively copy a file or directory, resuming an interrupted session.
    Copy(copy::CopyArgs),
    /// Show server-reported storage and media sizes.
    StorageInfo {
        /// Phone as IP[:PORT]; interactive terminals pick a discovered phone when omitted.
        device: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    debug!("CL arguments: {cli:#?}");
    match run(cli.command, cli.verbose).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            print_error(&error, cli.verbose);
            ExitCode::FAILURE
        }
    }
}

fn print_error(error: &anyhow::Error, verbose: bool) {
    eprintln!("error: {}", format_error(error, verbose));
}

fn format_error(error: &anyhow::Error, verbose: bool) -> String {
    let mut message = format!("{error:#}");
    if verbose {
        for cause in error.chain().skip(1) {
            message.push_str(&format!("\n  Debug: {cause:?}"));
        }
    }
    message
}

async fn run(command: Option<Command>, verbose: bool) -> Result<()> {
    match command.unwrap_or_else(|| Command::Copy(copy::CopyArgs::default())) {
        Command::Copy(args) => args.run(verbose).await,
        Command::StorageInfo { device } => {
            let address = match device {
                Some(device) => wft::device_address(device.trim_matches('/'))
                    .ok_or_else(|| anyhow!("Not a phone address: {device}"))?,
                None if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() => {
                    picker::Picker::start(verbose).pick_phone().await?
                }
                None => bail!("A phone address is required in non-interactive mode"),
            };
            let wft = Wft::new(address)
                .await
                .with_context(|| format!("Cannot read storage information from {address}"))?;
            println!(
                "{}",
                wft.storages()
                    .await
                    .with_context(|| format!("Cannot read storage information from {address}"))?
            );
            Ok(())
        }
    }
}
