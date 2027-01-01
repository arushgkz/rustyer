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

/// Metadata describing a built-in search engine preset and its specialty.
#[derive(Debug, Clone)]
pub struct SearchEnginePreset {
    pub engine: SearchEngine,
    pub homepage: &'static str,
    pub specialty: &'static str,
}

/// Curated list of commonly used websites for address-bar autofill.
pub const POPULAR_SITES: &[(&str, &str)] = &[
    ("Google", "https://www.google.com"),
    ("YouTube", "https://www.youtube.com"),
    ("GitHub", "https://github.com"),
    ("Reddit", "https://www.reddit.com"),
    ("Wikipedia", "https://en.wikipedia.org"),
    ("Bing", "https://www.bing.com"),
    ("DuckDuckGo", "https://duckduckgo.com"),
    ("X (Twitter)", "https://x.com"),
    ("Gmail", "https://mail.google.com"),
    ("Stack Overflow", "https://stackoverflow.com"),
    ("Amazon", "https://www.amazon.com"),
    ("Netflix", "https://www.netflix.com"),
    ("Twitch", "https://www.twitch.tv"),
    ("Discord", "https://discord.com/app"),
    ("WhatsApp Web", "https://web.whatsapp.com"),
    ("Instagram", "https://www.instagram.com"),
    ("LinkedIn", "https://www.linkedin.com"),
    ("Microsoft", "https://www.microsoft.com"),
    ("Hacker News", "https://news.ycombinator.com"),
    ("Docs.rs", "https://docs.rs"),
    ("Crates.io", "https://crates.io"),
];

impl Default for SearchEngine {
    fn default() -> Self {
        Self {
            name: "Google".to_owned(),
            template: "https://www.google.com/search?q={query}".to_owned(),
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

    /// Built-in search engine presets with homepage and specialty description.
    pub fn preset_infos() -> Vec<SearchEnginePreset> {
        vec![
            SearchEnginePreset {
                engine: Self {
                    name: "Google".to_owned(),
                    template: "https://www.google.com/search?q={query}".to_owned(),
                },
                homepage: "https://www.google.com",
                specialty: "Largest web index, fastest general answers, maps & image search.",
            },
            SearchEnginePreset {
                engine: Self {
                    name: "Bing".to_owned(),
                    template: "https://www.bing.com/search?q={query}".to_owned(),
                },
                homepage: "https://www.bing.com",
                specialty: "Strong video/image previews, news, shopping & Microsoft integration.",
            },
            SearchEnginePreset {
                engine: Self {
                    name: "DuckDuckGo".to_owned(),
                    template: "https://duckduckgo.com/?q={query}".to_owned(),
                },
                homepage: "https://duckduckgo.com",
                specialty: "Privacy-first: zero search tracking, no profiling & !bang shortcuts.",
            },
            SearchEnginePreset {
                engine: Self {
                    name: "Brave Search".to_owned(),
                    template: "https://search.brave.com/search?q={query}".to_owned(),
                },
                homepage: "https://search.brave.com",
                specialty: "Independent search index with zero tracking and clean results.",
            },
            SearchEnginePreset {
                engine: Self {
                    name: "Startpage".to_owned(),
                    template: "https://www.startpage.com/sp/search?query={query}".to_owned(),
                },
                homepage: "https://www.startpage.com",
                specialty: "Google search quality proxied anonymously with zero tracking.",
            },
            SearchEnginePreset {
                engine: Self {
                    name: "Ecosia".to_owned(),
                    template: "https://www.ecosia.org/search?q={query}".to_owned(),
                },
                homepage: "https://www.ecosia.org",
                specialty: "Eco-friendly search that funds reforestation with ad revenue.",
            },
            SearchEnginePreset {
                engine: Self {
                    name: "Wikipedia".to_owned(),
                    template: "https://en.wikipedia.org/wiki/Special:Search?search={query}"
                        .to_owned(),
                },
                homepage: "https://en.wikipedia.org",
                specialty: "Direct encyclopedia lookup for reference, facts & history.",
            },
        ]
    }

    /// Built-in search engine presets for the Settings UI.
    pub fn presets() -> Vec<Self> {
        Self::preset_infos().into_iter().map(|p| p.engine).collect()
    }
}

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

/// Preset neon and brand accent colors (`name`, `[R, G, B]`).
pub const ACCENT_PRESETS: &[(&str, [u8; 3])] = &[
    ("Rust Orange", [217, 98, 43]),
    ("GX Crimson", [250, 30, 78]),
    ("Cyber Cyan", [0, 229, 255]),
    ("Ultraviolet", [155, 81, 224]),
    ("Emerald", [0, 230, 118]),
    ("Amber", [229, 160, 59]),
];

/// Built-in Opening Hub (New Tab) wallpaper presets.
pub const WALLPAPER_PRESETS: &[&str] = &[
    "Warm Obsidian",
    "Midnight Grid",
    "Crimson Void",
    "Cyber Horizon",
    "Pure Obsidian",
    "Deep Emerald",
];

/// Visual customization settings for the browser chrome and Opening Hub.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThemeSettings {
    pub accent_rgb: [u8; 3],
    pub wallpaper: String,
    #[serde(default = "default_true")]
    pub show_sidebar: bool,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            accent_rgb: [217, 98, 43],
            wallpaper: "Warm Obsidian".to_owned(),
            show_sidebar: true,
        }
    }
}

/// Browser settings persisted to SQLite (never written in Private mode).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Settings {
    pub homepage: String,
    pub search_engine: SearchEngine,
    pub adblock_enabled: bool,
    pub private_mode_default: bool,
    #[serde(default = "default_false")]
    pub restore_session: bool,
    #[serde(default)]
    pub first_run_complete: bool,
    #[serde(default)]
    pub theme: ThemeSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            homepage: "about:home".to_owned(),
            search_engine: SearchEngine::default(),
            adblock_enabled: true,
            private_mode_default: false,
            restore_session: false,
            first_run_complete: false,
            theme: ThemeSettings::default(),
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

/// Known analytics/advertising tracking query parameter names stripped on navigation.
const TRACKING_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "msclkid",
    "mc_cid",
    "mc_eid",
    "igshid",
    "yclid",
    "tt_from",
    "_hsenc",
    "_hsmi",
    "ref_src",
    "ref_url",
    "vero_id",
    "mkt_tok",
    "oly_enc_id",
    "oly_anon_id",
];

fn is_tracking_param(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.starts_with("utm_") || TRACKING_PARAMS.contains(&lower.as_str())
}

/// Strips known tracking query parameters (`utm_*`, `fbclid`, `gclid`, etc.) from `url`.
///
/// Returns the cleaned URL and the count of removed parameters. Non-HTTP(S) URLs and URLs
/// without a query string are returned unchanged.
pub fn strip_tracking_params(url: &Url) -> (Url, usize) {
    if !matches!(url.scheme(), "http" | "https") || url.query().is_none() {
        return (url.clone(), 0);
    }
    let mut kept = Vec::new();
    let mut removed = 0usize;
    for (k, v) in url.query_pairs() {
        if is_tracking_param(&k) {
            removed += 1;
        } else {
            kept.push((k.into_owned(), v.into_owned()));
        }
    }
    if removed == 0 {
        return (url.clone(), 0);
    }
    let mut cleaned = url.clone();
    if kept.is_empty() {
        cleaned.set_query(None);
    } else {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in kept {
            ser.append_pair(&k, &v);
        }
        cleaned.set_query(Some(&ser.finish()));
    }
    (cleaned, removed)
}

/// Builds a self-contained `data:text/html` error page for blocked, offline, or TLS errors.
pub fn friendly_error_page_url(title: &str, heading: &str, message: &str, target: &str) -> Url {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>{title}</title>\
         <style>\
         body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;\
         background:#16181d;color:#e6eaf2;font-family:system-ui,-apple-system,sans-serif;}}\
         .card{{max-width:540px;padding:32px;background:#20232a;border:1px solid #323744;\
         border-radius:12px;box-shadow:0 12px 32px rgba(0,0,0,.35);}}\
         h1{{margin:0 0 12px;font-size:22px;color:#ff9e9e;}}\
         p{{margin:0 0 14px;line-height:1.5;color:#c2c9d6;}}\
         code{{display:block;padding:10px 12px;background:#14161b;border-radius:6px;\
         color:#9ec5ff;word-break:break-all;font-size:13px;}}\
         .note{{margin-top:16px;font-size:12px;color:#8e98aa;}}\
         </style></head><body><div class=\"card\">\
         <h1>{heading}</h1><p>{message}</p><code>{target}</code>\
         <p class=\"note\">Rustyer never bypasses TLS verification or executes blocked schemes.</p>\
         </div></body></html>",
        title = html_escape(title),
        heading = html_escape(heading),
        message = html_escape(message),
        target = html_escape(target),
    );
    let encoded: String = url::form_urlencoded::byte_serialize(html.as_bytes()).collect();
    // Use percent-encoding rather than form-urlencoded `+` for spaces in data URLs.
    let data_payload = encoded.replace('+', "%20");
    Url::parse(&format!("data:text/html;charset=utf-8,{data_payload}"))
        .expect("static data:text/html URL must be valid")
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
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
            "https://www.google.com/search?q=rust+browser+engine"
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

    #[test]
    fn strips_tracking_params_and_preserves_real_query() {
        let url = Url::parse(
            "https://example.com/article?id=42&utm_source=news&fbclid=abc123&page=2#top",
        )
        .unwrap();
        let (cleaned, removed) = strip_tracking_params(&url);
        assert_eq!(removed, 2);
        assert_eq!(
            cleaned.as_str(),
            "https://example.com/article?id=42&page=2#top"
        );
    }

    #[test]
    fn strips_all_query_when_only_tracking_params() {
        let url = Url::parse("https://example.com/?gclid=xyz&UTM_MEDIUM=email").unwrap();
        let (cleaned, removed) = strip_tracking_params(&url);
        assert_eq!(removed, 2);
        assert_eq!(cleaned.as_str(), "https://example.com/");
    }

    #[test]
    fn friendly_error_page_escapes_html() {
        let url = friendly_error_page_url(
            "Blocked",
            "Navigation blocked",
            "Unsupported scheme",
            "javascript:<script>alert(1)</script>",
        );
        assert_eq!(url.scheme(), "data");
        assert!(url.as_str().contains("%26lt%3Bscript%26gt%3B"));
        assert!(!url.as_str().contains("<script>"));
    }
}
