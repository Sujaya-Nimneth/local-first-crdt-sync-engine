use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use crdt_wire::encode_error_frame;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, warn};

use crate::AppState;
use crate::room::RoomHandle;

/// WebSocket upgrade handler for `/ws/rooms/{room_id}`.
pub async fn ws_room_handler(
    Path(room_id): Path<String>,
    State(state): State<Arc<AppState>>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let room = match state.registry.get_or_open_room(&room_id).await {
        Ok(r) => r,
        Err(err) => {
            warn!(room_id, %err, "failed to open room");
            return (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response();
        }
    };
    let conn_id = state.registry.next_conn_id();
    ws.on_upgrade(move |socket| handle_socket(socket, room_id, room, state, conn_id))
}

async fn handle_socket(
    socket: WebSocket,
    room_id: String,
    room: RoomHandle,
    state: Arc<AppState>,
    conn_id: u64,
) {
    let Some(join) = room.join().await else {
        return;
    };
    state.registry.inc_peers();
    debug!(room_id, conn_id, "peer connected");

    let (mut ws_tx, mut ws_rx) = socket.split();
    if !join.sync_step1.is_empty()
        && ws_tx
            .send(Message::Binary(join.sync_step1.into()))
            .await
            .is_err()
    {
        room.leave(conn_id).await;
        state.registry.dec_peers();
        return;
    }
    if let Some(aw) = join.initial_awareness
        && ws_tx.send(Message::Binary(aw.into())).await.is_err()
    {
        room.leave(conn_id).await;
        state.registry.dec_peers();
        return;
    }

    let mut broadcast_rx = join.rx;

    loop {
        tokio::select! {
            inbound = ws_rx.next() => {
                match inbound {
                    Some(Ok(Message::Binary(bytes))) => {
                        match room.handle_frame(conn_id, bytes.to_vec()).await {
                            Ok(Some(reply)) => {
                                if ws_tx.send(Message::Binary(reply.into())).await.is_err() {
                                    break;
                                }
                            }
                            Ok(None) => {}
                            Err(err_msg) => {
                                warn!(room_id, conn_id, %err_msg, "rejecting malformed binary frame");
                                if let Ok(err_frame) = encode_error_frame(&err_msg) {
                                    let _ = ws_tx.send(Message::Binary(err_frame.into())).await;
                                }
                                let _ = ws_tx.send(Message::Close(None)).await;
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(p))) => {
                        if ws_tx.send(Message::Pong(p)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        debug!(room_id, conn_id, %err, "websocket read error");
                        break;
                    }
                }
            }
            bcast = broadcast_rx.recv() => {
                match bcast {
                    Ok(msg) => {
                        if msg.sender_conn_id != conn_id
                            && ws_tx.send(Message::Binary(msg.frame.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        warn!(room_id, conn_id, skipped, "broadcast receiver lagged");
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        }
    }

    room.leave(conn_id).await;
    state.registry.dec_peers();
    debug!(room_id, conn_id, "peer disconnected");
}
