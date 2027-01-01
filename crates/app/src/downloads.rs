//! Background HTTP(S) download manager for Rustyer.
//!
//! Runs each download on a dedicated thread using `ureq` (verified `rustls` TLS),
//! streams chunks directly to disk without loading whole files into RAM, and
//! reports progress back to the UI thread over a non-blocking `mpsc` channel.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustyer_storage::{DownloadRecord, DownloadStatus};
use tracing::{info, warn};
use url::Url;

const CHUNK_SIZE: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);

/// Progress or completion event emitted by a background download thread.
#[derive(Debug, Clone)]
pub struct DownloadEvent {
    pub record: DownloadRecord,
    pub error: Option<String>,
}

/// Manages active background downloads and polls updates without blocking the UI thread.
pub struct DownloadManager {
    tx: Sender<DownloadEvent>,
    rx: Receiver<DownloadEvent>,
    cancel_flags: HashMap<String, Arc<AtomicBool>>,
    download_dir: PathBuf,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
}

impl DownloadManager {
    pub fn new(download_dir: PathBuf, wake_ui: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            cancel_flags: HashMap::new(),
            download_dir,
            wake_ui,
        }
    }

    /// Starts downloading `url` into the configured downloads directory.
    /// Returns the initial [`DownloadRecord`] if the URL scheme is supported.
    pub fn start(&mut self, url: &Url) -> Result<DownloadRecord, String> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!("Unsupported download scheme: {}", url.scheme()));
        }
        fs::create_dir_all(&self.download_dir)
            .map_err(|e| format!("Could not create downloads folder: {e}"))?;

        let raw_name = url
            .path_segments()
            .and_then(|mut s| s.next_back())
            .filter(|s| !s.is_empty())
            .unwrap_or("download");
        let file_name = sanitize_filename(raw_name);
        let target_path = unique_path(&self.download_dir, &file_name);
        let target_str = target_path.to_string_lossy().into_owned();
        let created_at_unix_ms = now_unix_ms();

        let record = DownloadRecord {
            url: url.to_string(),
            target_path: target_str.clone(),
            total_bytes: None,
            received_bytes: 0,
            status: DownloadStatus::InProgress,
            created_at_unix_ms,
        };

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flags.insert(target_str.clone(), cancel.clone());

        let tx = self.tx.clone();
        let wake_ui = self.wake_ui.clone();
        let url_owned = url.to_string();
        let initial_record = record.clone();

        thread::Builder::new()
            .name("rustyer-download".to_owned())
            .spawn(move || {
                run_download(url_owned, target_path, initial_record, cancel, tx, wake_ui);
            })
            .map_err(|e| format!("Failed to spawn download thread: {e}"))?;

        Ok(record)
    }

    /// Requests cancellation of an in-progress download identified by `target_path`.
    pub fn cancel(&mut self, target_path: &str) {
        if let Some(flag) = self.cancel_flags.get(target_path) {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Drains all pending download progress/completion events.
    pub fn poll_events(&mut self) -> Vec<DownloadEvent> {
        let mut events = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            if ev.record.status != DownloadStatus::InProgress {
                self.cancel_flags.remove(&ev.record.target_path);
            }
            events.push(ev);
        }
        events
    }
}

fn run_download(
    url: String,
    target_path: PathBuf,
    mut record: DownloadRecord,
    cancel: Arc<AtomicBool>,
    tx: Sender<DownloadEvent>,
    wake_ui: Arc<dyn Fn() + Send + Sync>,
) {
    let response = match ureq::get(&url).call() {
        Ok(resp) => resp,
        Err(err) => {
            warn!(%url, ?err, "Download request failed");
            record.status = DownloadStatus::Failed;
            let _ = tx.send(DownloadEvent {
                record,
                error: Some(err.to_string()),
            });
            (wake_ui)();
            return;
        }
    };

    record.total_bytes = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let mut file = match File::create(&target_path) {
        Ok(f) => f,
        Err(err) => {
            warn!(?target_path, ?err, "Failed to create download file");
            record.status = DownloadStatus::Failed;
            let _ = tx.send(DownloadEvent {
                record,
                error: Some(err.to_string()),
            });
            (wake_ui)();
            return;
        }
    };

    let mut reader = response.into_body().into_reader();
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut last_notify = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            record.status = DownloadStatus::Cancelled;
            drop(file);
            let _ = fs::remove_file(&target_path);
            let _ = tx.send(DownloadEvent {
                record,
                error: None,
            });
            (wake_ui)();
            return;
        }

        match reader.read(&mut buf) {
            Ok(0) => {
                if let Err(err) = file.flush() {
                    record.status = DownloadStatus::Failed;
                    let _ = tx.send(DownloadEvent {
                        record,
                        error: Some(err.to_string()),
                    });
                } else {
                    record.status = DownloadStatus::Completed;
                    info!(path = %record.target_path, bytes = record.received_bytes, "Download completed");
                    let _ = tx.send(DownloadEvent {
                        record,
                        error: None,
                    });
                }
                (wake_ui)();
                return;
            }
            Ok(n) => {
                if let Err(err) = file.write_all(&buf[..n]) {
                    record.status = DownloadStatus::Failed;
                    let _ = tx.send(DownloadEvent {
                        record,
                        error: Some(err.to_string()),
                    });
                    (wake_ui)();
                    return;
                }
                record.received_bytes += n as u64;
                if last_notify.elapsed() >= PROGRESS_INTERVAL {
                    let _ = tx.send(DownloadEvent {
                        record: record.clone(),
                        error: None,
                    });
                    (wake_ui)();
                    last_notify = Instant::now();
                }
            }
            Err(err) => {
                record.status = DownloadStatus::Failed;
                let _ = tx.send(DownloadEvent {
                    record,
                    error: Some(err.to_string()),
                });
                (wake_ui)();
                return;
            }
        }
    }
}

/// Removes path separators and reserved characters from a downloaded filename.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "download".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Generates a non-colliding file path in `dir` (e.g. `report.pdf`, `report (1).pdf`).
pub fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let ext = path.extension().and_then(|s| s.to_str());

    for n in 1..10_000 {
        let name = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem} ({n}).{ext}"),
            _ => format!("{stem} ({n})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}-{}", now_unix_ms()))
}

/// Formats a byte count into a human-readable string (e.g. `1.4 MB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_traversal_and_invalid_chars() {
        assert_eq!(sanitize_filename("../../evil:file?.txt"), "evil_file_.txt");
        assert_eq!(sanitize_filename("..."), "download");
        assert_eq!(sanitize_filename("report.pdf"), "report.pdf");
    }

    #[test]
    fn formats_byte_sizes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
    }
}
