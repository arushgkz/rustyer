//! Request blocking layer for Rustyer powered by `adblock` (EasyList / uBO syntax).
//!
//! Supports full Adblock Plus / EasyList / EasyPrivacy network filter rules
//! (`||domain^`, `@@||domain^`, wildcards, `$third-party`, `$script`, `$domain=...`),
//! hosts-file entries, and per-domain allowlist overrides.
//! All statistics remain strictly local and are never uploaded.

use std::collections::HashSet;

use adblock::Engine as AdblockEngine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request as AdblockRequest;
use thiserror::Error;
use url::Url;

/// Built-in starter privacy/ad/tracker list (zero network fetch required).
pub const DEFAULT_FILTER_LIST: &str = "\
! Rustyer built-in privacy & tracker rules (EasyList/uBO syntax)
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

/// Request blocker backed by Brave's `adblock` EasyList/uBO engine.
pub struct RequestBlocker {
    enabled: bool,
    raw_rules: Vec<String>,
    allowlist_domains: HashSet<String>,
    engine: AdblockEngine,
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
            raw_rules: Vec::new(),
            allowlist_domains: HashSet::new(),
            engine: AdblockEngine::new_with_filter_set(FilterSet::new(false)),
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
        self.raw_rules.len() + self.allowlist_domains.len()
    }

    pub fn block_domain(&mut self, domain: &str) {
        let normalized = normalize_domain(domain);
        if !normalized.is_empty() {
            self.raw_rules.push(format!("||{normalized}^"));
            self.rebuild_engine();
        }
    }

    pub fn allow_domain(&mut self, domain: &str) {
        let normalized = normalize_domain(domain);
        if !normalized.is_empty() {
            self.allowlist_domains.insert(normalized);
            self.rebuild_engine();
        }
    }

    /// Parses a filter list containing EasyList/uBO rules, comments, hosts-file entries,
    /// or plain domains and compiles them into the `adblock` engine.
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
            // Hosts-file entry: `0.0.0.0 tracker.example` or `127.0.0.1 tracker.example`
            if let Some((ip, rest)) = line.split_once(char::is_whitespace)
                && (ip == "0.0.0.0" || ip == "127.0.0.1")
            {
                if let Some(domain) = rest.split_whitespace().next()
                    && domain != "localhost"
                {
                    let normalized = normalize_domain(domain);
                    if !normalized.is_empty() {
                        self.raw_rules.push(format!("||{normalized}^"));
                        added += 1;
                    }
                }
                continue;
            }
            // Plain domain fallback (no spaces, contains a dot, no adblock syntax markers).
            if !line.contains(char::is_whitespace)
                && line.contains('.')
                && !line.starts_with("||")
                && !line.starts_with("@@")
                && !line.contains(['^', '/', '*', '$', '#'])
            {
                let normalized = normalize_domain(line);
                if !normalized.is_empty() {
                    self.raw_rules.push(format!("||{normalized}^"));
                    added += 1;
                }
                continue;
            }
            // Full EasyList / uBO rule passed directly to `adblock`.
            self.raw_rules.push(line.to_owned());
            added += 1;
        }
        if added > 0 {
            self.rebuild_engine();
        }
        added
    }

    fn rebuild_engine(&mut self) {
        let mut filter_set = FilterSet::new(false);
        let opts = ParseOptions::default();
        let mut combined = self.raw_rules.join("\n");
        if !self.allowlist_domains.is_empty() {
            for domain in &self.allowlist_domains {
                combined.push('\n');
                combined.push_str("@@||");
                combined.push_str(domain);
                combined.push('^');
            }
        }
        filter_set.add_filter_list(combined, opts);
        self.engine = AdblockEngine::new_with_filter_set(filter_set);
    }

    /// Evaluates whether a request to `request_url` should be allowed or blocked.
    pub fn check_url(&mut self, request_url: &Url) -> BlockDecision {
        self.check_request(request_url, request_url, "other")
    }

    /// Evaluates a request using full `adblock` context (`source_url` and `request_type`).
    pub fn check_request(
        &mut self,
        request_url: &Url,
        source_url: &Url,
        request_type: &str,
    ) -> BlockDecision {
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
        if let Ok(req) = AdblockRequest::new(
            request_url.as_str(),
            source_url.as_str(),
            request_type,
            "GET",
        ) {
            let res = self.engine.check_network_request(&req);
            if res.filter.is_some() && (res.important || res.exception.is_none()) {
                self.stats.blocked += 1;
                return BlockDecision::Block;
            }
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
    fn supports_easylist_third_party_option() {
        let mut blocker = RequestBlocker::new(true);
        blocker.load_filter_list("||cdn-tracker.test^$third-party");

        let req = Url::parse("https://cdn-tracker.test/pixel.js").unwrap();
        let first_party = Url::parse("https://cdn-tracker.test/page").unwrap();
        let third_party = Url::parse("https://news.example.org/article").unwrap();

        assert_eq!(
            blocker.check_request(&req, &first_party, "script"),
            BlockDecision::Allow
        );
        assert_eq!(
            blocker.check_request(&req, &third_party, "script"),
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
