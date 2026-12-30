mod commands;
mod support;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "FluentLogi Windows release maintenance tasks")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Release signing and Windows update-feed tasks.
    #[command(subcommand)]
    Release(commands::release::Command),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Release(command) => commands::release::run(command),
    }
}
