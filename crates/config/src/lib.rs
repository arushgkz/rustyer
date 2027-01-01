//! Configuration, search engine templates, and URL/query parsing for Rustyer.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// Returns the default per-user directory for Rustyer persistent data.
pub fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("rustyer");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".rustyer");
    }
    PathBuf::from(".rustyer")
}

/// Returns the default SQLite database path (`rustyer.db`).
pub fn default_db_path() -> PathBuf {
    default_data_dir().join("rustyer.db")
}

/// Returns the default directory for downloaded files.
pub fn default_downloads_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Downloads");
    }
    PathBuf::from("downloads")
}

/// Errors produced when parsing configuration or navigation input.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("input is empty")]
    EmptyInput,
    #[error("invalid URL: {0}")]
    InvalidUrl(#[from] url::ParseError),
    #[error("unsupported URL scheme: {0}")]
    UnsupportedScheme(String),
}

/// Allowed URL schemes for user-initiated navigation.
const ALLOWED_SCHEMES: &[&str] = &["http", "https", "about", "data"];

/// Search engine configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchEngine {
    pub name: String,
    /// Query template containing `{query}` placeholder.
    pub template: String,
}

impl Default for SearchEngine {
    fn default() -> Self {
        Self {
            name: "DuckDuckGo".to_owned(),
            template: "https://duckduckgo.com/?q={query}".to_owned(),
        }
    }
}

impl SearchEngine {
    /// Builds a search URL for the given query string.
    pub fn search_url(&self, query: &str) -> Result<Url, ConfigError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::EmptyInput);
        }
        let encoded: String = url::form_urlencoded::byte_serialize(trimmed.as_bytes()).collect();
        let raw = self.template.replace("{query}", &encoded);
        let parsed = Url::parse(&raw)?;
        validate_scheme(&parsed)?;
        Ok(parsed)
    }

    /// Built-in privacy-respecting search engine presets for the Settings UI.
    pub fn presets() -> Vec<Self> {
        vec![
            Self::default(),
            Self {
                name: "Brave Search".to_owned(),
                template: "https://search.brave.com/search?q={query}".to_owned(),
            },
            Self {
                name: "Startpage".to_owned(),
                template: "https://www.startpage.com/sp/search?query={query}".to_owned(),
            },
            Self {
                name: "Ecosia".to_owned(),
                template: "https://www.ecosia.org/search?q={query}".to_owned(),
            },
            Self {
                name: "Wikipedia".to_owned(),
                template: "https://en.wikipedia.org/wiki/Special:Search?search={query}".to_owned(),
            },
        ]
    }
}

fn default_true() -> bool {
    true
}

/// Browser settings persisted to SQLite (never written in Private mode).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub homepage: String,
    pub search_engine: SearchEngine,
    pub adblock_enabled: bool,
    pub private_mode_default: bool,
    #[serde(default = "default_true")]
    pub restore_session: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            homepage: "https://example.com".to_owned(),
            search_engine: SearchEngine::default(),
            adblock_enabled: true,
            private_mode_default: false,
            restore_session: true,
        }
    }
}

/// Ensures a URL uses a scheme Rustyer permits for navigation.
pub fn validate_scheme(url: &Url) -> Result<(), ConfigError> {
    if ALLOWED_SCHEMES.contains(&url.scheme()) {
        Ok(())
    } else {
        Err(ConfigError::UnsupportedScheme(url.scheme().to_owned()))
    }
}

/// Parses address-bar input into either a direct [`Url`] or a search URL.
///
/// Rules:
/// - Explicit allowed schemes (`https://`, `http://`, `about:`, `data:`) parse directly.
/// - Disallowed explicit schemes (e.g. `javascript:`, `file:`) are rejected.
/// - Hostname-like inputs (containing `.` with no whitespace, or `localhost`) default to `https://`
///   (`http://` for `localhost` / loopback IPs).
/// - Everything else is sent to the configured [`SearchEngine`].
pub fn parse_address_input(input: &str, search_engine: &SearchEngine) -> Result<Url, ConfigError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::EmptyInput);
    }

    if let Ok(url) = Url::parse(trimmed) {
        // Distinguish real schemes (`https://...`, `about:blank`, `javascript:...`)
        // from bare `host:port` like `localhost:8080`.
        if url.scheme() == "localhost" {
            let candidate = Url::parse(&format!("http://{trimmed}"))?;
            validate_scheme(&candidate)?;
            return Ok(candidate);
        }
        validate_scheme(&url)?;
        return Ok(url);
    }

    let has_whitespace = trimmed.chars().any(char::is_whitespace);
    if !has_whitespace && looks_like_host(trimmed) {
        let scheme = if is_local_host(trimmed) {
            "http"
        } else {
            "https"
        };
        let candidate = Url::parse(&format!("{scheme}://{trimmed}"))?;
        validate_scheme(&candidate)?;
        return Ok(candidate);
    }

    search_engine.search_url(trimmed)
}

fn is_local_host(input: &str) -> bool {
    let host_part = input.split('/').next().unwrap_or(input);
    let host = host_part.split(':').next().unwrap_or(host_part);
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

fn looks_like_host(input: &str) -> bool {
    if is_local_host(input) {
        return true;
    }
    let host_part = input.split('/').next().unwrap_or(input);
    let host = host_part.split(':').next().unwrap_or(host_part);
    host.contains('.') && !host.starts_with('.') && !host.ends_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_explicit_https_url() {
        let engine = SearchEngine::default();
        let url = parse_address_input("https://servo.org/docs", &engine).unwrap();
        assert_eq!(url.as_str(), "https://servo.org/docs");
    }

    #[test]
    fn upgrades_bare_domain_to_https() {
        let engine = SearchEngine::default();
        let url = parse_address_input("example.com/path?a=1", &engine).unwrap();
        assert_eq!(url.as_str(), "https://example.com/path?a=1");
    }

    #[test]
    fn uses_http_for_localhost() {
        let engine = SearchEngine::default();
        let url = parse_address_input("localhost:8080/test", &engine).unwrap();
        assert_eq!(url.as_str(), "http://localhost:8080/test");
    }

    #[test]
    fn routes_search_terms_to_search_engine() {
        let engine = SearchEngine::default();
        let url = parse_address_input("rust browser engine", &engine).unwrap();
        assert_eq!(
            url.as_str(),
            "https://duckduckgo.com/?q=rust+browser+engine"
        );
    }

    #[test]
    fn rejects_javascript_scheme() {
        let engine = SearchEngine::default();
        let err = parse_address_input("javascript:alert(1)", &engine).unwrap_err();
        assert!(matches!(err, ConfigError::UnsupportedScheme(s) if s == "javascript"));
    }

    #[test]
    fn rejects_empty_input() {
        let engine = SearchEngine::default();
        let err = parse_address_input("   ", &engine).unwrap_err();
        assert!(matches!(err, ConfigError::EmptyInput));
    }

    #[test]
    fn presets_produce_valid_search_urls() {
        let presets = SearchEngine::presets();
        assert!(presets.len() >= 4);
        for engine in presets {
            let url = engine.search_url("rust servo").unwrap();
            assert_eq!(url.scheme(), "https");
        }
    }
}
