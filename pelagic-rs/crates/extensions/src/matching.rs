//! Which pages a script runs on: `@match`, `@include`, `@exclude` and `@exclude-match`.
//!
//! Qt read these from the header itself; WebView2 doesn't, so each pattern is turned into a regular expression here.
//! The same expression is used by [`Matcher::matches`] (Rust `regex`) and emitted into the injected JavaScript
//! (`new RegExp(source, flags)`), so both sides agree. The generated expressions only use syntax both engines share.
//! A `/regex/` written by a script author is JavaScript syntax: if the Rust engine can't compile it, Rust treats it
//! as not matching, while the injected JavaScript (which decides in the page) still uses it.

use regex::Regex;
use serde::Serialize;

use crate::meta::Meta;

/// One pattern as a regular expression: JavaScript `new RegExp(source, flags)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rule {
    pub source: String,
    pub flags: String,
}

impl Rule {
    fn new(source: String, flags: &str) -> Rule {
        Rule { source, flags: flags.into() }
    }
    pub fn compile(&self) -> Option<Regex> {
        let prefix = if self.flags.contains('i') { "(?i)" } else { "" };
        Regex::new(&format!("{prefix}{}", self.source)).ok()
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Literal text with `*` as "anything".
fn glob(s: &str) -> String {
    s.split('*').map(escape).collect::<Vec<_>>().join(".*")
}

/// A Chrome/Greasemonkey match pattern (`*://*.example.com/*`, `https://site.org/path*`, `<all_urls>`).
pub fn match_rule(pattern: &str) -> Option<Rule> {
    let p = pattern.trim();
    if p == "<all_urls>" {
        return Some(Rule::new(r"^(?:https?|file|ftp)://.*$".into(), ""));
    }
    let (scheme, rest) = p.split_once("://")?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "*" => "https?".to_string(),
        s if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) => escape(s),
        _ => return None,
    };
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/*"),
    };
    let host = host.to_ascii_lowercase();
    let (host, port) = if host.starts_with('[') {
        match host.split_once("]:") {
            Some((h, p)) => (format!("{h}]"), Some(p.to_string())),
            None => (host.clone(), None),
        }
    } else {
        match host.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.to_string())),
            None => (host.clone(), None),
        }
    };
    let mut host_re = if host == "*" {
        r"[^/?#]*".to_string() // any host, with any port
    } else if let Some(base) = host.strip_prefix("*.") {
        format!(r"(?:[^/?#@]*\.)?{}", glob_host(base))
    } else {
        glob_host(&host)
    };
    if host != "*" {
        host_re += &match port.as_deref() {
            None => r"(?::\d+)?".to_string(), // match patterns ignore the port
            Some("*") => r"(?::\d+)?".to_string(),
            Some(p) => format!(":{}", escape(p)),
        };
    }
    Some(Rule::new(format!("^{scheme}://{host_re}{}$", glob(path)), ""))
}

fn glob_host(h: &str) -> String {
    h.split('*').map(escape).collect::<Vec<_>>().join(r"[^/?#]*")
}

/// An `@include`/`@exclude`: a glob (`*` is anything, `.tld` any top-level domain) or a `/regex/flags`.
pub fn include_rule(pattern: &str) -> Option<Rule> {
    let p = pattern.trim();
    if p.is_empty() {
        return None;
    }
    if p.len() >= 2 && p.starts_with('/') {
        if let Some(end) = p.rfind('/') {
            let flags = &p[end + 1..];
            if end > 0 && flags.chars().all(|c| "gimsuy".contains(c)) {
                let flags: String = flags.chars().filter(|c| *c == 'i' || *c == 's' || *c == 'm').collect();
                return Some(Rule::new(p[1..end].to_string(), &flags));
            }
        }
    }
    if p == "*" {
        return Some(Rule::new("^.*$".into(), ""));
    }
    const TLD: &str = r"\.(?:[a-z]{2,}|(?:co|com|org|net|ac|gov|edu)\.[a-z]{2})";
    let mut out = String::from("^");
    let mut rest = p;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix(".tld") {
            if after.is_empty() || after.starts_with(['/', ':', '?', '#']) {
                out += TLD;
                rest = after;
                continue;
            }
        }
        let c = rest.chars().next().unwrap();
        if c == '*' {
            out += ".*";
        } else {
            out += &escape(&c.to_string());
        }
        rest = &rest[c.len_utf8()..];
    }
    out.push('$');
    Some(Rule::new(out, "i"))
}

/// The address scripts are matched against: no fragment.
pub fn match_target(url: &str) -> String {
    let u = url.split('#').next().unwrap_or("");
    match url::Url::parse(u) {
        Ok(parsed) => parsed.as_str().split('#').next().unwrap_or("").to_string(),
        Err(_) => u.to_string(),
    }
}

/// Only web pages and local files get scripts (never Pelagic's own pages, about: or data:).
pub fn injectable_url(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    if lower.starts_with("file:") {
        return true;
    }
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    // Pelagic's own pages are served as http://pelagic.localhost/…
    let host = url::Url::parse(url.trim()).ok().and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()));
    !matches!(host.as_deref(), Some(INTERNAL_HOST))
}

/// The host of Pelagic's own pages (pelagic://… is served as http://pelagic.localhost/…).
pub const INTERNAL_HOST: &str = "pelagic.localhost";

/// One script's include and exclude rules.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Matcher {
    pub include: Vec<Rule>,
    pub exclude: Vec<Rule>,
    /// No `@match` or `@include` at all: every page.
    pub everywhere: bool,
}

impl Matcher {
    pub fn from_meta(meta: &Meta) -> Matcher {
        let mut include: Vec<Rule> = meta.list("match").iter().filter_map(|p| match_rule(p)).collect();
        include.extend(meta.list("include").iter().filter_map(|p| include_rule(p)));
        let mut exclude: Vec<Rule> = meta.list("exclude").iter().filter_map(|p| include_rule(p)).collect();
        exclude.extend(meta.list("exclude-match").iter().filter_map(|p| match_rule(p)));
        let everywhere = meta.list("match").is_empty() && meta.list("include").is_empty();
        Matcher { include, exclude, everywhere }
    }

    pub fn matches(&self, url: &str) -> bool {
        if !injectable_url(url) {
            return false;
        }
        let target = match_target(url);
        let hit = |rules: &[Rule]| rules.iter().any(|r| r.compile().is_some_and(|re| re.is_match(&target)));
        (self.everywhere || hit(&self.include)) && !hit(&self.exclude)
    }
}
