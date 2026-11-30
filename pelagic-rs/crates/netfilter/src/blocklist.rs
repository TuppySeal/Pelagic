//! Domain blocking in the style of Pi-hole: whole domains (and their subdomains) never load, in pages or as parts
//! of pages. Separate from the ad blocker: it works when the ad blocker is off or paused on a site.
//!
//! Per-profile settings live in the app and are passed in as [`DomainSettings`]:
//!   `enabled`          on/off (default on; does nothing until a domain or list is added)
//!   `blocked_domains`  domains typed by the user, e.g. `["example.com", "ads.example.net"]`
//!   `allowed_domains`  never blocked, even when a list has them (Pi-hole's allowlist)
//!   `blocklist_urls`   hosts-format or plain domain lists to download, e.g. StevenBlack's hosts file
//!
//! Downloaded lists are cached in a shared folder ([`Lists`]) and refreshed every few days.
//! Lines can be `example.com`, `*.example.com`, `||example.com^`, `0.0.0.0 example.com` or
//! `127.0.0.1 example.com`; `#` and `!` start comments. Blocking a domain also blocks every subdomain of it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use rustc_hash::FxHashSet;
use sha2::{Digest, Sha256};

pub const REFRESH_SECONDS: u64 = 3 * 24 * 3600;
pub const MAX_LIST_BYTES: u64 = 64 * 1024 * 1024;
/// Shown in the settings dialog; nothing is downloaded until the user adds one.
pub const SUGGESTED_LISTS: [(&str, &str); 3] = [
    (
        "StevenBlack unified hosts (ads and malware)",
        "https://raw.githubusercontent.com/StevenBlack/hosts/master/hosts",
    ),
    ("OISD small", "https://small.oisd.nl/domainswild"),
    (
        "Hagezi Multi Light",
        "https://raw.githubusercontent.com/hagezi/dns-blocklists/main/domains/light.txt",
    ),
];

const SKIP: [&str; 12] = [
    "localhost", "localhost.localdomain", "local", "broadcasthost", "ip6-localhost", "ip6-loopback", "0.0.0.0",
    "ip6-localnet", "ip6-mcastprefix", "ip6-allnodes", "ip6-allrouters", "ip6-allhosts",
];

/// A set of domains; shared between the loader and every profile's blocker.
pub type DomainSet = FxHashSet<String>;

/// `^(?:\d{1,3}(?:\.\d{1,3}){3}|[0-9a-f:]+:[0-9a-f:]*)$`: an IPv4 or (roughly) IPv6 address.
fn is_addr(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() == 4 && parts.iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit())) {
        return true;
    }
    // [0-9a-f:]+:[0-9a-f:]*  ==  only lower-case hex digits and colons, with a colon after the first character
    s.len() >= 2
        && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b':')
        && s[1..].contains(':')
}

/// `^(?=.{1,253}$)([a-z0-9_](?:[a-z0-9_-]{0,61}[a-z0-9_])?\.)*[a-z0-9-]{1,63}$`
fn is_domain(s: &str) -> bool {
    if s.is_empty() || s.chars().count() > 253 {
        return false;
    }
    let labels: Vec<&str> = s.split('.').collect();
    let (last, inner) = labels.split_last().unwrap();
    let last_ok = (1..=63).contains(&last.len()) && last.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    last_ok
        && inner.iter().all(|l| {
            let b = l.as_bytes();
            let edge = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_';
            (1..=63).contains(&b.len())
                && edge(b[0])
                && edge(b[b.len() - 1])
                && b.iter().all(|&c| edge(c) || c == b'-')
        })
}

/// The host of a pasted address (`https://user@www.x.org:8080/path` -> `www.x.org`), lower-cased.
fn url_host(s: &str) -> String {
    let after = s.split_once("://").map(|(_, r)| r).unwrap_or("");
    let auth = after.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = auth.rsplit_once('@').map(|(_, h)| h).unwrap_or(auth);
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    host.to_lowercase()
}

/// One list line -> a bare lower-case domain, or `None` for comments, addresses and junk.
pub fn parse_domain(line: &str) -> Option<String> {
    let line = line.split('#').next().unwrap_or("").trim().to_lowercase();
    if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
        return None;
    }
    let parts: Vec<&str> = line.split_whitespace().collect();
    let mut d: String = if parts.len() >= 2 && is_addr(parts[0]) {
        parts[1].to_string() // hosts file: "0.0.0.0 ads.example.com"
    } else if parts.len() != 1 {
        return None;
    } else {
        line.clone()
    };
    if d.contains("://") {
        d = url_host(&d); // a pasted address: keep its host
    }
    let mut s: &str = &d;
    s = s.strip_prefix("||").unwrap_or(s);
    s = s.strip_suffix('^').unwrap_or(s);
    s = s.strip_prefix("*.").unwrap_or(s);
    s = s.strip_prefix('.').unwrap_or(s);
    s = s.trim_end_matches('.');
    if SKIP.contains(&s) || is_addr(s) || !is_domain(s) || !s.contains('.') {
        return None;
    }
    Some(s.to_string())
}

pub fn parse_text(text: &str) -> DomainSet {
    text.lines().filter_map(parse_domain).collect()
}

/// `a.b.c` -> `a.b.c`, `b.c`, `c` (lower-cased, trailing dots removed).
fn parents(host: &str) -> impl Iterator<Item = String> {
    let host = host.to_lowercase().trim_end_matches('.').to_string();
    let mut rest = Some(host);
    std::iter::from_fn(move || {
        let h = rest.take().filter(|h| !h.is_empty())?;
        rest = Some(h.split_once('.').map(|(_, r)| r.to_string()).unwrap_or_default());
        Some(h)
    })
}

/// Cache file for a list address: `list-<first 16 hex digits of sha256(url)>.txt`.
pub fn cache_name(url: &str) -> String {
    let digest = Sha256::digest(url.as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("list-{hex}.txt")
}

type ReadyCallback = Arc<dyn Fn() + Send + Sync>;

/// Downloaded blocklists (shared by all profiles): url -> set of domains, built off the UI thread.
pub struct Lists {
    folder: PathBuf,
    domains: RwLock<HashMap<String, Arc<DomainSet>>>,
    errors: RwLock<HashMap<String, String>>,
    loading: AtomicBool,
    on_ready: Mutex<Option<ReadyCallback>>,
}

impl Lists {
    pub fn new(folder: impl Into<PathBuf>) -> Arc<Lists> {
        let folder = folder.into();
        let _ = fs::create_dir_all(&folder);
        Arc::new(Lists {
            folder,
            domains: RwLock::new(HashMap::new()),
            errors: RwLock::new(HashMap::new()),
            loading: AtomicBool::new(false),
            on_ready: Mutex::new(None),
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The domains of one list, once loaded.
    pub fn domains(&self, url: &str) -> Option<Arc<DomainSet>> {
        self.domains.read().unwrap_or_else(|e| e.into_inner()).get(url).cloned()
    }

    /// Download errors of the last load: url -> message (the cached copy, if any, is still used).
    pub fn errors(&self) -> HashMap<String, String> {
        self.errors.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Acquire)
    }

    /// Called (on the loader thread) whenever a load finishes. Profiles should then `refresh` their blocker.
    pub fn set_on_ready(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_ready.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(f));
    }

    /// Loads `urls` in the background, downloading stale (or, with `force_download`, all) ones. The loaded set
    /// replaces the previous one. Does nothing if a load is already running.
    pub fn load(self: &Arc<Self>, urls: &[String], force_download: bool) {
        if self.loading.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let me = Arc::clone(self);
        let urls = urls.to_vec();
        std::thread::spawn(move || me.work(&urls, force_download));
    }

    /// Same as [`load`](Self::load) on the calling thread.
    pub fn load_blocking(&self, urls: &[String], force_download: bool) {
        if self.loading.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        self.work(urls, force_download);
    }

    fn work(&self, urls: &[String], force: bool) {
        struct Done<'a>(&'a Lists);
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

        let mut found = HashMap::new();
        let mut errors = HashMap::new();
        for url in urls {
            let path = self.folder.join(cache_name(url));
            let stale = fs::metadata(&path)
                .and_then(|m| m.modified())
                .map(|t| SystemTime::now().duration_since(t).unwrap_or(Duration::ZERO).as_secs() > REFRESH_SECONDS)
                .unwrap_or(true);
            if force || stale {
                let res = crate::http::get(url, MAX_LIST_BYTES + 1).and_then(|data| {
                    if data.len() as u64 > MAX_LIST_BYTES {
                        return Err("the list is too big".to_string());
                    }
                    let tmp = path.with_extension("tmp");
                    fs::write(&tmp, &data).and_then(|_| fs::rename(&tmp, &path)).map_err(|e| e.to_string())
                });
                if let Err(e) = res {
                    errors.insert(url.clone(), e); // keep the cached copy, if any
                }
            }
            if let Ok(bytes) = fs::read(&path) {
                found.insert(url.clone(), Arc::new(parse_text(&String::from_utf8_lossy(&bytes))));
            }
        }
        *self.domains.write().unwrap_or_else(|e| e.into_inner()) = found;
        *self.errors.write().unwrap_or_else(|e| e.into_inner()) = errors;
    }

    /// Puts a parsed list in place without downloading (tests, or lists obtained elsewhere).
    pub fn insert(&self, url: &str, domains: DomainSet) {
        self.domains.write().unwrap_or_else(|e| e.into_inner()).insert(url.to_string(), Arc::new(domains));
    }
}

/// A profile's domain-blocking settings, owned by the app's settings store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainSettings {
    pub enabled: bool,
    pub blocked_domains: Vec<String>,
    pub allowed_domains: Vec<String>,
    pub blocklist_urls: Vec<String>,
}

impl Default for DomainSettings {
    fn default() -> Self {
        DomainSettings { enabled: true, blocked_domains: Vec::new(), allowed_domains: Vec::new(), blocklist_urls: Vec::new() }
    }
}

fn parsed_set(items: &[String]) -> HashSet<String> {
    items.iter().filter_map(|x| parse_domain(x)).collect()
}

/// Per-profile view of the blocklist. Rebuilt when the settings or lists change ([`refresh`](Self::refresh));
/// checks are set lookups. List domains are shared with [`Lists`], not copied.
#[derive(Debug, Default, Clone)]
pub struct DomainBlocker {
    enabled: bool,
    mine: HashSet<String>,
    lists: Vec<Arc<DomainSet>>,
    allowed: HashSet<String>,
    urls: Vec<String>,
}

impl DomainBlocker {
    /// Builds the blocker for `settings`. Call `lists.load(blocker.urls(), false)` afterwards when `urls()` is not
    /// empty, as the Python version does on construction.
    pub fn new(settings: &DomainSettings, lists: &Lists) -> DomainBlocker {
        let mut b = DomainBlocker::default();
        b.refresh(settings, lists);
        b
    }

    /// The non-empty list addresses from the last refresh.
    pub fn urls(&self) -> &[String] {
        &self.urls
    }

    pub fn refresh(&mut self, settings: &DomainSettings, lists: &Lists) {
        self.enabled = settings.enabled;
        self.urls = settings.blocklist_urls.iter().filter(|u| !u.is_empty()).cloned().collect();
        self.mine = parsed_set(&settings.blocked_domains);
        self.lists = self.urls.iter().filter_map(|u| lists.domains(u)).collect();
        self.allowed = parsed_set(&settings.allowed_domains);
    }

    /// Refreshes and (re)loads the lists in the background.
    pub fn update_lists(&mut self, settings: &DomainSettings, lists: &Arc<Lists>, force: bool) {
        self.refresh(settings, lists);
        lists.load(&self.urls, force);
    }

    fn is_blocked(&self, h: &str) -> bool {
        self.mine.contains(h) || self.lists.iter().any(|l| l.contains(h))
    }

    /// The blocked domain that covers `host`, or `None`. The allow list wins over any blocked parent.
    pub fn match_host(&self, host: &str) -> Option<String> {
        if host.is_empty() || !self.enabled || (self.mine.is_empty() && self.lists.iter().all(|l| l.is_empty())) {
            return None;
        }
        let mut hit = None;
        for h in parents(host) {
            if self.allowed.contains(&h) {
                return None;
            }
            if hit.is_none() && self.is_blocked(&h) {
                hit = Some(h);
            }
        }
        hit
    }

    /// Blocks `domain` (a domain or a pasted address): updates `settings` and refreshes. Returns the domain added.
    pub fn add(&mut self, settings: &mut DomainSettings, lists: &Lists, domain: &str) -> Option<String> {
        let d = parse_domain(domain)?;
        settings.blocked_domains.retain(|x| parse_domain(x).as_deref() != Some(&d));
        settings.blocked_domains.push(d.clone());
        settings.allowed_domains.retain(|x| parse_domain(x).as_deref() != Some(&d));
        self.refresh(settings, lists);
        Some(d)
    }

    /// Unblocks `domain`: drops it from the user's list, and allows it if a downloaded list still has it.
    pub fn remove(&mut self, settings: &mut DomainSettings, lists: &Lists, domain: &str) {
        let d = parse_domain(domain).unwrap_or_else(|| domain.to_string());
        settings.blocked_domains.retain(|x| parse_domain(x).as_deref() != Some(&d));
        self.refresh(settings, lists);
        if self.match_host(&d).is_some() {
            settings.allowed_domains.push(d);
            self.refresh(settings, lists);
        }
    }

    /// (domains the user typed, domains from downloaded lists)
    pub fn counts(&self) -> (usize, usize) {
        (self.mine.len(), self.lists.iter().map(|l| l.len()).sum())
    }
}

// ------------------------------------------------------------ the page shown instead of a blocked site

/// The action of a link on the blocked page, from the page URL's query (`pelagic=blocked-back` /
/// `pelagic=blocked-unblock`).
pub fn parse_action(query: &str) -> Option<&'static str> {
    let q = query.strip_prefix('?').unwrap_or(query);
    let act = q
        .split('&')
        .filter_map(|p| p.split_once('='))
        .filter(|(k, _)| *k == "pelagic")
        .last()
        .map(|(_, v)| v)?;
    match act {
        "blocked-back" => Some("blocked-back"),
        "blocked-unblock" => Some("blocked-unblock"),
        _ => None,
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// The "This site is blocked" page for a navigation to `host` covered by the blocked `domain`.
pub fn build_page(host: &str, domain: &str) -> String {
    let host = escape(host);
    let dom = escape(domain);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Blocked: {host}</title><style>
body{{margin:0;background:#16222e;color:#e8eef4;font:15px/1.55 "Segoe UI",system-ui,sans-serif}}
main{{max-width:620px;margin:12vh auto 0;padding:0 24px}}
.icon{{font-size:46px;line-height:1}} h1{{font-size:26px;font-weight:600;margin:14px 0 10px}}
p{{margin:0 0 14px;color:#b9c7d4}} .host{{font-weight:600;color:#fff;word-break:break-all}}
.row{{display:flex;gap:12px;align-items:center;margin-top:26px;flex-wrap:wrap}}
a.b{{background:#3d8bd9;color:#fff;padding:9px 18px;border-radius:6px;text-decoration:none;font-weight:600}}
a.l{{color:#9ccaf5}}
</style></head><body><main>
<div class="icon">⛔</div><h1>This site is blocked</h1>
<p><span class="host">{host}</span> is on your blocked domains list (as <b>{dom}</b>), so Pelagic didn't open it.</p>
<p>Change the list in Settings → Privacy → Blocked domains.</p>
<div class="row"><a class="b" href="?pelagic=blocked-back">Go back</a>
<a class="l" href="?pelagic=blocked-unblock">Unblock {dom}</a></div>
</main></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pd(s: &str) -> Option<String> {
        parse_domain(s)
    }

    #[test]
    fn domain_lines() {
        assert_eq!(pd("Example.COM").as_deref(), Some("example.com"));
        assert_eq!(pd("*.ads.net").as_deref(), Some("ads.net"));
        assert_eq!(pd("||t.co^").as_deref(), Some("t.co"));
        assert_eq!(pd("0.0.0.0 ads.example.com # x").as_deref(), Some("ads.example.com"));
        assert_eq!(pd("https://www.x.org/path").as_deref(), Some("www.x.org"));
        assert_eq!(pd("http://user@Host.example:8080/?q").as_deref(), Some("host.example"));
        assert_eq!(pd(":: ads.example.com").as_deref(), Some("ads.example.com"));
        assert_eq!(pd("::1 ip6-localhost"), None);
        assert_eq!(pd("_dmarc.example.com").as_deref(), Some("_dmarc.example.com"));
        assert_eq!(pd("-bad.example.com"), None);
        assert_eq!(pd("example.com."), Some("example.com".into()));
    }

    #[test]
    fn comments_addresses_and_localhost_ignored() {
        for x in ["# c", "! c", "127.0.0.1 localhost", "0.0.0.0 0.0.0.0", "10.0.0.1", "nodot", "bad domain.com", ""] {
            assert_eq!(pd(x), None, "{x:?}");
        }
    }

    #[test]
    fn addresses() {
        assert!(is_addr("10.0.0.1"));
        assert!(is_addr("::1"));
        assert!(is_addr("fe80::1"));
        assert!(is_addr("a:"));
        assert!(!is_addr(":"));
        assert!(!is_addr("example.com"));
        assert!(!is_addr("1.2.3"));
        assert!(!is_addr("1234.1.1.1"));
    }

    fn settings(blocked: &[&str]) -> DomainSettings {
        DomainSettings {
            blocked_domains: blocked.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn blocker_semantics() {
        let dir = std::env::temp_dir().join(format!("netfilter-blocklist-{}", std::process::id()));
        let lists = Lists::new(&dir);
        let mut st = settings(&["example.com"]);
        let mut db = DomainBlocker::new(&st, &lists);
        assert_eq!(db.match_host("www.Example.com").as_deref(), Some("example.com"));
        assert!(db.match_host("example.com").is_some());
        assert!(db.match_host("notexample.com").is_none());
        assert!(db.match_host("example.org").is_none());

        st.allowed_domains = vec!["safe.example.com".into()];
        db.refresh(&st, &lists);
        assert!(db.match_host("a.safe.example.com").is_none(), "never-block list wins");
        assert!(db.match_host("other.example.com").is_some());

        st.enabled = false;
        db.refresh(&st, &lists);
        assert!(db.match_host("www.example.com").is_none(), "switched off");
        st.enabled = true;
        db.refresh(&st, &lists);

        assert_eq!(db.add(&mut st, &lists, "https://bad.test/x").as_deref(), Some("bad.test"));
        assert!(st.blocked_domains.contains(&"bad.test".to_string()));
        assert!(db.match_host("x.bad.test").is_some());
        db.remove(&mut st, &lists, "bad.test");
        assert!(db.match_host("x.bad.test").is_none());
        assert!(!st.allowed_domains.contains(&"bad.test".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn downloaded_lists_and_remove_allows() {
        let dir = std::env::temp_dir().join(format!("netfilter-blocklist2-{}", std::process::id()));
        let lists = Lists::new(&dir);
        let url = "https://lists.test/hosts".to_string();
        // a fresh cached copy is used without downloading
        fs::write(dir.join(cache_name(&url)), "# hosts\n0.0.0.0 tracker.test\n0.0.0.0 ads.test\n").unwrap();
        lists.load_blocking(std::slice::from_ref(&url), false);
        assert!(lists.errors().is_empty());
        let mut st = DomainSettings { blocklist_urls: vec![url.clone()], ..Default::default() };
        let mut db = DomainBlocker::new(&st, &lists);
        assert_eq!(db.counts(), (0, 2));
        assert_eq!(db.match_host("cdn.tracker.test").as_deref(), Some("tracker.test"));
        db.remove(&mut st, &lists, "tracker.test");
        assert_eq!(st.allowed_domains, vec!["tracker.test".to_string()]);
        assert!(db.match_host("cdn.tracker.test").is_none());
        // adding takes it off the allow list again
        db.add(&mut st, &lists, "tracker.test");
        assert!(st.allowed_domains.is_empty());
        assert!(db.match_host("cdn.tracker.test").is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_and_actions() {
        let page = build_page("a<b>.test", "b.test");
        assert!(page.contains("Blocked: a&lt;b&gt;.test"));
        assert!(page.contains("href=\"?pelagic=blocked-back\""));
        assert!(page.contains("href=\"?pelagic=blocked-unblock\">Unblock b.test"));
        assert_eq!(parse_action("?pelagic=blocked-back"), Some("blocked-back"));
        assert_eq!(parse_action("x=1&pelagic=blocked-unblock"), Some("blocked-unblock"));
        assert_eq!(parse_action("pelagic=evil"), None);
        assert_eq!(cache_name("https://x").len(), "list-".len() + 16 + ".txt".len());
    }
}
