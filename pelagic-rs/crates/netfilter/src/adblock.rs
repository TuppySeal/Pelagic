//! Built-in ad and tracker blocker using the standard EasyList / EasyPrivacy filter lists.
//!
//! Network rules are indexed by a token (like uBlock Origin) so each request checks only a handful of rules; the
//! interceptor runs per request and must stay fast. Site-specific element-hiding rules (`example.com##.ad`) are
//! returned as a small style sheet by [`FilterEngine::hide_css`]. The lists are shared by all profiles; whether the
//! blocker is on, and the sites it is paused on, are per profile and live in the app (see [`paused_on`]).
//!
//! URL patterns are matched by a small purpose-built matcher with exactly the semantics of the regular expressions
//! the Python version generated (`||`, `|`, `*`, `^`, trailing `|`), which is much lighter than one regex per rule.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustc_hash::{FxHashMap, FxHashSet};

/// List file name -> download addresses: the official address first, then the EasyList project's GitHub mirror.
pub const LISTS: [(&str, [&str; 2]); 2] = [
    (
        "easylist.txt",
        [
            "https://easylist.to/easylist/easylist.txt",
            "https://raw.githubusercontent.com/easylist/easylist/gh-pages/easylist.txt",
        ],
    ),
    (
        "easyprivacy.txt",
        [
            "https://easylist.to/easylist/easyprivacy.txt",
            "https://raw.githubusercontent.com/easylist/easylist/gh-pages/easyprivacy.txt",
        ],
    ),
];
/// The user's own rules, read after the downloaded lists.
pub const CUSTOM_LIST: &str = "my-filters.txt";
pub const REFRESH_SECONDS: u64 = 4 * 24 * 3600;

/// The kind of request, as filter-list type options name them. `Document` is a main-frame navigation: no type
/// option matches it (as in the Python version, where the main frame is in none of the TYPES sets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceType {
    Script,
    Image,
    Stylesheet,
    XmlHttpRequest,
    Subdocument,
    Media,
    Font,
    Ping,
    WebSocket,
    Object,
    Other,
    Document,
}

impl ResourceType {
    #[inline]
    fn bit(self) -> u16 {
        1 << (self as u16)
    }

    /// The type named by a filter option (`script`, `image`, ..., plus the `xhr`/`css`/`frame` aliases).
    pub fn from_option(name: &str) -> Option<ResourceType> {
        Some(match name {
            "script" => ResourceType::Script,
            "image" => ResourceType::Image,
            "stylesheet" | "css" => ResourceType::Stylesheet,
            "xmlhttprequest" | "xhr" => ResourceType::XmlHttpRequest,
            "subdocument" | "frame" => ResourceType::Subdocument,
            "media" => ResourceType::Media,
            "font" => ResourceType::Font,
            "ping" => ResourceType::Ping,
            "websocket" => ResourceType::WebSocket,
            "object" => ResourceType::Object,
            "other" => ResourceType::Other,
            _ => return None,
        })
    }
}

/// Every type a type option can name (the union of Python's TYPES); excludes `Document`.
const ALL_TYPES: u16 = (1 << (ResourceType::Other as u16 + 1)) - 1;

/// Options this engine understands; a rule with any other option is skipped rather than half-applied.
fn known_option(name: &str) -> bool {
    ResourceType::from_option(name).is_some()
        || matches!(
            name,
            "third-party" | "3p" | "first-party" | "1p" | "domain" | "match-case" | "important" | "all"
        )
}

/// `a.b.example.com` -> `a.b.example.com`, `b.example.com`, `example.com` (never a single label).
pub fn host_parents(host: &str) -> impl Iterator<Item = &str> {
    let dots = host.bytes().filter(|&b| b == b'.').count();
    let mut rest = Some(host);
    (0..dots).map(move |_| {
        let h = rest.unwrap();
        rest = h.split_once('.').map(|(_, r)| r);
        h
    })
}

/// Whether the blocker is paused on `host` (or a parent of it) according to the profile's allow list.
pub fn paused_on(host: &str, allow_list: &[String]) -> bool {
    if host.is_empty() {
        return false;
    }
    let host = host.to_lowercase();
    host_parents(&host).any(|h| allow_list.iter().any(|a| a == h))
}

/// Good-enough registrable domain: last two labels, or three for co.uk-style names.
fn base(host: &str) -> &str {
    let parts: Vec<&str> = host.split('.').collect();
    let n = parts.len();
    let keep = if n >= 3 && parts[n - 2].len() <= 3 && parts[n - 1].len() == 2 { 3 } else { 2 };
    if n <= keep {
        return host;
    }
    let skip: usize = parts[..n - keep].iter().map(|p| p.len() + 1).sum();
    &host[skip..]
}

#[inline]
fn is_token_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'%'
}

/// Maximal runs of `[a-z0-9%]` at least 3 long (Python's `_TOKEN.findall`).
fn tokens(s: &str) -> impl Iterator<Item = &str> {
    let b = s.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < b.len() {
            while i < b.len() && !is_token_byte(b[i]) {
                i += 1;
            }
            let start = i;
            while i < b.len() && is_token_byte(b[i]) {
                i += 1;
            }
            if i - start >= 3 {
                return Some(&s[start..i]);
            }
        }
        None
    })
}

// ------------------------------------------------------------------------------------------- URL patterns

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Anchor {
    None,
    Start,
    Host,
}

/// A compiled network-rule pattern. `segs` is the body split at `*`; inside a segment `^` is a separator
/// (any byte outside `[a-z0-9_.%-]`, or the end of the URL) and every other byte is literal.
#[derive(Debug)]
struct Pattern {
    anchor: Anchor,
    end: bool,
    segs: Box<[Box<[u8]>]>,
}

#[inline]
fn is_sep(b: u8) -> bool {
    !(b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'%' | b'-'))
}

/// Matches `seg` exactly at `pos`; returns the end position.
#[inline]
fn seg_at(seg: &[u8], url: &[u8], pos: usize) -> Option<usize> {
    let mut i = pos;
    for &c in seg {
        if c == b'^' {
            if i == url.len() {
                continue; // `$` alternative: zero width at the end
            }
            if !is_sep(url[i]) {
                return None;
            }
        } else if i == url.len() || url[i] != c {
            return None;
        }
        i += 1;
    }
    Some(i)
}

/// Leftmost match of `seg` at or after `from`.
#[inline]
fn seg_find(seg: &[u8], url: &[u8], from: usize) -> Option<usize> {
    if seg.is_empty() {
        return Some(from);
    }
    let first = seg[0];
    let mut s = from;
    while s <= url.len() {
        if first != b'^' {
            // jump to the next occurrence of the first literal byte
            match url[s..].iter().position(|&b| b == first) {
                Some(off) => s += off,
                None => return None,
            }
        }
        if let Some(e) = seg_at(seg, url, s) {
            return Some(e);
        }
        s += 1;
    }
    None
}

/// A match of `seg` starting at or after `from` that ends exactly at the end of the URL.
fn seg_find_end(seg: &[u8], url: &[u8], from: usize) -> bool {
    (from..=url.len()).any(|s| seg_at(seg, url, s) == Some(url.len()))
}

impl Pattern {
    fn compile(p: &str) -> Pattern {
        let (anchor, i) = if p.starts_with("||") {
            (Anchor::Host, 2)
        } else if p.starts_with('|') {
            (Anchor::Start, 1)
        } else {
            (Anchor::None, 0)
        };
        let end = p.ends_with('|') && !p.ends_with("^|");
        // Python slices p[i:-1]; for "|" that is empty even though i > len - 1
        let body = if end { p.get(i..p.len() - 1).unwrap_or("") } else { &p[i..] };
        let segs = body.as_bytes().split(|&b| b == b'*').map(Box::from).collect();
        Pattern { anchor, end, segs }
    }

    /// Glob match of all segments, the first one starting exactly at `pos` when `anchored`.
    fn glob(&self, url: &[u8], pos: usize, anchored: bool) -> bool {
        let n = self.segs.len();
        let mut cur = pos;
        for (k, seg) in self.segs.iter().enumerate() {
            let last = k + 1 == n;
            if k == 0 && anchored {
                if last && self.end {
                    return seg_at(seg, url, cur) == Some(url.len());
                }
                match seg_at(seg, url, cur) {
                    Some(e) => cur = e,
                    None => return false,
                }
            } else if last && self.end {
                return seg_find_end(seg, url, cur);
            } else {
                match seg_find(seg, url, cur) {
                    Some(e) => cur = e,
                    None => return false,
                }
            }
        }
        true
    }

    fn is_match(&self, url: &str) -> bool {
        let u = url.as_bytes();
        match self.anchor {
            Anchor::None => self.glob(u, 0, false),
            Anchor::Start => self.glob(u, 0, true),
            Anchor::Host => {
                // ^[a-z][a-z0-9+.-]*://([^/?#]*\.)?
                if u.is_empty() || !u[0].is_ascii_lowercase() {
                    return false;
                }
                let mut i = 1;
                while i < u.len() && (u[i].is_ascii_lowercase() || u[i].is_ascii_digit() || matches!(u[i], b'+' | b'.' | b'-')) {
                    i += 1;
                }
                if !u[i..].starts_with(b"://") {
                    return false;
                }
                let host = i + 3;
                if self.glob(u, host, true) {
                    return true;
                }
                let mut j = host;
                while j < u.len() && !matches!(u[j], b'/' | b'?' | b'#') {
                    if u[j] == b'.' && self.glob(u, j + 1, true) {
                        return true;
                    }
                    j += 1;
                }
                false
            }
        }
    }
}

// ------------------------------------------------------------------------------------------- rules

/// A new list for a key of the rule maps. Most keys only ever get one entry, and a list that grows from nothing
/// starts with room for several.
fn one<T>() -> Vec<T> {
    Vec::with_capacity(1)
}

/// Membership in a sorted, de-duplicated domain list (`$domain=` options can name hundreds of sites).
#[inline]
fn in_sorted(list: &[Box<str>], h: &str) -> bool {
    list.binary_search_by(|d| (**d).cmp(h)).is_ok()
}

#[derive(Debug)]
struct Rule {
    pattern: Option<Pattern>,
    types: Option<u16>,
    party: Option<bool>,
    include: Box<[Box<str>]>,
    exclude: Box<[Box<str>]>,
}

impl Rule {
    #[inline]
    fn applies(&self, url: &str, rtype: u16, third: bool, page_host: &str) -> bool {
        if let Some(t) = self.types {
            if t & rtype == 0 {
                return false;
            }
        }
        if let Some(p) = self.party {
            if p != third {
                return false;
            }
        }
        if !self.include.is_empty() && !host_parents(page_host).any(|h| in_sorted(&self.include, h)) {
            return false;
        }
        if !self.exclude.is_empty() && host_parents(page_host).any(|h| in_sorted(&self.exclude, h)) {
            return false;
        }
        self.pattern.as_ref().is_none_or(|p| p.is_match(url))
    }
}

/// `||host^` rules: `None` means "a rule without options" (always applies).
type DomainRules = FxHashMap<Box<str>, Option<Vec<Rule>>>;

#[derive(Debug, Default)]
struct RuleSet {
    domains: DomainRules,
    index: FxHashMap<Box<str>, Vec<Rule>>,
    any: Vec<Rule>,
}

impl RuleSet {
    fn matches(&self, url: &str, host: &str, rtype: u16, third: bool, page_host: &str, url_tokens: &[&str]) -> bool {
        for h in host_parents(host) {
            if let Some(rules) = self.domains.get(h) {
                match rules {
                    None => return true,
                    Some(rs) => {
                        if rs.iter().any(|r| r.applies(url, rtype, third, page_host)) {
                            return true;
                        }
                    }
                }
            }
        }
        for tok in url_tokens {
            if let Some(rs) = self.index.get(*tok) {
                if rs.iter().any(|r| r.applies(url, rtype, third, page_host)) {
                    return true;
                }
            }
        }
        self.any.iter().any(|r| r.applies(url, rtype, third, page_host))
    }
}

/// Cosmetic selectors that make a rule unsupported (procedural / scriptlet syntax).
const UNSUPPORTED_COSMETIC: [&str; 9] = [
    ":-abp-", ":has-text", ":style(", ":remove", ":matches-", ":upward", ":xpath", ":min-text", ":watch-attr",
];

/// The parsed filter lists. Build one with [`FilterEngine::add_text`], then share it (it is immutable and
/// `Send + Sync`) and call [`FilterEngine::should_block`] per request.
#[derive(Debug, Default)]
pub struct FilterEngine {
    block: RuleSet,
    allow: RuleSet,
    cosmetic: FxHashMap<Box<str>, Vec<Box<str>>>,
    cosmetic_except: FxHashMap<Box<str>, FxHashSet<Box<str>>>,
    rules: usize,
}

impl FilterEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of network rules loaded (cosmetic rules are not counted, as in the Python version).
    pub fn rule_count(&self) -> usize {
        self.rules
    }

    pub fn add_text(&mut self, text: &str) {
        for line in text.lines() {
            self.add_line(line.trim());
        }
    }

    /// Gives back the room left over from loading the lists. Call once everything has been added.
    pub fn compact(&mut self) {
        for set in [&mut self.block, &mut self.allow] {
            set.domains.values_mut().flatten().for_each(Vec::shrink_to_fit);
            set.index.values_mut().for_each(Vec::shrink_to_fit);
            set.any.shrink_to_fit();
            set.domains.shrink_to_fit();
            set.index.shrink_to_fit();
        }
        self.cosmetic.values_mut().for_each(Vec::shrink_to_fit);
        self.cosmetic.shrink_to_fit();
        self.cosmetic_except.values_mut().for_each(FxHashSet::shrink_to_fit);
        self.cosmetic_except.shrink_to_fit();
    }

    pub fn add_line(&mut self, line: &str) {
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            return;
        }
        if let Some((hosts, sel)) = line.split_once("#@#") {
            for h in hosts.split(',').filter(|h| !h.is_empty()) {
                self.cosmetic_except.entry(h.trim().into()).or_default().insert(sel.into());
            }
            return;
        }
        if let Some((hosts, sel)) = line.split_once("##") {
            if hosts.is_empty()
                || sel.starts_with("+js")
                || sel.starts_with('^')
                || UNSUPPORTED_COSMETIC.iter().any(|u| sel.contains(u))
            {
                return; // generic hiding is too heavy to inject everywhere; scriptlets aren't supported
            }
            for h in hosts.split(',').map(str::trim).filter(|h| !h.is_empty()) {
                if !h.starts_with('~') {
                    self.cosmetic.entry(h.into()).or_insert_with(one).push(sel.into());
                }
            }
            return;
        }
        if line.contains("#?#") || line.contains("#$#") || line.contains("#%#") {
            return;
        }
        let exception = line.starts_with("@@");
        let line = if exception { &line[2..] } else { line };
        let (pattern, opts) = line.rsplit_once('$').unwrap_or((line, ""));

        let mut types: Option<u16> = None;
        let mut party: Option<bool> = None;
        let mut include: Vec<Box<str>> = Vec::new();
        let mut exclude: Vec<Box<str>> = Vec::new();
        for opt in opts.split(',').map(str::trim).filter(|o| !o.is_empty()) {
            let neg = opt.starts_with('~');
            let name = if neg { &opt[1..] } else { opt };
            let (name, value) = name.split_once('=').unwrap_or((name, ""));
            if !known_option(name) {
                return;
            }
            match name {
                "domain" => {
                    for d in value.split('|') {
                        let bare: Box<str> = d.trim_start_matches('~').into();
                        if d.starts_with('~') { exclude.push(bare) } else { include.push(bare) }
                    }
                }
                "third-party" | "3p" => party = Some(!neg),
                "first-party" | "1p" => party = Some(neg),
                "match-case" | "important" | "all" => {}
                _ => {
                    let bit = ResourceType::from_option(name).expect("known type").bit();
                    types = Some(if neg { types.unwrap_or(ALL_TYPES) & !bit } else { types.unwrap_or(0) | bit });
                }
            }
        }
        if pattern.len() > 2 && pattern.starts_with('/') && pattern.ends_with('/') {
            return; // raw regex rules are rare and expensive; skip
        }
        let pattern = pattern.to_lowercase();
        if (pattern.is_empty() || pattern == "*" || pattern == "|" || pattern == "||")
            && include.is_empty()
            && exclude.is_empty()
        {
            return;
        }
        let has_opts = types.is_some() || party.is_some() || !include.is_empty() || !exclude.is_empty();
        let target = if exception { &mut self.allow } else { &mut self.block };
        for set in [&mut include, &mut exclude] {
            set.sort_unstable();
            set.dedup();
        }
        let rule = |pat: Option<Pattern>, include: Vec<Box<str>>, exclude: Vec<Box<str>>| Rule {
            pattern: pat,
            types,
            party,
            include: include.into_boxed_slice(),
            exclude: exclude.into_boxed_slice(),
        };

        if let Some(host) = simple_domain(&pattern) {
            if !has_opts {
                target.domains.insert(host.into(), None);
            } else {
                match target.domains.entry(host.into()).or_insert_with(|| Some(one())) {
                    Some(list) => list.push(rule(None, include, exclude)),
                    None => {} // an option-less rule for this host already blocks everything
                }
            }
            self.rules += 1;
            return;
        }

        let pat = if pattern.is_empty() { None } else { Some(Pattern::compile(&pattern)) };
        let r = rule(pat, include, exclude);
        let stripped: String = pattern.chars().map(|c| if matches!(c, '*' | '^' | '|') { ' ' } else { c }).collect();
        // longest token; the first one on ties (Python's max)
        let mut best: Option<&str> = None;
        for t in tokens(&stripped).filter(|t| !t.contains('%')) {
            if best.is_none_or(|b| t.len() > b.len()) {
                best = Some(t);
            }
        }
        match best {
            Some(tok) => target.index.entry(tok.into()).or_insert_with(one).push(r),
            None => target.any.push(r),
        }
        self.rules += 1;
    }

    /// Whether a request for `url` (on `host`, made by a page on `page_host`) should be blocked.
    /// Pass `page_host = ""` when the request has no first-party page.
    pub fn should_block(&self, url: &str, host: &str, rtype: ResourceType, page_host: &str) -> bool {
        let url = url.to_lowercase();
        let host = host.to_lowercase();
        let page_host = page_host.to_lowercase();
        let third = !page_host.is_empty() && base(&host) != base(&page_host);
        let bit = rtype.bit();
        let mut toks: Vec<&str> = Vec::new();
        for t in tokens(&url) {
            if !toks.contains(&t) {
                toks.push(t);
            }
        }
        if !self.block.matches(&url, &host, bit, third, &page_host, &toks) {
            return false;
        }
        !self.allow.matches(&url, &host, bit, third, &page_host, &toks)
    }

    /// A style sheet hiding the site-specific elements for `page_host`, or "" when there are none.
    pub fn hide_css(&self, page_host: &str) -> String {
        let page_host = page_host.to_lowercase();
        let mut skip: FxHashSet<&str> = FxHashSet::default();
        for h in host_parents(&page_host) {
            if let Some(s) = self.cosmetic_except.get(h) {
                skip.extend(s.iter().map(|x| &**x));
            }
        }
        let mut seen: FxHashSet<&str> = FxHashSet::default();
        let mut sels: Vec<&str> = Vec::new();
        for h in host_parents(&page_host) {
            for s in self.cosmetic.get(h).into_iter().flatten() {
                if !skip.contains(&**s) && seen.insert(s) {
                    sels.push(s);
                }
            }
        }
        if sels.is_empty() {
            return String::new();
        }
        sels.join(",\n") + " { display: none !important; }"
    }
}

/// `||[a-z0-9.-]+^?` -> the host.
fn simple_domain(p: &str) -> Option<&str> {
    let rest = p.strip_prefix("||")?;
    let host = rest.strip_suffix('^').unwrap_or(rest);
    (!host.is_empty() && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'))
        .then_some(host)
}

// ------------------------------------------------------------------------------------------- list files

fn mtime_secs(path: &Path) -> Option<u64> {
    let m = fs::metadata(path).ok()?.modified().ok()?;
    Some(m.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs())
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs()
}

fn read_lossy(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// A downloaded body is accepted only when it looks like a filter list.
pub fn looks_like_filter_list(data: &[u8]) -> bool {
    data[..data.len().min(200)].windows(8).any(|w| w == b"[Adblock") || data.starts_with(b"!")
}

type ReadyCallback = Arc<dyn Fn() + Send + Sync>;

/// Downloads/caches the lists (shared folder) and builds one engine in the background.
pub struct FilterLists {
    folder: PathBuf,
    engine: RwLock<Option<Arc<FilterEngine>>>,
    updated: AtomicU64,
    loading: AtomicBool,
    on_ready: Mutex<Option<ReadyCallback>>,
}

impl FilterLists {
    pub fn new(folder: impl Into<PathBuf>) -> Arc<FilterLists> {
        let folder = folder.into();
        let _ = fs::create_dir_all(&folder);
        Arc::new(FilterLists {
            folder,
            engine: RwLock::new(None),
            updated: AtomicU64::new(0),
            loading: AtomicBool::new(false),
            on_ready: Mutex::new(None),
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The current engine, or `None` until the first load finishes. Cheap: clone of an `Arc`.
    pub fn engine(&self) -> Option<Arc<FilterEngine>> {
        self.engine.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Replaces the engine (for tests, or an engine built elsewhere).
    pub fn set_engine(&self, engine: Option<Arc<FilterEngine>>) {
        *self.engine.write().unwrap_or_else(|e| e.into_inner()) = engine;
    }

    /// Newest modification time of the folder's `*.txt` files after the last load, in Unix seconds (0 = never).
    pub fn updated(&self) -> u64 {
        self.updated.load(Ordering::Relaxed)
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Acquire)
    }

    /// Called (on the loader thread) whenever a load finishes, successful or not.
    pub fn set_on_ready(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_ready.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
    }

    /// Starts a background load (refreshing stale or, with `force_download`, all lists). Does nothing if a
    /// load is already running.
    pub fn load(self: &Arc<Self>, force_download: bool) {
        if self.loading.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let me = Arc::clone(self);
        std::thread::spawn(move || me.work(force_download));
    }

    /// Same as [`load`](Self::load) but on the calling thread; returns once the engine is built.
    pub fn load_blocking(&self, force_download: bool) {
        if self.loading.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        self.work(force_download);
    }

    fn work(&self, force: bool) {
        struct Done<'a>(&'a FilterLists);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.loading.store(false, Ordering::Release);
                let cb = self.0.on_ready.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if let Some(cb) = cb {
                    cb();
                }
            }
        }
        let _done = Done(self);

        for (name, urls) in LISTS {
            let path = self.folder.join(name);
            let stale = mtime_secs(&path).is_none_or(|m| now_secs().saturating_sub(m) > REFRESH_SECONDS);
            if !(force || stale) {
                continue;
            }
            for url in urls {
                let Ok(data) = crate::http::get(url, u64::MAX) else {
                    continue; // try the mirror; otherwise keep the cached copy until next start
                };
                if looks_like_filter_list(&data) {
                    let tmp = path.with_extension("tmp");
                    if fs::write(&tmp, &data).is_ok() && fs::rename(&tmp, &path).is_ok() {
                        break;
                    }
                }
            }
        }
        self.set_engine(Some(Arc::new(self.build_engine())));
        let newest = fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "txt"))
            .filter_map(|p| mtime_secs(&p))
            .max()
            .unwrap_or(0);
        self.updated.store(newest, Ordering::Relaxed);
    }

    /// Builds an engine from the cached files (no downloads).
    pub fn build_engine(&self) -> FilterEngine {
        let mut engine = FilterEngine::new();
        for name in LISTS.iter().map(|(n, _)| *n).chain([CUSTOM_LIST]) {
            if let Some(text) = read_lossy(&self.folder.join(name)) {
                engine.add_text(&text);
            }
        }
        engine.compact();
        engine
    }
}

// ------------------------------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use ResourceType::*;

    fn engine() -> FilterEngine {
        let mut e = FilterEngine::new();
        e.add_text(
            "! comment
||ads.example^
||tracker.example^$third-party
/adscript.js$script
@@||ads.example/allowed/*
example.org##.sponsored
example.org#@#.sponsored-ok
||weird.example^$redirect=noop.js
",
        );
        e
    }

    #[test]
    fn extensions_test_cases() {
        let e = engine();
        assert!(e.should_block("https://ads.example/x.js", "ads.example", Script, "news.test"), "listed ad domain");
        assert!(e.should_block("https://cdn.ads.example/x.js", "cdn.ads.example", Script, "news.test"), "subdomains");
        assert!(!e.should_block("https://ads.example/allowed/a.js", "ads.example", Script, "news.test"), "exception");
        assert!(e.should_block("https://tracker.example/p", "tracker.example", Image, "news.test"));
        assert!(!e.should_block("https://tracker.example/p", "tracker.example", Image, "tracker.example"));
        assert!(e.should_block("https://x.test/adscript.js", "x.test", Script, "x.test"), "type option");
        assert!(!e.should_block("https://x.test/adscript.js", "x.test", Image, "x.test"));
        assert!(!e.should_block("https://weird.example/a", "weird.example", Script, "news.test"), "unsupported opt");
        assert!(!e.should_block("https://cdn.test/app.js", "cdn.test", Script, "news.test"), "ordinary request");
        assert!(e.hide_css("www.example.org").contains(".sponsored"));
        assert_eq!(e.hide_css("other.test"), "");
        assert_eq!(e.rule_count(), 4);
    }

    #[test]
    fn browser_part_engine() {
        let mut e = FilterEngine::new();
        e.add_text("/adserver/*$script\n127.0.0.1##.ad-box\n");
        assert!(e.should_block("http://127.0.0.1:8000/adserver/x.js", "127.0.0.1", Script, "127.0.0.1"));
        assert!(!e.should_block("http://127.0.0.1:8000/adserver/x.png", "127.0.0.1", Image, "127.0.0.1"));
        assert_eq!(e.hide_css("127.0.0.1"), ".ad-box { display: none !important; }");
    }

    #[test]
    fn domain_options_and_exceptions() {
        let mut e = FilterEngine::new();
        e.add_text(
            "/banner/*$domain=site.com|~shop.site.com
||cdn.example^$domain=news.com
@@||cdn.example/ok^
||everything.example^$~script
/pixel.gif$image,first-party
|https://start.example/x|
",
        );
        assert!(e.should_block("https://img.net/banner/1.png", "img.net", Image, "www.site.com"));
        assert!(!e.should_block("https://img.net/banner/1.png", "img.net", Image, "shop.site.com"));
        assert!(!e.should_block("https://img.net/banner/1.png", "img.net", Image, "other.com"));
        assert!(e.should_block("https://cdn.example/a.js", "cdn.example", Script, "news.com"));
        assert!(!e.should_block("https://cdn.example/a.js", "cdn.example", Script, "blog.com"));
        assert!(!e.should_block("https://cdn.example/ok/a.js", "cdn.example", Script, "news.com"));
        assert!(e.should_block("https://everything.example/a.png", "everything.example", Image, "x.com"));
        assert!(!e.should_block("https://everything.example/a.js", "everything.example", Script, "x.com"));
        assert!(!e.should_block("https://everything.example/", "everything.example", Document, "x.com"));
        assert!(e.should_block("https://a.co.uk/pixel.gif", "a.co.uk", Image, "www.a.co.uk"));
        assert!(!e.should_block("https://a.co.uk/pixel.gif", "a.co.uk", Image, "b.co.uk"));
        assert!(e.should_block("https://start.example/x", "start.example", Other, ""));
        assert!(!e.should_block("https://start.example/xy", "start.example", Other, ""));
        assert!(!e.should_block("http://start.example/x", "start.example", Other, ""));
    }

    #[test]
    fn unsupported_rules_are_skipped() {
        let mut e = FilterEngine::new();
        e.add_text(
            "/ads[0-9]+/
##.generic
site.com##+js(foo)
site.com##.x:has-text(Ad)
site.com#?#.y
||a.com^$csp=script-src
*
||
",
        );
        assert_eq!(e.rule_count(), 0);
        assert_eq!(e.hide_css("site.com"), "");
    }

    #[test]
    fn pattern_semantics() {
        let m = |p: &str, u: &str| Pattern::compile(p).is_match(u);
        assert!(m("||ads.example^", "https://ads.example/x"));
        assert!(m("||ads.example^", "https://ads.example"));
        assert!(m("||ads.example^", "https://x.ads.example:8080/"));
        assert!(!m("||ads.example^", "https://badads.example/"));
        assert!(!m("||ads.example^", "https://ads.example.com/"));
        assert!(!m("||ads.example^", "https://x.com/?u=ads.example"));
        assert!(m("/ad/*/img^", "https://x.com/ad/1/2/img?x"));
        assert!(!m("/ad/*/img^", "https://x.com/ad/1/2/imgs"));
        assert!(m("ads*.js|", "https://x.com/ads/a.js"));
        assert!(!m("ads*.js|", "https://x.com/ads/a.js?v=1"));
        assert!(m("ad*.js*.js|", "https://x/adx.js.js"));
        assert!(m("ads*", "https://ads"));
        assert!(m("|", ""));
        assert!(!m("|", "https://a"));
    }

    #[test]
    fn cosmetic_exceptions_and_parents() {
        let mut e = FilterEngine::new();
        e.add_text("example.com,~shop.example.com##.ad\nexample.com##.ad\nsub.example.com##.banner\nsub.example.com#@#.ad\n");
        assert_eq!(e.hide_css("www.example.com"), ".ad { display: none !important; }");
        assert_eq!(e.hide_css("sub.example.com"), ".banner { display: none !important; }");
        assert_eq!(e.hide_css("x.SUB.example.com"), ".banner { display: none !important; }");
    }

    #[test]
    fn helpers() {
        assert_eq!(host_parents("a.b.example.com").collect::<Vec<_>>(), ["a.b.example.com", "b.example.com", "example.com"]);
        assert_eq!(host_parents("localhost").count(), 0);
        assert_eq!(base("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(base("www.example.com"), "example.com");
        assert_eq!(base("example"), "example");
        let allow = vec!["example.com".to_string()];
        assert!(paused_on("www.Example.com", &allow));
        assert!(!paused_on("example.org", &allow));
        assert!(!paused_on("", &allow));
        assert!(looks_like_filter_list(b"[Adblock Plus 2.0]\n"));
        assert!(looks_like_filter_list(b"! Title"));
        assert!(!looks_like_filter_list(b"<html>"));
    }

    #[test]
    fn lists_from_folder() {
        let dir = std::env::temp_dir().join(format!("netfilter-adblock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let lists = FilterLists::new(&dir);
        assert!(lists.engine().is_none());
        // fresh cached copies are not re-downloaded
        fs::write(dir.join("easylist.txt"), "[Adblock Plus 2.0]\n||ads.example^\n").unwrap();
        fs::write(dir.join("easyprivacy.txt"), "! privacy\n||track.example^\n").unwrap();
        fs::write(dir.join(CUSTOM_LIST), "||mine.example^\n").unwrap();
        lists.load_blocking(false);
        let e = lists.engine().expect("engine built");
        assert_eq!(e.rule_count(), 3);
        assert!(e.should_block("https://mine.example/", "mine.example", Script, "a.com"));
        assert!(lists.updated() > 0);
        assert!(!lists.is_loading());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Downloads the real lists over the network: `cargo test -p netfilter -- --ignored`.
    #[test]
    #[ignore]
    fn real_lists_download() {
        let dir = std::env::temp_dir().join(format!("netfilter-real-{}", std::process::id()));
        let lists = FilterLists::new(&dir);
        let t = std::time::Instant::now();
        lists.load_blocking(true);
        let e = lists.engine().unwrap();
        eprintln!("{} rules, loaded in {:?}", e.rule_count(), t.elapsed());
        let mut big: Vec<(usize, &str)> = e.block.index.iter().map(|(k, v)| (v.len(), &**k)).collect();
        big.sort();
        let t = std::time::Instant::now();
        let mut n = 0;
        for i in 0..20_000 {
            let url = format!("https://cdn.site{i}.com/assets/app-{i}.js?v=3&utm_source=x");
            n += e.should_block(&url, &format!("cdn.site{i}.com"), Script, "news.example.com") as u32;
        }
        eprintln!("20k checks in {:?} ({} blocked)", t.elapsed(), n);
        assert!(e.should_block("https://www.google-analytics.com/analytics.js", "www.google-analytics.com", Script, "news.example.com"));
        assert!(e.should_block("https://securepubads.g.doubleclick.net/tag/js/gpt.js", "securepubads.g.doubleclick.net", Script, "news.example.com"));
        let _ = fs::remove_dir_all(&dir);
    }
}
