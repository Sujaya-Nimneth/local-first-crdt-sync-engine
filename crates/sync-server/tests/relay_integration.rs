#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use crdt_core::{ClientId, Document};
use crdt_wire::{
    AppliedFrame, apply_wire_frame, encode_delta_batch, encode_sync_step1,
};
use futures_util::{SinkExt, StreamExt};
use rand::{RngExt, SeedableRng};
use rand_chacha::ChaCha8Rng;
use sync_server::room::RoomTelemetry;
use sync_server::telemetry::HealthResponse;
use sync_server::{ServerConfig, build_app};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

fn cid(n: u64) -> ClientId {
    ClientId::new(n).unwrap()
}

struct TestServer {
    addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn start(db_path: PathBuf, compaction_threshold: usize) -> Self {
        let config = ServerConfig {
            db_path,
            compaction_threshold,
            static_dir: None,
        };
        let (app, registry) = build_app(&config).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let join = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
            registry.shutdown_flush().await;
        });

        Self {
            addr,
            shutdown_tx: Some(shutdown_tx),
            join,
        }
    }

    async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.join.await;
    }
}

struct WsClient {
    doc: Document,
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
}

impl WsClient {
    async fn connect(addr: SocketAddr, room: &str, client_id: u64) -> Self {
        let url = format!("ws://{addr}/ws/rooms/{room}");
        let (mut ws, _) = connect_async(&url).await.unwrap();
        let doc = Document::new(cid(client_id));
        let s1 = encode_sync_step1(&doc).unwrap();
        ws.send(Message::Binary(s1.into())).await.unwrap();
        Self { doc, ws }
    }

    async fn reconnect(addr: SocketAddr, room: &str, doc: Document) -> Self {
        let url = format!("ws://{addr}/ws/rooms/{room}");
        let (mut ws, _) = connect_async(&url).await.unwrap();
        let s1 = encode_sync_step1(&doc).unwrap();
        ws.send(Message::Binary(s1.into())).await.unwrap();
        Self { doc, ws }
    }

    async fn pump_for(&mut self, dur: Duration) {
        let deadline = tokio::time::Instant::now() + dur;
        loop {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            match tokio::time::timeout(rem, self.ws.next()).await {
                Ok(Some(Ok(Message::Binary(bytes)))) => {
                    match apply_wire_frame(&mut self.doc, &bytes).unwrap() {
                        AppliedFrame::SyncStep1 { reply_frame, .. } => {
                            let _ = self.ws.send(Message::Binary(reply_frame.into())).await;
                        }
                        AppliedFrame::SyncStep2 { .. }
                        | AppliedFrame::DeltaBatch { .. }
                        | AppliedFrame::Snapshot { .. }
                        | AppliedFrame::Awareness(_)
                        | AppliedFrame::Heartbeat
                        | AppliedFrame::Error(_) => {}
                    }
                }
                Ok(Some(Ok(Message::Ping(p)))) => {
                    let _ = self.ws.send(Message::Pong(p)).await;
                }
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(_)) | None) | Err(_) => break,
            }
        }
    }
}

#[tokio::test]
async fn five_peer_live_storm_converges_identically() {
    let tmp = std::env::temp_dir().join(format!(
        "crdt_storm_{}.sqlite",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    let srv = TestServer::start(tmp.clone(), 1_000).await;

    let mut clients = Vec::new();
    for i in 1..=5u64 {
        clients.push(WsClient::connect(srv.addr, "storm-room", i).await);
    }

    // Pump initial handshakes.
    for c in &mut clients {
        c.pump_for(Duration::from_millis(40)).await;
    }

    // Drive 500 concurrent operations (100 per peer) with interleaved pumping.
    let mut rng = ChaCha8Rng::seed_from_u64(0x5708_0001);
    for round in 0..100usize {
        for (idx, c) in clients.iter_mut().enumerate() {
            let pos = c.doc.len_utf16();
            let snippet = if round % 10 == 0 {
                format!("[p{}:🦀]", idx + 1)
            } else {
                format!("p{}_{} ", idx + 1, round)
            };
            let ops = c.doc.local_insert_utf16(pos, &snippet).unwrap();
            let frame = encode_delta_batch(&ops).unwrap();
            c.ws.send(Message::Binary(frame.into())).await.unwrap();
        }
        if rng.random_bool(0.35) {
            for c in &mut clients {
                c.pump_for(Duration::from_millis(10)).await;
            }
        }
    }

    // Drain all broadcasts cleanly.
    for _ in 0..4 {
        for c in &mut clients {
            c.pump_for(Duration::from_millis(60)).await;
        }
    }

    let expected = clients[0].doc.text();
    assert_ne!(expected, "");
    for c in &clients {
        assert_eq!(c.doc.text(), expected);
        assert_eq!(c.doc.state_vector(), clients[0].doc.state_vector());
    }

    // Verify REST /api/health and /api/rooms/{room_id}/telemetry
    let http = reqwest::Client::new();
    let health: HealthResponse = http
        .get(format!("http://{}/api/health", srv.addr))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health.status, "ok");
    assert_eq!(health.connected_peers, 5);
    assert_eq!(health.active_rooms, 1);

    let tel: RoomTelemetry = http
        .get(format!("http://{}/api/rooms/storm-room/telemetry", srv.addr))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tel.active_peers, 5);
    assert_eq!(tel.total_ops, 500);
    assert!(tel.rle_span_count > 0);
    assert!(tel.wal_bytes > 0);

    for mut c in clients {
        let _ = c.ws.close(None).await;
    }
    srv.shutdown().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn offline_catchup_across_compaction_and_server_restart() {
    let tmp = std::env::temp_dir().join(format!(
        "crdt_restart_{}.sqlite",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);

    // Phase A: Initial server with compaction_threshold = 100
    let srv1 = TestServer::start(tmp.clone(), 100).await;
    let mut c1 = WsClient::connect(srv1.addr, "persist-room", 101).await;
    let mut c2 = WsClient::connect(srv1.addr, "persist-room", 102).await;
    let mut c3 = WsClient::connect(srv1.addr, "persist-room", 103).await;

    let seed_ops = c1.doc.local_insert_utf16(0, "seed-header\n").unwrap();
    c1.ws
        .send(Message::Binary(encode_delta_batch(&seed_ops).unwrap().into()))
        .await
        .unwrap();
    c2.pump_for(Duration::from_millis(80)).await;
    c3.pump_for(Duration::from_millis(80)).await;
    assert_eq!(c2.doc.text(), "seed-header\n");
    assert_eq!(c3.doc.text(), "seed-header\n");

    // Client 1 disconnects and goes offline while performing 200 edits.
    let _ = c1.ws.close(None).await;
    let mut offline_doc1 = c1.doc;
    for i in 0..200usize {
        let pos = offline_doc1.len_utf16();
        let _ = offline_doc1.local_insert_utf16(pos, &format!("off{i}_")).unwrap();
    }

    // Clients 2 & 3 push 1,200 ops (600 each), crossing compaction threshold 12 times!
    for i in 0..600usize {
        let ops2 = c2
            .doc
            .local_insert_utf16(c2.doc.len_utf16(), &format!("b{i} "))
            .unwrap();
        c2.ws
            .send(Message::Binary(encode_delta_batch(&ops2).unwrap().into()))
            .await
            .unwrap();

        let ops3 = c3
            .doc
            .local_insert_utf16(c3.doc.len_utf16(), &format!("c{i} "))
            .unwrap();
        c3.ws
            .send(Message::Binary(encode_delta_batch(&ops3).unwrap().into()))
            .await
            .unwrap();

        if i % 50 == 0 {
            c2.pump_for(Duration::from_millis(15)).await;
            c3.pump_for(Duration::from_millis(15)).await;
        }
    }
    c2.pump_for(Duration::from_millis(150)).await;
    c3.pump_for(Duration::from_millis(150)).await;

    let http = reqwest::Client::new();
    let tel: RoomTelemetry = http
        .get(format!("http://{}/api/rooms/persist-room/telemetry", srv1.addr))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tel.snapshot_bytes > 0);
    assert!(tel.wal_entries < 100);

    let _ = c2.ws.close(None).await;
    let _ = c3.ws.close(None).await;
    let doc2_saved = c2.doc;
    let doc3_saved = c3.doc;

    // Shut down server completely and restart a fresh instance from the same SQLite WAL on disk.
    srv1.shutdown().await;
    let srv2 = TestServer::start(tmp.clone(), 100).await;

    let mut c1_re = WsClient::reconnect(srv2.addr, "persist-room", offline_doc1).await;
    let mut c2_re = WsClient::reconnect(srv2.addr, "persist-room", doc2_saved).await;
    let mut c3_re = WsClient::reconnect(srv2.addr, "persist-room", doc3_saved).await;

    for _ in 0..5 {
        c1_re.pump_for(Duration::from_millis(80)).await;
        c2_re.pump_for(Duration::from_millis(80)).await;
        c3_re.pump_for(Duration::from_millis(80)).await;
    }

    assert_eq!(c1_re.doc.text(), c2_re.doc.text());
    assert_eq!(c2_re.doc.text(), c3_re.doc.text());
    assert!(c1_re.doc.text().contains("off199_"));
    assert!(c1_re.doc.text().contains("b599 "));
    assert!(c1_re.doc.text().contains("c599 "));

    let _ = c1_re.ws.close(None).await;
    let _ = c2_re.ws.close(None).await;
    let _ = c3_re.ws.close(None).await;
    srv2.shutdown().await;
    let _ = std::fs::remove_file(&tmp);
}

#[tokio::test]
async fn malformed_crc_frame_isolation_preserves_healthy_peers() {
    let srv = TestServer::start(PathBuf::from(":memory:"), 1_000).await;

    let mut healthy_a = WsClient::connect(srv.addr, "iso-room", 1).await;
    let mut healthy_b = WsClient::connect(srv.addr, "iso-room", 2).await;
    let url = format!("ws://{}/ws/rooms/iso-room", srv.addr);
    let (mut bad_ws, _) = connect_async(&url).await.unwrap();

    healthy_a.pump_for(Duration::from_millis(40)).await;
    healthy_b.pump_for(Duration::from_millis(40)).await;

    // Malicious client sends a corrupted CF v1 frame with bad CRC.
    let mut doc_tmp = Document::new(cid(99));
    let ops_bad = doc_tmp.local_insert_utf16(0, "corrupt").unwrap();
    let mut bad_frame = encode_delta_batch(&ops_bad).unwrap();
    let last = bad_frame.len() - 1;
    bad_frame[last] ^= 0xFF;
    bad_ws.send(Message::Binary(bad_frame.into())).await.unwrap();

    // Server returns ErrorFrame and closes ONLY bad_ws.
    let mut saw_error_frame = false;
    for _ in 0..4 {
        match tokio::time::timeout(Duration::from_secs(2), bad_ws.next()).await {
            Ok(Some(Ok(Message::Binary(bytes)))) => {
                if let Ok(AppliedFrame::Error(_)) = apply_wire_frame(&mut doc_tmp, &bytes) {
                    saw_error_frame = true;
                    break;
                }
            }
            Ok(Some(Ok(Message::Close(_))) | None) | Err(_) => break,
            _ => {}
        }
    }
    assert!(saw_error_frame);

    // Healthy peers continue operating unaffected.
    let ops_a = healthy_a.doc.local_insert_utf16(0, "healthy!").unwrap();
    healthy_a
        .ws
        .send(Message::Binary(encode_delta_batch(&ops_a).unwrap().into()))
        .await
        .unwrap();
    healthy_b.pump_for(Duration::from_millis(80)).await;
    assert_eq!(healthy_b.doc.text(), "healthy!");

    let _ = healthy_a.ws.close(None).await;
    let _ = healthy_b.ws.close(None).await;
    srv.shutdown().await;
}
