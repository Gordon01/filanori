//! `wfx-host`: drive a WFX plugin the way Double Commander does.

mod args;
mod commands;
mod terminal;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    commands::run(args::Args::parse()).unwrap_or_else(|error| {
        eprintln!("wfx-host: {error:#}");
        ExitCode::FAILURE
    })
}
