use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("storage worker channel closed")]
    ChannelClosed,
}

#[derive(Clone, Debug)]
pub struct LoadedRoomData {
    pub snapshot_blob: Option<Vec<u8>>,
    pub snapshot_wal_seq: i64,
    pub total_ops: i64,
    pub wal_deltas: Vec<(i64, Vec<u8>)>,
}

#[derive(Clone, Debug, Default)]
pub struct RoomDiskStats {
    pub snapshot_bytes: usize,
    pub wal_entries: usize,
    pub wal_bytes: usize,
    pub total_ops: i64,
}

enum StorageCmd {
    LoadRoom {
        room_id: String,
        reply: oneshot::Sender<Result<LoadedRoomData, StorageError>>,
    },
    AppendDelta {
        room_id: String,
        wal_seq: i64,
        delta_blob: Vec<u8>,
        total_ops: i64,
        reply: oneshot::Sender<Result<(), StorageError>>,
    },
    CompactRoom {
        room_id: String,
        snapshot_blob: Vec<u8>,
        watermark_wal_seq: i64,
        total_ops: i64,
        reply: oneshot::Sender<Result<(), StorageError>>,
    },
    RoomStats {
        room_id: String,
        reply: oneshot::Sender<Result<RoomDiskStats, StorageError>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// Async handle to a dedicated blocking SQLite WAL persistence thread.
#[derive(Clone)]
pub struct StorageHandle {
    tx: mpsc::UnboundedSender<StorageCmd>,
}

impl StorageHandle {
    /// Opens or creates the SQLite WAL database at `db_path` (or `":memory:"`).
    pub fn open(db_path: &Path) -> Result<Self, StorageError> {
        let conn = if db_path == Path::new(":memory:") {
            Connection::open_in_memory()?
        } else {
            if let Some(parent) = db_path.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            Connection::open(db_path)?
        };

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            CREATE TABLE IF NOT EXISTS rooms (
                room_id TEXT PRIMARY KEY,
                snapshot_blob BLOB NOT NULL,
                snapshot_wal_seq INTEGER NOT NULL,
                total_ops INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS room_wal_deltas (
                room_id TEXT NOT NULL,
                wal_seq INTEGER NOT NULL,
                delta_blob BLOB NOT NULL,
                PRIMARY KEY (room_id, wal_seq)
            ) WITHOUT ROWID;
            ",
        )?;

        let (tx, mut rx) = mpsc::unbounded_channel::<StorageCmd>();
        std::thread::Builder::new()
            .name("sqlite-wal-worker".into())
            .spawn(move || {
                while let Some(cmd) = rx.blocking_recv() {
                    match cmd {
                        StorageCmd::LoadRoom { room_id, reply } => {
                            let _ = reply.send(db_load_room(&conn, &room_id));
                        }
                        StorageCmd::AppendDelta {
                            room_id,
                            wal_seq,
                            delta_blob,
                            total_ops,
                            reply,
                        } => {
                            let _ = reply.send(db_append_delta(
                                &conn,
                                &room_id,
                                wal_seq,
                                &delta_blob,
                                total_ops,
                            ));
                        }
                        StorageCmd::CompactRoom {
                            room_id,
                            snapshot_blob,
                            watermark_wal_seq,
                            total_ops,
                            reply,
                        } => {
                            let _ = reply.send(db_compact_room(
                                &conn,
                                &room_id,
                                &snapshot_blob,
                                watermark_wal_seq,
                                total_ops,
                            ));
                        }
                        StorageCmd::RoomStats { room_id, reply } => {
                            let _ = reply.send(db_room_stats(&conn, &room_id));
                        }
                        StorageCmd::Shutdown { reply } => {
                            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                            let _ = reply.send(());
                            break;
                        }
                    }
                }
            })
            .map_err(|_| StorageError::ChannelClosed)?;

        Ok(Self { tx })
    }

    pub async fn load_room(&self, room_id: String) -> Result<LoadedRoomData, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(StorageCmd::LoadRoom { room_id, reply })
            .map_err(|_| StorageError::ChannelClosed)?;
        rx.await.map_err(|_| StorageError::ChannelClosed)?
    }

    pub async fn append_delta(
        &self,
        room_id: String,
        wal_seq: i64,
        delta_blob: Vec<u8>,
        total_ops: i64,
    ) -> Result<(), StorageError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(StorageCmd::AppendDelta {
                room_id,
                wal_seq,
                delta_blob,
                total_ops,
                reply,
            })
            .map_err(|_| StorageError::ChannelClosed)?;
        rx.await.map_err(|_| StorageError::ChannelClosed)?
    }

    pub async fn compact_room(
        &self,
        room_id: String,
        snapshot_blob: Vec<u8>,
        watermark_wal_seq: i64,
        total_ops: i64,
    ) -> Result<(), StorageError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(StorageCmd::CompactRoom {
                room_id,
                snapshot_blob,
                watermark_wal_seq,
                total_ops,
                reply,
            })
            .map_err(|_| StorageError::ChannelClosed)?;
        rx.await.map_err(|_| StorageError::ChannelClosed)?
    }

    pub async fn room_stats(&self, room_id: String) -> Result<RoomDiskStats, StorageError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(StorageCmd::RoomStats { room_id, reply })
            .map_err(|_| StorageError::ChannelClosed)?;
        rx.await.map_err(|_| StorageError::ChannelClosed)?
    }

    pub async fn shutdown(&self) {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(StorageCmd::Shutdown { reply }).is_ok() {
            let _ = rx.await;
        }
    }
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis()),
    )
    .unwrap_or(i64::MAX)
}

fn db_load_room(conn: &Connection, room_id: &str) -> Result<LoadedRoomData, StorageError> {
    let row: Option<(Vec<u8>, i64, i64)> = conn
        .query_row(
            "SELECT snapshot_blob, snapshot_wal_seq, total_ops FROM rooms WHERE room_id = ?1",
            params![room_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;

    let (snapshot_blob, snapshot_wal_seq, total_ops) = match row {
        Some((blob, seq, ops)) => (if blob.is_empty() { None } else { Some(blob) }, seq, ops),
        None => (None, 0, 0),
    };

    let mut stmt = conn.prepare(
        "SELECT wal_seq, delta_blob FROM room_wal_deltas WHERE room_id = ?1 AND wal_seq > ?2 ORDER BY wal_seq ASC",
    )?;
    let mut rows = stmt.query(params![room_id, snapshot_wal_seq])?;
    let mut wal_deltas = Vec::new();
    while let Some(r) = rows.next()? {
        wal_deltas.push((r.get(0)?, r.get(1)?));
    }

    Ok(LoadedRoomData {
        snapshot_blob,
        snapshot_wal_seq,
        total_ops,
        wal_deltas,
    })
}

fn db_append_delta(
    conn: &Connection,
    room_id: &str,
    wal_seq: i64,
    delta_blob: &[u8],
    total_ops: i64,
) -> Result<(), StorageError> {
    let ts = now_ms();
    conn.execute("BEGIN IMMEDIATE", [])?;
    let res = (|| -> Result<(), rusqlite::Error> {
        conn.execute(
            "INSERT INTO rooms (room_id, snapshot_blob, snapshot_wal_seq, total_ops, updated_at_ms)
             VALUES (?1, X'', 0, ?2, ?3)
             ON CONFLICT(room_id) DO UPDATE SET total_ops = excluded.total_ops, updated_at_ms = excluded.updated_at_ms",
            params![room_id, total_ops, ts],
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO room_wal_deltas (room_id, wal_seq, delta_blob) VALUES (?1, ?2, ?3)",
            params![room_id, wal_seq, delta_blob],
        )?;
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute("COMMIT", [])?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(StorageError::Sqlite(e))
        }
    }
}

fn db_compact_room(
    conn: &Connection,
    room_id: &str,
    snapshot_blob: &[u8],
    watermark_wal_seq: i64,
    total_ops: i64,
) -> Result<(), StorageError> {
    let ts = now_ms();
    conn.execute("BEGIN IMMEDIATE", [])?;
    let res = (|| -> Result<(), rusqlite::Error> {
        conn.execute(
            "INSERT INTO rooms (room_id, snapshot_blob, snapshot_wal_seq, total_ops, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(room_id) DO UPDATE SET
                snapshot_blob = excluded.snapshot_blob,
                snapshot_wal_seq = excluded.snapshot_wal_seq,
                total_ops = excluded.total_ops,
                updated_at_ms = excluded.updated_at_ms",
            params![room_id, snapshot_blob, watermark_wal_seq, total_ops, ts],
        )?;
        conn.execute(
            "DELETE FROM room_wal_deltas WHERE room_id = ?1 AND wal_seq <= ?2",
            params![room_id, watermark_wal_seq],
        )?;
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute("COMMIT", [])?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute("ROLLBACK", []);
            Err(StorageError::Sqlite(e))
        }
    }
}

fn db_room_stats(conn: &Connection, room_id: &str) -> Result<RoomDiskStats, StorageError> {
    let room_row: Option<(usize, i64)> = conn
        .query_row(
            "SELECT LENGTH(snapshot_blob), total_ops FROM rooms WHERE room_id = ?1",
            params![room_id],
            |r| Ok((usize::try_from(r.get::<_, i64>(0)?.max(0)).unwrap_or(0), r.get(1)?)),
        )
        .optional()?;
    let (snapshot_bytes, total_ops) = room_row.unwrap_or((0, 0));

    let (wal_entries, wal_bytes): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(LENGTH(delta_blob)), 0) FROM room_wal_deltas WHERE room_id = ?1",
        params![room_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    Ok(RoomDiskStats {
        snapshot_bytes,
        wal_entries: usize::try_from(wal_entries.max(0)).unwrap_or(0),
        wal_bytes: usize::try_from(wal_bytes.max(0)).unwrap_or(0),
        total_ops,
    })
}
