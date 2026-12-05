use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crdt_core::{ClientId, Document};
use crdt_wire::{
    AppliedFrame, AwarenessUpdate, PeerAwareness, apply_wire_frame, encode_awareness_frame,
    encode_snapshot, encode_sync_step1,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, broadcast, mpsc, oneshot};
use tracing::{info, warn};

use crate::storage::{StorageError, StorageHandle};

pub const DEFAULT_COMPACTION_THRESHOLD: usize = 1_000;
const AWARENESS_TTL: Duration = Duration::from_secs(15);
const IDLE_COMPACT_AFTER: Duration = Duration::from_secs(30);
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(300);

#[derive(Clone, Debug)]
pub struct RoomBroadcast {
    pub sender_conn_id: u64,
    pub frame: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoomTelemetry {
    pub room_id: String,
    pub active_peers: usize,
    pub wal_entries: usize,
    pub total_ops: i64,
    pub snapshot_bytes: usize,
    pub wal_bytes: usize,
    pub rle_span_count: usize,
    pub tombstone_ratio: f64,
    pub state_vector: BTreeMap<String, u32>,
}

#[derive(Clone, Debug)]
struct PresenceEntry {
    awareness: PeerAwareness,
    expires_at: Instant,
}

enum RoomCmd {
    Join {
        reply: oneshot::Sender<JoinPayload>,
    },
    Leave {
        conn_id: u64,
    },
    IngressFrame {
        conn_id: u64,
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<Option<Vec<u8>>, String>>,
    },
    Telemetry {
        reply: oneshot::Sender<RoomTelemetry>,
    },
    CompactAndFlush {
        reply: oneshot::Sender<()>,
    },
}

pub struct JoinPayload {
    pub sync_step1: Vec<u8>,
    pub initial_awareness: Option<Vec<u8>>,
    pub rx: broadcast::Receiver<RoomBroadcast>,
}

/// Cloneable handle to an active [`RoomActor`].
#[derive(Clone)]
pub struct RoomHandle {
    tx: mpsc::Sender<RoomCmd>,
}

impl RoomHandle {
    pub async fn join(&self) -> Option<JoinPayload> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(RoomCmd::Join { reply }).await.ok()?;
        rx.await.ok()
    }

    pub async fn leave(&self, conn_id: u64) {
        let _ = self.tx.send(RoomCmd::Leave { conn_id }).await;
    }

    pub async fn handle_frame(
        &self,
        conn_id: u64,
        bytes: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(RoomCmd::IngressFrame {
                conn_id,
                bytes,
                reply,
            })
            .await
            .map_err(|_| "room actor closed".to_string())?;
        rx.await.map_err(|_| "room actor dropped".to_string())?
    }

    pub async fn telemetry(&self) -> Option<RoomTelemetry> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(RoomCmd::Telemetry { reply }).await.ok()?;
        rx.await.ok()
    }

    pub async fn compact_and_flush(&self) {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(RoomCmd::CompactAndFlush { reply })
            .await
            .is_ok()
        {
            let _ = rx.await;
        }
    }
}

/// Global registry managing all active rooms, connection IDs, and SQLite persistence.
pub struct RoomRegistry {
    rooms: Arc<RwLock<HashMap<String, RoomHandle>>>,
    storage: StorageHandle,
    compaction_threshold: usize,
    next_conn_id: AtomicU64,
    connected_peers: AtomicUsize,
    started_at: Instant,
}

impl RoomRegistry {
    #[must_use]
    pub fn new(storage: StorageHandle, compaction_threshold: usize) -> Arc<Self> {
        Arc::new(Self {
            rooms: Arc::new(RwLock::new(HashMap::new())),
            storage,
            compaction_threshold: compaction_threshold.max(1),
            next_conn_id: AtomicU64::new(1),
            connected_peers: AtomicUsize::new(0),
            started_at: Instant::now(),
        })
    }

    pub fn next_conn_id(&self) -> u64 {
        self.next_conn_id.fetch_add(1, Ordering::Relaxed)
    }

    pub fn inc_peers(&self) {
        self.connected_peers.fetch_add(1, Ordering::Relaxed);
    }

    pub fn dec_peers(&self) {
        self.connected_peers.fetch_sub(1, Ordering::Relaxed);
    }

    #[must_use]
    pub fn connected_peers(&self) -> usize {
        self.connected_peers.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    pub async fn active_rooms_count(&self) -> usize {
        self.rooms.read().await.len()
    }

    /// Returns an existing active `RoomHandle`, or rehydrates the room from SQLite WAL.
    pub async fn get_or_open_room(self: &Arc<Self>, room_id: &str) -> Result<RoomHandle, StorageError> {
        {
            let guard = self.rooms.read().await;
            if let Some(handle) = guard.get(room_id) {
                return Ok(handle.clone());
            }
        }

        let loaded = self.storage.load_room(room_id.to_string()).await?;
        let mut guard = self.rooms.write().await;
        if let Some(handle) = guard.get(room_id) {
            return Ok(handle.clone());
        }

        let server_cid = ClientId::new(0x5E4B_0000_0000_0001)
            .unwrap_or(ClientId(std::num::NonZeroU64::MIN));
        let mut doc = Document::new(server_cid);
        if let Some(snap_bytes) = &loaded.snapshot_blob
            && let Err(err) = apply_wire_frame(&mut doc, snap_bytes)
        {
            warn!(room_id, %err, "failed to apply persisted snapshot blob");
        }
        let mut max_wal_seq = loaded.snapshot_wal_seq;
        for (seq, delta) in &loaded.wal_deltas {
            if let Err(err) = apply_wire_frame(&mut doc, delta) {
                warn!(room_id, seq, %err, "failed to apply persisted WAL delta");
            }
            if *seq > max_wal_seq {
                max_wal_seq = *seq;
            }
        }

        let (tx, rx) = mpsc::channel(512);
        let handle = RoomHandle { tx };
        guard.insert(room_id.to_string(), handle.clone());

        let actor = RoomActor {
            room_id: room_id.to_string(),
            doc,
            storage: self.storage.clone(),
            registry: Arc::clone(self),
            compaction_threshold: self.compaction_threshold,
            wal_seq: max_wal_seq,
            uncompacted_ops: loaded.wal_deltas.len(),
            total_ops: loaded.total_ops,
            active_peers: 0,
            awareness: HashMap::new(),
            conn_to_client: HashMap::new(),
            broadcast_tx: broadcast::channel(512).0,
            last_activity: Instant::now(),
        };
        tokio::spawn(actor.run(rx));
        Ok(handle)
    }

    /// Reads telemetry for a room (loading from disk temporarily if currently idle).
    pub async fn room_telemetry(self: &Arc<Self>, room_id: &str) -> Result<RoomTelemetry, StorageError> {
        let handle = self.get_or_open_room(room_id).await?;
        handle
            .telemetry()
            .await
            .ok_or(StorageError::ChannelClosed)
    }

    /// Compacts all active rooms and flushes SQLite WAL cleanly on shutdown.
    pub async fn shutdown_flush(&self) {
        let handles: Vec<RoomHandle> = {
            let guard = self.rooms.read().await;
            guard.values().cloned().collect()
        };
        for h in handles {
            h.compact_and_flush().await;
        }
        self.storage.shutdown().await;
    }

    async fn evict_room(&self, room_id: &str) {
        let mut guard = self.rooms.write().await;
        guard.remove(room_id);
    }
}

struct RoomActor {
    room_id: String,
    doc: Document,
    storage: StorageHandle,
    registry: Arc<RoomRegistry>,
    compaction_threshold: usize,
    wal_seq: i64,
    uncompacted_ops: usize,
    total_ops: i64,
    active_peers: usize,
    awareness: HashMap<u64, PresenceEntry>,
    conn_to_client: HashMap<u64, u64>,
    broadcast_tx: broadcast::Sender<RoomBroadcast>,
    last_activity: Instant,
}

impl RoomActor {
    async fn run(mut self, mut rx: mpsc::Receiver<RoomCmd>) {
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                Some(cmd) = rx.recv() => {
                    match cmd {
                        RoomCmd::Join { reply } => {
                            self.active_peers += 1;
                            self.last_activity = Instant::now();
                            let sync_step1 = encode_sync_step1(&self.doc).unwrap_or_default();
                            let initial_awareness = self.current_awareness_frame();
                            let _ = reply.send(JoinPayload {
                                sync_step1,
                                initial_awareness,
                                rx: self.broadcast_tx.subscribe(),
                            });
                        }
                        RoomCmd::Leave { conn_id } => {
                            self.active_peers = self.active_peers.saturating_sub(1);
                            self.last_activity = Instant::now();
                            if let Some(cid) = self.conn_to_client.remove(&conn_id) {
                                self.awareness.remove(&cid);
                            }
                        }
                        RoomCmd::IngressFrame { conn_id, bytes, reply } => {
                            self.last_activity = Instant::now();
                            let res = self.process_ingress(conn_id, bytes).await;
                            let _ = reply.send(res);
                        }
                        RoomCmd::Telemetry { reply } => {
                            let tel = self.build_telemetry().await;
                            let _ = reply.send(tel);
                        }
                        RoomCmd::CompactAndFlush { reply } => {
                            self.compact_now().await;
                            let _ = reply.send(());
                            break;
                        }
                    }
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    self.awareness.retain(|_, v| v.expires_at > now);
                    if self.active_peers == 0 && self.uncompacted_ops > 0 && now.duration_since(self.last_activity) >= IDLE_COMPACT_AFTER {
                        self.compact_now().await;
                    }
                    if self.active_peers == 0 && now.duration_since(self.last_activity) >= IDLE_EVICT_AFTER {
                        if self.uncompacted_ops > 0 {
                            self.compact_now().await;
                        }
                        self.registry.evict_room(&self.room_id).await;
                        info!(room_id = %self.room_id, "evicted idle room actor");
                        break;
                    }
                }
                else => break,
            }
        }
    }

    async fn process_ingress(
        &mut self,
        conn_id: u64,
        bytes: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, String> {
        let prev_sv = self.doc.state_vector().clone();
        let prev_holdback = self.doc.holdback_len();
        let applied = apply_wire_frame(&mut self.doc, &bytes).map_err(|e| e.to_string())?;
        match applied {
            AppliedFrame::SyncStep1 { reply_frame, .. } => Ok(Some(reply_frame)),
            AppliedFrame::DeltaBatch { .. }
            | AppliedFrame::SyncStep2 { .. }
            | AppliedFrame::Snapshot { .. } => {
                let mutated =
                    self.doc.state_vector() != &prev_sv || self.doc.holdback_len() > prev_holdback;
                if !mutated {
                    return Ok(None);
                }
                self.wal_seq += 1;
                self.uncompacted_ops += 1;
                self.total_ops += 1;
                if let Err(err) = self
                    .storage
                    .append_delta(self.room_id.clone(), self.wal_seq, bytes.clone(), self.total_ops)
                    .await
                {
                    warn!(room_id = %self.room_id, %err, "failed to persist WAL delta");
                }
                let _ = self.broadcast_tx.send(RoomBroadcast {
                    sender_conn_id: conn_id,
                    frame: bytes,
                });
                if self.uncompacted_ops >= self.compaction_threshold {
                    self.compact_now().await;
                }
                Ok(None)
            }
            AppliedFrame::Awareness(upd) => {
                let expires_at = Instant::now() + AWARENESS_TTL;
                for peer in &upd.peers {
                    let raw_cid = peer.client_id.get();
                    self.conn_to_client.insert(conn_id, raw_cid);
                    self.awareness.insert(
                        raw_cid,
                        PresenceEntry {
                            awareness: peer.clone(),
                            expires_at,
                        },
                    );
                }
                let _ = self.broadcast_tx.send(RoomBroadcast {
                    sender_conn_id: conn_id,
                    frame: bytes,
                });
                Ok(None)
            }
            AppliedFrame::Heartbeat | AppliedFrame::Error(_) => Ok(None),
        }
    }

    fn current_awareness_frame(&self) -> Option<Vec<u8>> {
        if self.awareness.is_empty() {
            return None;
        }
        let peers: Vec<PeerAwareness> = self
            .awareness
            .values()
            .map(|e| e.awareness.clone())
            .collect();
        encode_awareness_frame(&AwarenessUpdate { peers }).ok()
    }

    async fn compact_now(&mut self) {
        if let Ok(snap) = encode_snapshot(&self.doc) {
            if let Err(err) = self
                .storage
                .compact_room(
                    self.room_id.clone(),
                    snap,
                    self.wal_seq,
                    self.total_ops,
                )
                .await
            {
                warn!(room_id = %self.room_id, %err, "room compaction failed");
            } else {
                self.uncompacted_ops = 0;
            }
        }
    }

    async fn build_telemetry(&self) -> RoomTelemetry {
        let disk = self
            .storage
            .room_stats(self.room_id.clone())
            .await
            .unwrap_or_default();
        let state_vector = self
            .doc
            .state_vector()
            .iter()
            .map(|(c, s)| (format!("{:#x}", c.get()), s))
            .collect();
        RoomTelemetry {
            room_id: self.room_id.clone(),
            active_peers: self.active_peers,
            wal_entries: disk.wal_entries,
            total_ops: self.total_ops.max(disk.total_ops),
            snapshot_bytes: disk.snapshot_bytes,
            wal_bytes: disk.wal_bytes,
            rle_span_count: self.doc.span_count(),
            tombstone_ratio: self.doc.tombstone_ratio(),
            state_vector,
        }
    }
}
