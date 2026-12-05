#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use sync_server::room::DEFAULT_COMPACTION_THRESHOLD;
use sync_server::{ServerConfig, build_app};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "sync-server", about = "Local-First CRDT WebSocket Sync Relay")]
struct Cli {
    /// Address to bind HTTP/WebSocket listener.
    #[arg(long, env = "SYNC_BIND", default_value = "0.0.0.0:8080")]
    bind: SocketAddr,

    /// SQLite database file path (or `:memory:`).
    #[arg(long, env = "SYNC_DB_PATH", default_value = "sync_relay.sqlite")]
    db_path: PathBuf,

    /// Number of WAL deltas before automatic snapshot compaction.
    #[arg(long, env = "SYNC_COMPACT_THRESHOLD", default_value_t = DEFAULT_COMPACTION_THRESHOLD)]
    compaction_threshold: usize,

    /// Optional directory containing built frontend static assets (`web/dist`).
    #[arg(long, env = "SYNC_STATIC_DIR")]
    static_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let config = ServerConfig {
        db_path: cli.db_path,
        compaction_threshold: cli.compaction_threshold,
        static_dir: cli.static_dir,
    };

    let (app, registry) = build_app(&config)?;
    let listener = TcpListener::bind(cli.bind).await?;
    let local_addr = listener.local_addr()?;
    info!(%local_addr, db = %config.db_path.display(), "sync-server listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("flushing active rooms before exit");
    registry.shutdown_flush().await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
