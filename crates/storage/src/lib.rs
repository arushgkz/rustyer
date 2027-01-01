//! Persistent storage abstraction for Rustyer.
//!
//! Provides:
//! - [`StorageBackend`] trait shared by persistent and ephemeral backends
//! - [`SqliteStorage`] backed by `rusqlite` (WAL mode on disk, zero external DLLs)
//! - [`InMemoryStorage`] ephemeral backend used for Private mode (writes nothing to disk)
//! - [`StorageWorker`] non-blocking background thread wrapper so the UI thread never stalls on disk I/O

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use rusqlite::{Connection, OptionalExtension, params};
use rustyer_config::Settings;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;

/// Storage layer errors.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("storage backend error: {0}")]
    Backend(String),
}

/// A single browsing history entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visited_at_unix_ms: i64,
}

/// A saved bookmark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub created_at_unix_ms: i64,
}

/// Status of a file download persisted in storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStatus {
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

impl DownloadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::InProgress,
        }
    }
}

/// A persisted download history record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRecord {
    pub url: String,
    pub target_path: String,
    pub total_bytes: Option<u64>,
    pub received_bytes: u64,
    pub status: DownloadStatus,
    pub created_at_unix_ms: i64,
}

/// Persisted open-tab session used for session restore.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    pub tabs: Vec<String>,
    pub active_index: usize,
}

/// Abstraction over persistent (SQLite) and ephemeral (Private mode) storage.
pub trait StorageBackend: Send {
    fn record_history(&mut self, entry: HistoryEntry) -> Result<(), StorageError>;
    fn update_history_title(&mut self, url: &str, title: &str) -> Result<(), StorageError>;
    fn list_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, StorageError>;
    fn clear_history(&mut self) -> Result<(), StorageError>;

    fn add_bookmark(&mut self, bookmark: Bookmark) -> Result<(), StorageError>;
    fn remove_bookmark(&mut self, url: &str) -> Result<(), StorageError>;
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError>;

    fn upsert_download(&mut self, record: DownloadRecord) -> Result<(), StorageError>;
    fn list_downloads(&self, limit: usize) -> Result<Vec<DownloadRecord>, StorageError>;
    fn clear_completed_downloads(&mut self) -> Result<(), StorageError>;

    fn load_settings(&self) -> Result<Settings, StorageError>;
    fn save_settings(&mut self, settings: &Settings) -> Result<(), StorageError>;

    fn load_session(&self) -> Result<Option<SessionState>, StorageError>;
    fn save_session(&mut self, session: &SessionState) -> Result<(), StorageError>;
}

/// SQLite-backed storage for history, bookmarks, settings, and download records.
pub struct SqliteStorage {
    conn: Connection,
}

impl SqliteStorage {
    /// Opens (or creates) a SQLite database at `path` and ensures schema exists.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    /// Opens an in-memory SQLite database (useful for tests or ephemeral sessions).
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL,
                title TEXT NOT NULL,
                visited_at_unix_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_history_visited_at
                ON history (visited_at_unix_ms DESC);

            CREATE TABLE IF NOT EXISTS bookmarks (
                url TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                created_at_unix_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS downloads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL,
                target_path TEXT NOT NULL,
                total_bytes INTEGER,
                received_bytes INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                created_at_unix_ms INTEGER NOT NULL
            );",
        )?;
        Ok(())
    }
}

impl StorageBackend for SqliteStorage {
    fn record_history(&mut self, entry: HistoryEntry) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO history (url, title, visited_at_unix_ms) VALUES (?1, ?2, ?3)",
            params![entry.url, entry.title, entry.visited_at_unix_ms],
        )?;
        Ok(())
    }

    fn update_history_title(&mut self, url: &str, title: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE history SET title = ?1
             WHERE id = (
                 SELECT id FROM history WHERE url = ?2 ORDER BY id DESC LIMIT 1
             )",
            params![title, url],
        )?;
        Ok(())
    }

    fn list_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT url, title, visited_at_unix_ms
             FROM history
             ORDER BY visited_at_unix_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(HistoryEntry {
                url: row.get(0)?,
                title: row.get(1)?,
                visited_at_unix_ms: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    fn clear_history(&mut self) -> Result<(), StorageError> {
        self.conn.execute("DELETE FROM history", [])?;
        Ok(())
    }

    fn add_bookmark(&mut self, bookmark: Bookmark) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO bookmarks (url, title, created_at_unix_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(url) DO UPDATE SET
                title = excluded.title,
                created_at_unix_ms = excluded.created_at_unix_ms",
            params![bookmark.url, bookmark.title, bookmark.created_at_unix_ms],
        )?;
        Ok(())
    }

    fn remove_bookmark(&mut self, url: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM bookmarks WHERE url = ?1", params![url])?;
        Ok(())
    }

    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT url, title, created_at_unix_ms
             FROM bookmarks
             ORDER BY created_at_unix_ms DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Bookmark {
                url: row.get(0)?,
                title: row.get(1)?,
                created_at_unix_ms: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    fn upsert_download(&mut self, record: DownloadRecord) -> Result<(), StorageError> {
        let updated = self.conn.execute(
            "UPDATE downloads
             SET total_bytes = ?1, received_bytes = ?2, status = ?3
             WHERE url = ?4 AND target_path = ?5",
            params![
                record.total_bytes.map(|b| b as i64),
                record.received_bytes as i64,
                record.status.as_str(),
                record.url,
                record.target_path,
            ],
        )?;
        if updated == 0 {
            self.conn.execute(
                "INSERT INTO downloads (url, target_path, total_bytes, received_bytes, status, created_at_unix_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    record.url,
                    record.target_path,
                    record.total_bytes.map(|b| b as i64),
                    record.received_bytes as i64,
                    record.status.as_str(),
                    record.created_at_unix_ms,
                ],
            )?;
        }
        Ok(())
    }

    fn list_downloads(&self, limit: usize) -> Result<Vec<DownloadRecord>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT url, target_path, total_bytes, received_bytes, status, created_at_unix_ms
             FROM downloads
             ORDER BY created_at_unix_ms DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            let total: Option<i64> = row.get(2)?;
            let received: i64 = row.get(3)?;
            let status_raw: String = row.get(4)?;
            Ok(DownloadRecord {
                url: row.get(0)?,
                target_path: row.get(1)?,
                total_bytes: total.and_then(|v| u64::try_from(v).ok()),
                received_bytes: u64::try_from(received).unwrap_or(0),
                status: DownloadStatus::parse(&status_raw),
                created_at_unix_ms: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    fn clear_completed_downloads(&mut self) -> Result<(), StorageError> {
        self.conn.execute(
            "DELETE FROM downloads WHERE status != ?1",
            params![DownloadStatus::InProgress.as_str()],
        )?;
        Ok(())
    }

    fn load_settings(&self) -> Result<Settings, StorageError> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = 'app'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => Ok(serde_json::from_str(&json)?),
            None => Ok(Settings::default()),
        }
    }

    fn save_settings(&mut self, settings: &Settings) -> Result<(), StorageError> {
        let json = serde_json::to_string(settings)?;
        self.conn.execute(
            "INSERT INTO settings (key, value_json)
             VALUES ('app', ?1)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![json],
        )?;
        Ok(())
    }

    fn load_session(&self) -> Result<Option<SessionState>, StorageError> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = 'session'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => Ok(Some(serde_json::from_str(&json)?)),
            None => Ok(None),
        }
    }

    fn save_session(&mut self, session: &SessionState) -> Result<(), StorageError> {
        let json = serde_json::to_string(session)?;
        self.conn.execute(
            "INSERT INTO settings (key, value_json)
             VALUES ('session', ?1)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![json],
        )?;
        Ok(())
    }
}

/// Ephemeral in-memory backend that never writes to disk.
#[derive(Debug, Default)]
pub struct InMemoryStorage {
    history: Vec<HistoryEntry>,
    bookmarks: Vec<Bookmark>,
    downloads: Vec<DownloadRecord>,
    settings: Settings,
    session: Option<SessionState>,
}

impl InMemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }
}

impl StorageBackend for InMemoryStorage {
    fn record_history(&mut self, entry: HistoryEntry) -> Result<(), StorageError> {
        self.history.push(entry);
        Ok(())
    }

    fn update_history_title(&mut self, url: &str, title: &str) -> Result<(), StorageError> {
        if let Some(entry) = self.history.iter_mut().rev().find(|e| e.url == url) {
            entry.title = title.to_owned();
        }
        Ok(())
    }

    fn list_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, StorageError> {
        Ok(self.history.iter().rev().take(limit).cloned().collect())
    }

    fn clear_history(&mut self) -> Result<(), StorageError> {
        self.history.clear();
        Ok(())
    }

    fn add_bookmark(&mut self, bookmark: Bookmark) -> Result<(), StorageError> {
        self.bookmarks.retain(|b| b.url != bookmark.url);
        self.bookmarks.push(bookmark);
        Ok(())
    }

    fn remove_bookmark(&mut self, url: &str) -> Result<(), StorageError> {
        self.bookmarks.retain(|b| b.url != url);
        Ok(())
    }

    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError> {
        Ok(self.bookmarks.clone())
    }

    fn upsert_download(&mut self, record: DownloadRecord) -> Result<(), StorageError> {
        if let Some(existing) = self
            .downloads
            .iter_mut()
            .find(|d| d.url == record.url && d.target_path == record.target_path)
        {
            existing.total_bytes = record.total_bytes;
            existing.received_bytes = record.received_bytes;
            existing.status = record.status;
        } else {
            self.downloads.push(record);
        }
        Ok(())
    }

    fn list_downloads(&self, limit: usize) -> Result<Vec<DownloadRecord>, StorageError> {
        Ok(self.downloads.iter().rev().take(limit).cloned().collect())
    }

    fn clear_completed_downloads(&mut self) -> Result<(), StorageError> {
        self.downloads
            .retain(|d| d.status == DownloadStatus::InProgress);
        Ok(())
    }

    fn load_settings(&self) -> Result<Settings, StorageError> {
        Ok(self.settings.clone())
    }

    fn save_settings(&mut self, settings: &Settings) -> Result<(), StorageError> {
        self.settings = settings.clone();
        Ok(())
    }

    fn load_session(&self) -> Result<Option<SessionState>, StorageError> {
        Ok(self.session.clone())
    }

    fn save_session(&mut self, session: &SessionState) -> Result<(), StorageError> {
        self.session = Some(session.clone());
        Ok(())
    }
}

/// Asynchronous response sent back by [`StorageWorker`] to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageResponse {
    History(Vec<HistoryEntry>),
    Bookmarks(Vec<Bookmark>),
    Downloads(Vec<DownloadRecord>),
}

enum StorageCommand {
    RecordHistory(HistoryEntry),
    UpdateHistoryTitle { url: String, title: String },
    ListHistory { limit: usize },
    ClearHistory,
    AddBookmark(Bookmark),
    RemoveBookmark(String),
    ListBookmarks,
    UpsertDownload(DownloadRecord),
    ListDownloads { limit: usize },
    ClearCompletedDownloads,
    SaveSettings(Settings),
    SaveSession(SessionState),
    Shutdown,
}

/// Non-blocking handle to a background thread owning a [`StorageBackend`].
pub struct StorageWorker {
    tx: Sender<StorageCommand>,
    rx: Receiver<StorageResponse>,
    join: Option<JoinHandle<()>>,
}

impl StorageWorker {
    /// Spawns a dedicated storage thread owning `backend`.
    pub fn spawn<B: StorageBackend + 'static>(mut backend: B) -> Self {
        let (tx, cmd_rx) = mpsc::channel::<StorageCommand>();
        let (resp_tx, rx) = mpsc::channel::<StorageResponse>();
        let join = thread::Builder::new()
            .name("rustyer-storage".to_owned())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    let result = match cmd {
                        StorageCommand::RecordHistory(entry) => backend.record_history(entry),
                        StorageCommand::UpdateHistoryTitle { url, title } => {
                            backend.update_history_title(&url, &title)
                        }
                        StorageCommand::ListHistory { limit } => {
                            backend.list_history(limit).map(|entries| {
                                let _ = resp_tx.send(StorageResponse::History(entries));
                            })
                        }
                        StorageCommand::ClearHistory => backend.clear_history(),
                        StorageCommand::AddBookmark(bookmark) => backend.add_bookmark(bookmark),
                        StorageCommand::RemoveBookmark(url) => backend.remove_bookmark(&url),
                        StorageCommand::ListBookmarks => {
                            backend.list_bookmarks().map(|bookmarks| {
                                let _ = resp_tx.send(StorageResponse::Bookmarks(bookmarks));
                            })
                        }
                        StorageCommand::UpsertDownload(record) => backend.upsert_download(record),
                        StorageCommand::ListDownloads { limit } => {
                            backend.list_downloads(limit).map(|downloads| {
                                let _ = resp_tx.send(StorageResponse::Downloads(downloads));
                            })
                        }
                        StorageCommand::ClearCompletedDownloads => {
                            backend.clear_completed_downloads()
                        }
                        StorageCommand::SaveSettings(settings) => backend.save_settings(&settings),
                        StorageCommand::SaveSession(session) => backend.save_session(&session),
                        StorageCommand::Shutdown => break,
                    };
                    if let Err(err) = result {
                        warn!(?err, "Storage command failed");
                    }
                }
            })
            .expect("failed to spawn rustyer-storage thread");
        Self {
            tx,
            rx,
            join: Some(join),
        }
    }

    pub fn record_history(&self, entry: HistoryEntry) {
        let _ = self.tx.send(StorageCommand::RecordHistory(entry));
    }

    pub fn update_history_title(&self, url: String, title: String) {
        let _ = self
            .tx
            .send(StorageCommand::UpdateHistoryTitle { url, title });
    }

    pub fn request_history(&self, limit: usize) {
        let _ = self.tx.send(StorageCommand::ListHistory { limit });
    }

    pub fn clear_history(&self) {
        let _ = self.tx.send(StorageCommand::ClearHistory);
    }

    pub fn add_bookmark(&self, bookmark: Bookmark) {
        let _ = self.tx.send(StorageCommand::AddBookmark(bookmark));
    }

    pub fn remove_bookmark(&self, url: String) {
        let _ = self.tx.send(StorageCommand::RemoveBookmark(url));
    }

    pub fn request_bookmarks(&self) {
        let _ = self.tx.send(StorageCommand::ListBookmarks);
    }

    pub fn upsert_download(&self, record: DownloadRecord) {
        let _ = self.tx.send(StorageCommand::UpsertDownload(record));
    }

    pub fn request_downloads(&self, limit: usize) {
        let _ = self.tx.send(StorageCommand::ListDownloads { limit });
    }

    pub fn clear_completed_downloads(&self) {
        let _ = self.tx.send(StorageCommand::ClearCompletedDownloads);
    }

    pub fn save_settings(&self, settings: Settings) {
        let _ = self.tx.send(StorageCommand::SaveSettings(settings));
    }

    pub fn save_session(&self, session: SessionState) {
        let _ = self.tx.send(StorageCommand::SaveSession(session));
    }

    /// Drains all completed storage responses without blocking the UI thread.
    pub fn poll_responses(&self) -> Vec<StorageResponse> {
        let mut out = Vec::new();
        while let Ok(resp) = self.rx.try_recv() {
            out.push(resp);
        }
        out
    }
}

impl Drop for StorageWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(StorageCommand::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_history_and_bookmarks_roundtrip() {
        let mut store = InMemoryStorage::new();
        store
            .record_history(HistoryEntry {
                url: "https://example.com".to_owned(),
                title: "Example".to_owned(),
                visited_at_unix_ms: 100,
            })
            .unwrap();
        assert_eq!(store.list_history(10).unwrap().len(), 1);
        store.clear_history().unwrap();
        assert!(store.list_history(10).unwrap().is_empty());

        store
            .add_bookmark(Bookmark {
                url: "https://servo.org".to_owned(),
                title: "Servo".to_owned(),
                created_at_unix_ms: 200,
            })
            .unwrap();
        assert_eq!(store.list_bookmarks().unwrap().len(), 1);
        store.remove_bookmark("https://servo.org").unwrap();
        assert!(store.list_bookmarks().unwrap().is_empty());
    }

    #[test]
    fn sqlite_history_ordering_and_clear() {
        let mut store = SqliteStorage::open_in_memory().unwrap();
        store
            .record_history(HistoryEntry {
                url: "https://first.example".to_owned(),
                title: "First".to_owned(),
                visited_at_unix_ms: 10,
            })
            .unwrap();
        store
            .record_history(HistoryEntry {
                url: "https://second.example".to_owned(),
                title: "Second".to_owned(),
                visited_at_unix_ms: 20,
            })
            .unwrap();

        let entries = store.list_history(10).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].url, "https://second.example");
        assert_eq!(entries[1].url, "https://first.example");

        store.clear_history().unwrap();
        assert!(store.list_history(10).unwrap().is_empty());
    }

    #[test]
    fn sqlite_bookmarks_upsert_and_remove() {
        let mut store = SqliteStorage::open_in_memory().unwrap();
        store
            .add_bookmark(Bookmark {
                url: "https://servo.org".to_owned(),
                title: "Old".to_owned(),
                created_at_unix_ms: 100,
            })
            .unwrap();
        store
            .add_bookmark(Bookmark {
                url: "https://servo.org".to_owned(),
                title: "Servo".to_owned(),
                created_at_unix_ms: 200,
            })
            .unwrap();

        let bookmarks = store.list_bookmarks().unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].title, "Servo");

        store.remove_bookmark("https://servo.org").unwrap();
        assert!(store.list_bookmarks().unwrap().is_empty());
    }

    #[test]
    fn sqlite_settings_default_and_roundtrip() {
        let mut store = SqliteStorage::open_in_memory().unwrap();
        assert_eq!(store.load_settings().unwrap(), Settings::default());

        let updated = Settings {
            adblock_enabled: false,
            homepage: "https://servo.org".to_owned(),
            ..Default::default()
        };
        store.save_settings(&updated).unwrap();

        assert_eq!(store.load_settings().unwrap(), updated);
    }

    #[test]
    fn sqlite_history_title_update() {
        let mut store = SqliteStorage::open_in_memory().unwrap();
        store
            .record_history(HistoryEntry {
                url: "https://example.com".to_owned(),
                title: String::new(),
                visited_at_unix_ms: 100,
            })
            .unwrap();
        store
            .update_history_title("https://example.com", "Example Domain")
            .unwrap();
        let entries = store.list_history(10).unwrap();
        assert_eq!(entries[0].title, "Example Domain");
    }

    #[test]
    fn worker_processes_commands_off_thread() {
        let store = InMemoryStorage::new();
        let worker = StorageWorker::spawn(store);
        worker.record_history(HistoryEntry {
            url: "https://example.com".to_owned(),
            title: String::new(),
            visited_at_unix_ms: 1,
        });
        worker.update_history_title("https://example.com".to_owned(), "Example".to_owned());
        worker.add_bookmark(Bookmark {
            url: "https://servo.org".to_owned(),
            title: "Servo".to_owned(),
            created_at_unix_ms: 2,
        });
        worker.upsert_download(DownloadRecord {
            url: "https://example.com/file.zip".to_owned(),
            target_path: "/tmp/file.zip".to_owned(),
            total_bytes: Some(1024),
            received_bytes: 512,
            status: DownloadStatus::InProgress,
            created_at_unix_ms: 3,
        });
        worker.request_history(10);
        worker.request_bookmarks();
        worker.request_downloads(10);

        let mut got_history = false;
        let mut got_bookmarks = false;
        let mut got_downloads = false;
        for _ in 0..50 {
            for resp in worker.poll_responses() {
                match resp {
                    StorageResponse::History(items) => {
                        assert_eq!(items.len(), 1);
                        assert_eq!(items[0].title, "Example");
                        got_history = true;
                    }
                    StorageResponse::Bookmarks(items) => {
                        assert_eq!(items.len(), 1);
                        assert_eq!(items[0].url, "https://servo.org");
                        got_bookmarks = true;
                    }
                    StorageResponse::Downloads(items) => {
                        assert_eq!(items.len(), 1);
                        assert_eq!(items[0].received_bytes, 512);
                        got_downloads = true;
                    }
                }
            }
            if got_history && got_bookmarks && got_downloads {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(got_history);
        assert!(got_bookmarks);
        assert!(got_downloads);

        worker.remove_bookmark("https://servo.org".to_owned());
        worker.clear_history();
        drop(worker);
    }

    #[test]
    fn sqlite_downloads_upsert_and_clear() {
        let mut store = SqliteStorage::open_in_memory().unwrap();
        store
            .upsert_download(DownloadRecord {
                url: "https://example.com/a.tar".to_owned(),
                target_path: "/tmp/a.tar".to_owned(),
                total_bytes: Some(100),
                received_bytes: 50,
                status: DownloadStatus::InProgress,
                created_at_unix_ms: 10,
            })
            .unwrap();
        store
            .upsert_download(DownloadRecord {
                url: "https://example.com/a.tar".to_owned(),
                target_path: "/tmp/a.tar".to_owned(),
                total_bytes: Some(100),
                received_bytes: 100,
                status: DownloadStatus::Completed,
                created_at_unix_ms: 10,
            })
            .unwrap();

        let rows = store.list_downloads(10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, DownloadStatus::Completed);
        assert_eq!(rows[0].received_bytes, 100);

        store.clear_completed_downloads().unwrap();
        assert!(store.list_downloads(10).unwrap().is_empty());
    }

    #[test]
    fn sqlite_session_roundtrip() {
        let mut store = SqliteStorage::open_in_memory().unwrap();
        assert_eq!(store.load_session().unwrap(), None);

        let session = SessionState {
            tabs: vec![
                "https://example.com/".to_owned(),
                "https://servo.org/".to_owned(),
            ],
            active_index: 1,
        };
        store.save_session(&session).unwrap();
        assert_eq!(store.load_session().unwrap(), Some(session));
    }
}
