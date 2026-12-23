mod audio;
mod bot;
mod commands;
mod config;
mod http;
mod queue;
mod ytdlp;

use anyhow::{Context, Result};
use clap::Parser;
use config::Config;
use std::fs;
use std::path::Path;
use tracing::info;
use tracing_subscriber::EnvFilter;
use tsclientlib::Identity;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::parse();
    let identity = load_or_create_identity(&config)?;

    bot::run(config, identity).await
}

fn load_or_create_identity(config: &Config) -> Result<Identity> {
    if let Some(raw) = &config.identity {
        return Identity::new_from_ts_str(raw)
            .or_else(|_| Identity::new_from_str(raw))
            .context("invalid TS_IDENTITY string");
    }

    let path: &Path = &config.identity_file;
    if path.exists() {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let trimmed = raw.trim();
        return Identity::new_from_ts_str(trimmed)
            .or_else(|_| Identity::new_from_str(trimmed))
            .with_context(|| format!("invalid identity in {}", path.display()));
    }

    let id = Identity::create();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, id.key().to_ts())
        .with_context(|| format!("failed to write {}", path.display()))?;
    info!("Generated and saved new TeamSpeak identity to {}", path.display());
    Ok(id)
}
