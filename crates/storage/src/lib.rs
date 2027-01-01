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

/// Abstraction over persistent (SQLite) and ephemeral (Private mode) storage.
pub trait StorageBackend: Send {
    fn record_history(&mut self, entry: HistoryEntry) -> Result<(), StorageError>;
    fn update_history_title(&mut self, url: &str, title: &str) -> Result<(), StorageError>;
    fn list_history(&self, limit: usize) -> Result<Vec<HistoryEntry>, StorageError>;
    fn clear_history(&mut self) -> Result<(), StorageError>;

    fn add_bookmark(&mut self, bookmark: Bookmark) -> Result<(), StorageError>;
    fn remove_bookmark(&mut self, url: &str) -> Result<(), StorageError>;
    fn list_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError>;

    fn load_settings(&self) -> Result<Settings, StorageError>;
    fn save_settings(&mut self, settings: &Settings) -> Result<(), StorageError>;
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
}

/// Ephemeral in-memory backend that never writes to disk.
#[derive(Debug, Default)]
pub struct InMemoryStorage {
    history: Vec<HistoryEntry>,
    bookmarks: Vec<Bookmark>,
    settings: Settings,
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

    fn load_settings(&self) -> Result<Settings, StorageError> {
        Ok(self.settings.clone())
    }

    fn save_settings(&mut self, settings: &Settings) -> Result<(), StorageError> {
        self.settings = settings.clone();
        Ok(())
    }
}

/// Asynchronous response sent back by [`StorageWorker`] to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageResponse {
    History(Vec<HistoryEntry>),
    Bookmarks(Vec<Bookmark>),
}

enum StorageCommand {
    RecordHistory(HistoryEntry),
    UpdateHistoryTitle { url: String, title: String },
    ListHistory { limit: usize },
    ClearHistory,
    AddBookmark(Bookmark),
    RemoveBookmark(String),
    ListBookmarks,
    SaveSettings(Settings),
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
                        StorageCommand::SaveSettings(settings) => backend.save_settings(&settings),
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

    pub fn save_settings(&self, settings: Settings) {
        let _ = self.tx.send(StorageCommand::SaveSettings(settings));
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
        worker.request_history(10);
        worker.request_bookmarks();

        let mut got_history = false;
        let mut got_bookmarks = false;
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
                }
            }
            if got_history && got_bookmarks {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(got_history);
        assert!(got_bookmarks);

        worker.remove_bookmark("https://servo.org".to_owned());
        worker.clear_history();
        drop(worker);
    }
}
