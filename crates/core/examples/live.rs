//! Fetches a Discord URL twice, without and with the engine, using the system's
//! `curl`. Needs no admin rights and changes no settings.
//!
//! `cargo run -p dodpi-core --example live` runs the check;
//! add `-- serve` to keep the engine running until Ctrl+C instead.

use std::error::Error;

use dodpi_core::{Engine, EngineConfig, LOOPBACK};
use tokio::process::Command;

const URL: &str = "https://discord.com/api/v10/gateway";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter("dodpi_core=debug")
        .init();

    println!("without the engine: {}", fetch(&[]).await?);

    let engine = Engine::start(EngineConfig::default()).await?;
    if std::env::args().any(|arg| arg == "serve") {
        tokio::signal::ctrl_c().await?;
    } else {
        let through_relay = format!("discord.com:443:{LOOPBACK}");
        println!(
            "with the engine:    {}",
            fetch(&["--resolve", &through_relay]).await?
        );
    }
    engine.shutdown().await;
    Ok(())
}

async fn fetch(extra: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("curl")
        .args(["--silent", "--show-error", "--max-time", "20", URL])
        .args(["--write-out", " (HTTP %{http_code})"])
        .args(extra)
        .output()
        .await?;
    let text = [output.stdout, output.stderr].concat();
    Ok(String::from_utf8_lossy(&text).trim().replace('\n', " "))
}
