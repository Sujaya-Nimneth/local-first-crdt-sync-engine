use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};

use crate::AppState;

#[derive(Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub active_rooms: usize,
    pub connected_peers: usize,
    pub uptime_secs: u64,
}

/// `GET /api/health`
pub async fn health_handler(State(state): State<Arc<AppState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        active_rooms: state.registry.active_rooms_count().await,
        connected_peers: state.registry.connected_peers(),
        uptime_secs: state.registry.uptime_secs(),
    })
}

/// `GET /api/rooms/{room_id}/telemetry`
pub async fn room_telemetry_handler(
    Path(room_id): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    match state.registry.room_telemetry(&room_id).await {
        Ok(tel) => (StatusCode::OK, Json(tel)).into_response(),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}
