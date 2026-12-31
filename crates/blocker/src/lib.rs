//! Request blocking layer for Rustyer.
//!
//! Supports domain/subdomain blocking, allowlist overrides, hosts-file syntax,
//! and basic EasyList/EasyPrivacy domain rules (`||domain^` and `@@||domain^`).
//! All statistics remain strictly local and are never uploaded.

use std::collections::HashSet;
use thiserror::Error;
use url::Url;

/// Built-in starter privacy/ad/tracker list (zero network fetch required).
pub const DEFAULT_FILTER_LIST: &str = "\
! Rustyer built-in privacy & tracker rules
||doubleclick.net^
||googlesyndication.com^
||googleadservices.com^
||google-analytics.com^
||googletagmanager.com^
||adservice.google.com^
||ads.twitter.com^
||analytics.twitter.com^
||ads-twitter.com^
||connect.facebook.net^
||pixel.facebook.com^
||bat.bing.com^
||adnxs.com^
||advertising.com^
||amazon-adsystem.com^
||scorecardresearch.com^
||quantserve.com^
||taboola.com^
||outbrain.com^
||criteo.com^
||rubiconproject.com^
||pubmatic.com^
||openx.net^
||hotjar.com^
||mixpanel.com^
||segment.io^
||segment.com^
||amplitude.com^
||sentry.io^
||newrelic.com^
||nr-data.net^
";

/// Blocker errors.
#[derive(Debug, Error)]
pub enum BlockerError {
    #[error("invalid filter rule: {0}")]
    InvalidRule(String),
}

/// Outcome of evaluating a network request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockDecision {
    Allow,
    Block,
}

/// Tracks blocked/allowed request counts for UI display (local only, never uploaded).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BlockerStats {
    pub allowed: u64,
    pub blocked: u64,
}

/// Domain-based request blocker.
#[derive(Debug)]
pub struct RequestBlocker {
    enabled: bool,
    blocked_domains: HashSet<String>,
    allowlist_domains: HashSet<String>,
    stats: BlockerStats,
}

impl Default for RequestBlocker {
    fn default() -> Self {
        Self::with_default_rules(true)
    }
}

impl RequestBlocker {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            blocked_domains: HashSet::new(),
            allowlist_domains: HashSet::new(),
            stats: BlockerStats::default(),
        }
    }

    /// Creates a blocker pre-loaded with [`DEFAULT_FILTER_LIST`].
    pub fn with_default_rules(enabled: bool) -> Self {
        let mut blocker = Self::new(enabled);
        let _ = blocker.load_filter_list(DEFAULT_FILTER_LIST);
        blocker
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn stats(&self) -> BlockerStats {
        self.stats
    }

    pub fn rule_count(&self) -> usize {
        self.blocked_domains.len() + self.allowlist_domains.len()
    }

    pub fn block_domain(&mut self, domain: &str) {
        let normalized = normalize_domain(domain);
        if !normalized.is_empty() {
            self.blocked_domains.insert(normalized);
        }
    }

    pub fn allow_domain(&mut self, domain: &str) {
        let normalized = normalize_domain(domain);
        if !normalized.is_empty() {
            self.allowlist_domains.insert(normalized);
        }
    }

    /// Parses a filter list containing comments, hosts-file entries, plain domains,
    /// or basic Adblock/EasyList domain rules (`||domain^`, `@@||domain^`).
    ///
    /// Returns the number of rules added.
    pub fn load_filter_list(&mut self, text: &str) -> usize {
        let mut added = 0;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty()
                || line.starts_with('!')
                || line.starts_with('#')
                || line.starts_with('[')
            {
                continue;
            }
            if let Some(rest) = line.strip_prefix("@@||") {
                if let Some(domain) = parse_adblock_domain(rest) {
                    self.allow_domain(domain);
                    added += 1;
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("||") {
                if let Some(domain) = parse_adblock_domain(rest) {
                    self.block_domain(domain);
                    added += 1;
                }
                continue;
            }
            // Hosts-file entry: `0.0.0.0 tracker.example` or `127.0.0.1 tracker.example`
            if let Some((ip, rest)) = line.split_once(char::is_whitespace)
                && (ip == "0.0.0.0" || ip == "127.0.0.1")
            {
                if let Some(domain) = rest.split_whitespace().next()
                    && domain != "localhost"
                {
                    self.block_domain(domain);
                    added += 1;
                }
                continue;
            }
            // Plain domain fallback (no spaces, contains a dot).
            if !line.contains(char::is_whitespace) && line.contains('.') {
                self.block_domain(line);
                added += 1;
            }
        }
        added
    }

    /// Evaluates whether a request to `request_url` should be allowed or blocked.
    pub fn check_url(&mut self, request_url: &Url) -> BlockDecision {
        if !self.enabled {
            self.stats.allowed += 1;
            return BlockDecision::Allow;
        }
        let Some(host) = request_url.host_str() else {
            self.stats.allowed += 1;
            return BlockDecision::Allow;
        };
        let host = host.to_ascii_lowercase();
        if domain_matches_any(&host, &self.allowlist_domains) {
            self.stats.allowed += 1;
            return BlockDecision::Allow;
        }
        if domain_matches_any(&host, &self.blocked_domains) {
            self.stats.blocked += 1;
            return BlockDecision::Block;
        }
        self.stats.allowed += 1;
        BlockDecision::Allow
    }
}

fn normalize_domain(domain: &str) -> String {
    domain
        .trim()
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn parse_adblock_domain(rest: &str) -> Option<&str> {
    let domain = rest.split(['^', '/', '$', '?', ':']).next()?.trim();
    if domain.is_empty() || !domain.contains('.') || domain.contains('*') {
        None
    } else {
        Some(domain)
    }
}

fn domain_matches_any(host: &str, set: &HashSet<String>) -> bool {
    let mut candidate = host;
    loop {
        if set.contains(candidate) {
            return true;
        }
        match candidate.split_once('.') {
            Some((_, rest)) => candidate = rest,
            None => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_matching_domain_and_subdomains() {
        let mut blocker = RequestBlocker::new(true);
        blocker.block_domain("tracker.example");

        let sub = Url::parse("https://px.tracker.example/beacon").unwrap();
        assert_eq!(blocker.check_url(&sub), BlockDecision::Block);

        let benign = Url::parse("https://example.org/index.html").unwrap();
        assert_eq!(blocker.check_url(&benign), BlockDecision::Allow);
        assert_eq!(blocker.stats().blocked, 1);
        assert_eq!(blocker.stats().allowed, 1);
    }

    #[test]
    fn allowlist_overrides_blocklist() {
        let mut blocker = RequestBlocker::new(true);
        blocker.block_domain("tracker.example");
        blocker.allow_domain("ok.tracker.example");

        let url = Url::parse("https://ok.tracker.example/script.js").unwrap();
        assert_eq!(blocker.check_url(&url), BlockDecision::Allow);
    }

    #[test]
    fn disabled_blocker_allows_all() {
        let mut blocker = RequestBlocker::new(false);
        blocker.block_domain("tracker.example");

        let url = Url::parse("https://tracker.example/ad.js").unwrap();
        assert_eq!(blocker.check_url(&url), BlockDecision::Allow);
    }

    #[test]
    fn loads_hosts_and_adblock_rules() {
        let mut blocker = RequestBlocker::new(true);
        let rules = "\
[Adblock Plus 2.0]
! Comment
# Hash comment
||ads.example.com^
@@||safe.ads.example.com^
0.0.0.0 telemetry.example.net
127.0.0.1 localhost
plain.tracker.org
";
        let added = blocker.load_filter_list(rules);
        assert_eq!(added, 4);

        assert_eq!(
            blocker.check_url(&Url::parse("https://a.ads.example.com/js").unwrap()),
            BlockDecision::Block
        );
        assert_eq!(
            blocker.check_url(&Url::parse("https://safe.ads.example.com/ok").unwrap()),
            BlockDecision::Allow
        );
        assert_eq!(
            blocker.check_url(&Url::parse("https://telemetry.example.net/ping").unwrap()),
            BlockDecision::Block
        );
        assert_eq!(
            blocker.check_url(&Url::parse("https://plain.tracker.org/px").unwrap()),
            BlockDecision::Block
        );
    }

    #[test]
    fn default_rules_block_known_trackers() {
        let mut blocker = RequestBlocker::with_default_rules(true);
        assert!(blocker.rule_count() > 20);
        assert_eq!(
            blocker.check_url(&Url::parse("https://pagead2.googlesyndication.com/ad").unwrap()),
            BlockDecision::Block
        );
        assert_eq!(
            blocker.check_url(&Url::parse("https://servo.org/").unwrap()),
            BlockDecision::Allow
        );
    }
}
