#![forbid(unsafe_code)]

pub mod room;
pub mod storage;
pub mod telemetry;
pub mod ws;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

use crate::room::{DEFAULT_COMPACTION_THRESHOLD, RoomRegistry};
use crate::storage::{StorageError, StorageHandle};

/// Configuration options for building the Axum sync relay application.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub db_path: PathBuf,
    pub compaction_threshold: usize,
    pub static_dir: Option<PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from("sync_relay.sqlite"),
            compaction_threshold: DEFAULT_COMPACTION_THRESHOLD,
            static_dir: None,
        }
    }
}

/// Shared application state injected into Axum handlers.
pub struct AppState {
    pub registry: Arc<RoomRegistry>,
}

/// Builds the configured Axum [`Router`] and returns the [`RoomRegistry`] handle
/// for graceful shutdown flushing.
pub fn build_app(config: &ServerConfig) -> Result<(Router, Arc<RoomRegistry>), StorageError> {
    let storage = StorageHandle::open(&config.db_path)?;
    let registry = RoomRegistry::new(storage, config.compaction_threshold);
    let state = Arc::new(AppState {
        registry: Arc::clone(&registry),
    });

    let mut router = Router::new()
        .route("/ws/rooms/{room_id}", get(ws::ws_room_handler))
        .route("/api/health", get(telemetry::health_handler))
        .route(
            "/api/rooms/{room_id}/telemetry",
            get(telemetry::room_telemetry_handler),
        )
        .with_state(state)
        .layer(CorsLayer::permissive())
        .layer(CompressionLayer::new());

    if let Some(static_dir) = &config.static_dir
        && static_dir.exists()
    {
        let index = static_dir.join("index.html");
        let service = ServeDir::new(static_dir).fallback(ServeFile::new(index));
        router = router.fallback_service(service);
    }

    Ok((router, registry))
}
