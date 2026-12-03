//! The Linux rm_recover (src/recover). Never run it against Steven's tablet (../../CLAUDE.md).

use clap::Parser;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    rmclient::recover::app::run(rmclient::recover::cli::Cli::parse()).await
}
