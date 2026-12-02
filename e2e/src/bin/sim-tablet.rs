//! sim-tablet <bench URL> [rotation degrees]
//! Pair a simulated Paper Pro Move with the bench and share a moving test picture until stopped.
//! For running `rmclient --bench <URL> view` by hand.
use anyhow::Result;
use rmclient_e2e::{Script, pair_on_bench, run_tablet};

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,datachannel=warn")).init();
    let base = url::Url::parse(&std::env::args().nth(1).unwrap_or_else(|| "http://127.0.0.1:8085".into()))?;
    let rotation = std::env::args().nth(2).map(|r| r.parse()).transpose()?.unwrap_or(0);
    let id = format!("SIM-{}", std::process::id());
    let api = pair_on_bench(&base, &id, "remarkable").await?;
    let script = Script { width: 960, height: 1696, updates: 0, rotation, cursor: (480, 848), ..Default::default() };
    tokio::select! {
        r = run_tablet(api, script) => { r?; }
        _ = tokio::signal::ctrl_c() => {}
    }
    Ok(())
}
