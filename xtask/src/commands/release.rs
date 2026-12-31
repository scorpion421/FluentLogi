pub(crate) mod windows_feed;

use anyhow::Result;
use clap::Subcommand;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Generate minisign keys, sign Windows release packages, and emit channel manifests.
    WindowsFeed(windows_feed::Args),
}

pub(crate) fn run(command: Command) -> Result<()> {
    match command {
        Command::WindowsFeed(args) => windows_feed::run(&args),
    }
}
