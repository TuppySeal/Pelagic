//! The `==UserScript==` header: parsing, writing, and version comparison (extensions.py).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;

/// Keys that may repeat; every value is kept, in order. Every other key keeps its first value.
pub const MULTI: &[&str] = &["match", "include", "exclude", "exclude-match", "require", "grant", "connect", "resource"];

fn header_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)//\s*==UserScript==(.*?)//\s*==/UserScript==").unwrap())
}

fn meta_re() -> &'static Regex {
    // Python used `(?:\s+(.*?))?`, where `\s+` can cross a line break, so a bare key such as `@noframes` swallowed
    // the following line as its value. Only spaces and tabs separate a key from its value here.
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?m)^\s*//\s*@([\w:-]+)(?:[ \t]+(.*?))?\s*$").unwrap())
}

/// Byte range of the whole header block (`// ==UserScript==` .. `// ==/UserScript==`), if there is one.
pub fn header_range(code: &str) -> Option<std::ops::Range<usize>> {
    header_re().find(code).map(|m| m.range())
}

pub fn has_header(code: &str) -> bool {
    header_range(code).is_some()
}

/// When a script runs (`@run-at`). Without one it runs when the document is ready, like Qt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunAt {
    Start,
    End,
    Idle,
}

impl RunAt {
    pub fn parse(s: &str) -> RunAt {
        match s.trim() {
            "document-start" => RunAt::Start,
            "document-idle" => RunAt::Idle,
            _ => RunAt::End, // document-end, document-body, context-menu, or nothing
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            RunAt::Start => "document-start",
            RunAt::End => "document-end",
            RunAt::Idle => "document-idle",
        }
    }
}

/// Parsed header. Keys are lower-cased; localized keys stay as written (`name:fr`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meta {
    pub values: BTreeMap<String, String>,
    pub lists: BTreeMap<String, Vec<String>>,
}

impl Meta {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(|s| s.as_str())
    }
    /// The value, or "" (Python's `meta.get(key, "")`).
    pub fn str(&self, key: &str) -> &str {
        self.get(key).unwrap_or("")
    }
    /// Present at all (`"noframes" in meta`).
    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }
    pub fn list(&self, key: &str) -> &[String] {
        self.lists.get(key).map(|v| v.as_slice()).unwrap_or(&[])
    }
    pub fn name(&self) -> &str {
        self.str("name")
    }
    pub fn version(&self) -> &str {
        self.str("version")
    }
    pub fn description(&self) -> &str {
        self.str("description")
    }
    /// `@match` then `@include` patterns (what the store keeps as "sites").
    pub fn sites(&self) -> Vec<String> {
        self.list("match").iter().chain(self.list("include")).cloned().collect()
    }
    pub fn run_at(&self) -> RunAt {
        RunAt::parse(self.str("run-at"))
    }
    pub fn noframes(&self) -> bool {
        self.has("noframes")
    }
}

pub fn parse_meta(code: &str) -> Meta {
    let mut meta = Meta::default();
    for k in MULTI {
        meta.lists.insert(k.to_string(), Vec::new());
    }
    let Some(c) = header_re().captures(code) else { return meta };
    let body = c.get(1).unwrap().as_str();
    for m in meta_re().captures_iter(body) {
        let key = m[1].to_lowercase();
        let value = m.get(2).map(|v| v.as_str().trim()).unwrap_or("").to_string();
        if let Some(list) = meta.lists.get_mut(&key) {
            list.push(value);
        } else {
            // keeps the first (default-locale) name/description
            meta.values.entry(key).or_insert(value);
        }
    }
    meta
}

/// A header for the user's own scripts and styles.
pub fn header_for(name: &str, sites: &[String], run_at: &str, description: &str) -> String {
    let mut lines = vec!["// ==UserScript==".to_string(), format!("// @name        {name}")];
    if !description.is_empty() {
        lines.push(format!("// @description {description}"));
    }
    if sites.is_empty() {
        lines.push("// @match       *://*/*".into());
    }
    for s in sites {
        lines.push(format!("// @match       {s}"));
    }
    lines.push(format!("// @run-at      {run_at}"));
    lines.push("// ==/UserScript==".into());
    lines.push(String::new());
    lines.join("\n")
}

/// 'example.com' -> the site and its subdomains; full match patterns pass through.
pub fn site_patterns(text: &str) -> Vec<String> {
    let t = text.trim();
    if t == "<all_urls>" || t == "*" {
        return vec!["*://*/*".into()];
    }
    if t.contains("://") {
        return vec![t.to_string()];
    }
    let t = t.trim_matches('/');
    let t = t.strip_prefix("www.").unwrap_or(t);
    vec![format!("*://{t}/*"), format!("*://*.{t}/*")]
}

/// Patterns from a comma-separated "Sites" box ("youtube.com, reddit.com"); empty means every site.
pub fn sites_from_text(text: &str) -> Vec<String> {
    text.split(',').filter(|s| !s.trim().is_empty()).flat_map(site_patterns).collect()
}

/// A match pattern as a person would write it: `*://*.youtube.com/*` -> `youtube.com`.
pub fn plain_site(pattern: &str) -> String {
    pattern.replace("*://*.", "").replace("*://", "").trim_end_matches(['/', '*']).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Num(u64),
    Text(String),
}

impl Ord for Part {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Part::Num(a), Part::Num(b)) => a.cmp(b),
            (Part::Text(a), Part::Text(b)) => a.cmp(b),
            // Python raised a TypeError here; a text part ("beta") sorts before a number.
            (Part::Num(_), Part::Text(_)) => Ordering::Greater,
            (Part::Text(_), Part::Num(_)) => Ordering::Less,
        }
    }
}
impl PartialOrd for Part {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn version_parts(v: &str) -> Vec<Part> {
    let v = if v.is_empty() { "0" } else { v };
    v.split(['.', '-'])
        .map(|x| {
            if !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()) {
                x.parse().map(Part::Num).unwrap_or_else(|_| Part::Text(x.into()))
            } else {
                Part::Text(x.into())
            }
        })
        .collect()
}

/// Compares versions the way Python's `_version_tuple` did ("1.10" > "1.9", "" counts as "0").
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    version_parts(a).cmp(&version_parts(b))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Ordering::Greater
}
