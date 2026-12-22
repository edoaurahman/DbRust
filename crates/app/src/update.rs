//! Startup check for a newer GitHub release: one HTTPS request, no JSON, no extra crates.

use std::io::{Read, Write};

const REPO: &str = "edoaurahman/DbRust";

/// Newer release tag (e.g. "v0.2.0") than this build, if any. Blocks: call it off the UI thread.
pub fn latest() -> Option<String> {
    let tcp = std::net::TcpStream::connect(("github.com", 443)).ok()?;
    tcp.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok()?;
    let mut tls = native_tls::TlsConnector::new().ok()?.connect("github.com", tcp).ok()?;
    // releases/latest redirects to releases/tag/<tag>.
    write!(tls, "HEAD /{REPO}/releases/latest HTTP/1.1\r\nHost: github.com\r\nUser-Agent: dbrust\r\nConnection: close\r\n\r\n").ok()?;
    let mut head = String::new();
    tls.read_to_string(&mut head).ok()?;
    let tag = head.lines().find_map(|l| l.to_ascii_lowercase().starts_with("location:").then(|| l.rsplit('/').next()))??.trim();
    newer(tag, env!("CARGO_PKG_VERSION")).then(|| tag.to_owned())
}

pub fn url(tag: &str) -> String {
    format!("https://github.com/{REPO}/releases/tag/{tag}")
}

/// "v0.2.0" > "0.1.7", numerically per part.
fn newer(tag: &str, current: &str) -> bool {
    let parts = |v: &str| v.trim_start_matches('v').split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parts(tag) > parts(current)
}

#[test]
fn compares_versions() {
    assert!(newer("v0.1.10", "0.1.9"));
    assert!(newer("v1.0.0", "0.9.9"));
    assert!(!newer("v0.1.7", "0.1.7"));
    assert!(!newer("v0.1.6", "0.1.7"));
}

#[test]
#[ignore = "network"]
fn fetches_latest_tag() {
    // Prints the newer tag, if any; must not hang or panic.
    println!("latest newer: {:?}", latest());
}
