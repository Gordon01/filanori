#![forbid(unsafe_code)]

mod copy;
mod endpoint;
mod picker;
mod session;

use std::io::IsTerminal;

use anyhow::Context;

use clap::{Parser, Subcommand};
use tracing::debug;
use tracing_subscriber::EnvFilter;
use wft::Wft;

/// Copies files between Wi-Fi File Transfer phones and local directories.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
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
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    debug!("CL arguments: {cli:#?}");
    match cli.command.unwrap_or_else(|| {
        Command::Copy(copy::CopyArgs {
            session_name: "default".to_owned(),
            ..Default::default()
        })
    }) {
        Command::Copy(args) => args.run().await,
        Command::StorageInfo { device } => {
            let address = match device {
                Some(device) => wft::device_address(device.trim_matches('/'))
                    .with_context(|| format!("Not a phone address: {device}"))?,
                None if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() => {
                    picker::pick_phone(&picker::Discovery::start()).await?
                }
                None => anyhow::bail!("A phone address is required in non-interactive mode"),
            };
            let wft = Wft::new(address).await?;
            println!("{}", wft.storages().await?);
            Ok(())
        }
    }
}
