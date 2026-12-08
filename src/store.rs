//! Built-in GitHub endpoints and the in-memory set learned at runtime.
//!
//! The endpoint list used to live in `endpoints.json`. It is now compiled in:
//! every fresh instance starts with the full canonical list, and hosts seen
//! while accelerating are added for the current run only. Nothing is written
//! to disk any more.

use std::collections::HashSet;

use crate::config;

/// Hosts formerly persisted in `endpoints.json`, in their original order.
pub const DEFAULT_ENDPOINTS: &[&str] = &[
    "api.github.com",
    "avatars.githubusercontent.com",
    "camo.githubusercontent.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "github.githubassets.com",
    "github.com",
    "codeload.github.com",
    "user-images.githubusercontent.com",
    "private-user-images.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "favicons.githubusercontent.com",
    "gist.githubusercontent.com",
    "github-releases.githubusercontent.com",
    "media.githubusercontent.com",
    "www.github.com",
    "githubstatus.com",
    "vscode-auth.github.com",
    "collector.github.com",
    "gist.github.com",
];

/// Normalized GitHub hosts known to the current process.
#[derive(Debug)]
pub struct Endpoints {
    hosts: Vec<String>,
    seen: HashSet<String>,
}

impl Endpoints {
    pub fn new() -> Self {
        let mut seen = HashSet::with_capacity(DEFAULT_ENDPOINTS.len());
        let mut hosts = Vec::with_capacity(DEFAULT_ENDPOINTS.len());
        for host in DEFAULT_ENDPOINTS {
            let name = config::normalize_host(host);
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            hosts.push(name);
        }
        Self { hosts, seen }
    }

    pub fn hosts(&self) -> Vec<String> {
        self.hosts.clone()
    }

    pub fn add(&mut self, host: &str) {
        let host = config::normalize_host(host);
        if host.is_empty() || !self.seen.insert(host.clone()) {
            return;
        }
        self.hosts.push(host);
    }
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_store_starts_with_the_builtin_list() {
        let endpoints = Endpoints::new();
        let expected: Vec<String> = DEFAULT_ENDPOINTS
            .iter()
            .map(|host| (*host).to_string())
            .collect();
        assert_eq!(endpoints.hosts(), expected);
    }

    #[test]
    fn add_normalizes_and_dedupes_without_disk() {
        let mut endpoints = Endpoints::new();
        let before = endpoints.hosts().len();

        endpoints.add("GitHub.com.");
        endpoints.add("github.com");
        endpoints.add("api.github.com");
        assert_eq!(endpoints.hosts().len(), before);

        endpoints.add("New.Example.COM.");
        endpoints.add("new.example.com");
        let hosts = endpoints.hosts();
        assert_eq!(hosts.len(), before + 1);
        assert_eq!(hosts[before], "new.example.com");
    }
}
