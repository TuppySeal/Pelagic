//! Password checkup: leaked (found in known data breaches), reused, and weak saved passwords.
//! Port of atlasbrowser/pwcheck.py.
//!
//! Leaks are looked up with Have I Been Pwned's range API (k-anonymity): only the first 5 characters of each
//! password's SHA-1 hash leave the computer and the matching is done here. Run it only when the user asks, and off
//! the UI thread.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::passwords::Login;

pub const RANGE_URL: &str = "https://api.pwnedpasswords.com/range/";
pub const COMMON: [&str; 25] = [
    "password", "123456", "12345678", "123456789", "qwerty", "abc123", "111111", "letmein", "iloveyou", "admin",
    "welcome", "monkey", "dragon", "football", "baseball", "sunshine", "princess", "password1", "qwerty123",
    "1q2w3e4r", "000000", "trustno1", "passw0rd", "starwars", "whatever",
];

/// Upper-case hex SHA-1 of the UTF-8 password.
pub fn sha1_hex(pw: &str) -> String {
    crate::crypto::sha1(pw.as_bytes()).iter().map(|b| format!("{b:02X}")).collect()
}

/// GET https://api.pwnedpasswords.com/range/<prefix> (padded responses). Err is a short reason.
pub fn fetch_range(prefix: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent("Pelagic-password-checkup")
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .into();
    let mut resp = agent
        .get(format!("{RANGE_URL}{prefix}"))
        .header("Add-Padding", "true")
        .call()
        .map_err(|e| e.to_string())?;
    resp.body_mut().read_to_string().map_err(|e| e.to_string())
}

/// How many times the password appears in known breaches. `ranges` caches range responses by prefix.
pub fn leak_count(
    pw: &str,
    ranges: &mut HashMap<String, String>,
    fetch: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<u64, String> {
    let h = sha1_hex(pw);
    let (prefix, rest) = h.split_at(5);
    if !ranges.contains_key(prefix) {
        let body = fetch(prefix)?;
        ranges.insert(prefix.to_string(), body);
    }
    for line in ranges[prefix].lines() {
        let line = line.trim();
        let (suffix, count) = line.split_once(':').unwrap_or((line, ""));
        if suffix.eq_ignore_ascii_case(rest) {
            return Ok(count.trim().parse().unwrap_or(0));
        }
    }
    Ok(0)
}

pub fn is_weak(pw: &str) -> bool {
    let len = pw.chars().count();
    let distinct: HashSet<char> = pw.chars().collect();
    if len < 8 || COMMON.contains(&pw.to_lowercase().as_str()) || distinct.len() <= 3 {
        return true;
    }
    let tests: [fn(char) -> bool; 4] =
        [char::is_lowercase, char::is_uppercase, char::is_numeric, |c: char| !c.is_alphanumeric()];
    let kinds = tests.iter().filter(|f| pw.chars().any(|c| f(c))).count();
    kinds < 2 && len < 14
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    /// Times seen in breaches (0: not found, or not checked after a network error).
    pub leaked: u64,
    /// How many other saved logins share this password.
    pub reused: usize,
    pub weak: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Checkup {
    /// login id -> its problems (only logins with at least one).
    pub issues: HashMap<String, Issue>,
    /// Logins with a password.
    pub checked: usize,
    /// "" or why the breach lookup stopped (the reused/weak checks still ran).
    pub error: String,
}

/// Check every saved login. `fetch` is [`fetch_range`] in the app (tests pass a fake).
pub fn checkup(logins: &[Login], fetch: &mut dyn FnMut(&str) -> Result<String, String>) -> Checkup {
    let mut order: Vec<&str> = Vec::new();
    let mut by_pw: HashMap<&str, Vec<&str>> = HashMap::new();
    for x in logins.iter().filter(|x| !x.password.is_empty()) {
        by_pw.entry(&x.password).or_insert_with(|| {
            order.push(&x.password);
            Vec::new()
        });
        by_pw.get_mut(x.password.as_str()).unwrap().push(&x.id);
    }
    let mut ranges = HashMap::new();
    let mut out = Checkup::default();
    for pw in order {
        let ids = &by_pw[pw];
        let mut leaked = 0;
        if out.error.is_empty() {
            match leak_count(pw, &mut ranges, fetch) {
                Ok(n) => leaked = n,
                Err(e) => out.error = format!("couldn't reach the breach database ({e})"),
            }
        }
        let weak = is_weak(pw);
        for id in ids {
            if leaked > 0 || weak || ids.len() > 1 {
                out.issues.insert(id.to_string(), Issue { leaked, reused: ids.len() - 1, weak });
            }
        }
        out.checked += ids.len();
    }
    out
}
