//! Unsafe-site warnings (safebrowsing.py): every top-level navigation is checked against the shared threat lists;
//! a hit shows pelagic://unsafe instead. "Back to safety" goes back, "visit anyway" allows the host until the app
//! closes. Lists live in `<main data folder>/safebrowsing` (shared by all profiles) and refresh every 6 hours.

use super::main_root;
use crate::App;
use crate::features::NavCheck;
use crate::pages_glue::{Effect, parse_query};
use crate::store::INTERNAL_PREFIX;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sync::{Guard, ThreatLists};

#[derive(Default)]
pub struct SafeState {
    guard: Option<Arc<Guard>>,
    /// The blocked address each tab's warning page stands for.
    targets: Arc<Mutex<HashMap<u32, String>>>,
    last_check: Option<Instant>,
}

/// The guard (made on first use: nav checks are built for the first tab before `start`).
fn guard(app: &mut App) -> Arc<Guard> {
    if let Some(g) = &app.features.platform.safe.guard {
        return g.clone();
    }
    let (root, on) = {
        let s = app.store.lock().unwrap();
        (s.root.clone(), s.get_bool("safe_browsing", true))
    };
    let lists = ThreatLists::new(main_root(&root).join("safebrowsing"));
    let g = Arc::new(Guard::new(lists.clone()));
    g.set_enabled(on);
    // read the cached lists, then download missing/stale ones, off the UI thread
    std::thread::spawn(move || {
        lists.index();
        lists.load(false);
    });
    app.features.platform.safe.guard = Some(g.clone());
    g
}

pub fn start(app: &mut App) {
    guard(app);
}

pub fn nav_check(app: &mut App) -> NavCheck {
    let g = guard(app);
    let targets = app.features.platform.safe.targets.clone();
    Arc::new(move |tab: u32, url: &str| {
        let kind = g.check(url)?;
        targets.lock().unwrap().insert(tab, url.to_string());
        Some(warning_url(url, kind.as_str()))
    })
}

pub fn warning_url(url: &str, kind: &str) -> String {
    format!("{INTERNAL_PREFIX}unsafe?url={}&kind={}", urlencoding::encode(url), kind)
}

/// For main.rs's download handler: Some(message) when a download from `url` must be refused.
pub fn download_check(app: &mut App) -> Arc<dyn Fn(&str) -> Option<String> + Send + Sync> {
    let g = guard(app);
    Arc::new(move |url: &str| {
        let kind = g.check(url)?;
        let host = crate::intercept::host_of(url);
        Some(format!("Pelagic blocked a download from {host}: it's on public {} lists.", kind.as_str()))
    })
}

pub fn tick(app: &mut App) {
    let g = guard(app);
    g.set_enabled(app.store.lock().unwrap().get_bool("safe_browsing", true));
    let st = &mut app.features.platform.safe;
    if st.last_check.is_none_or(|t| t.elapsed() > Duration::from_secs(600)) {
        st.last_check = Some(Instant::now());
        if g.enabled() && g.lists().stale() && !g.lists().is_loading() {
            g.lists().load(false);
        }
    }
}

pub fn page(query: &str) -> String {
    let q = parse_query(query);
    let url = q.get("url").map(String::as_str).unwrap_or("");
    pages::unsafe_site_page(url, pages::UnsafeKind::from_name(q.get("kind").map(String::as_str).unwrap_or("")))
}

pub fn command(app: &mut App, cmd: &str, _msg: &Value) -> Option<Effect> {
    let tab = app.active_tab_id()?;
    // only the tab showing the warning (the one the user clicked in) may act on it
    let on_warning = app.tab_url(tab).is_some_and(|u| u.starts_with(&format!("{INTERNAL_PREFIX}unsafe")));
    match cmd {
        "unsafe_continue" => {
            // use the address remembered for this tab, never the one in the message
            let target = app.features.platform.safe.targets.lock().unwrap().get(&tab).cloned();
            if let (true, Some(target)) = (on_warning, target) {
                guard(app).allow(&target);
                if let Some(v) = app.tab_webview(tab) {
                    let _ = v.load_url(&target);
                }
            }
            Some(Effect::None)
        }
        "unsafe_back" => {
            if on_warning {
                app.push_to_tab(tab, &format!(
                    "history.length > 1 ? history.back() : location.replace('{INTERNAL_PREFIX}start')"));
            }
            Some(Effect::None)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_page_address_round_trips() {
        let u = warning_url("https://bad.test/a?b=1&c=2", "malware");
        let q = parse_query(u.split_once('?').unwrap().1);
        assert_eq!(q["url"], "https://bad.test/a?b=1&c=2");
        assert_eq!(q["kind"], "malware");
    }

    #[test]
    fn listed_hosts_are_flagged_and_allow_lasts() {
        let dir = std::env::temp_dir().join(format!("pelagic-safe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("phishing-army.txt"), "evil.test\n").unwrap();
        std::fs::write(dir.join("openphish.txt"), "https://docs.google.com/forms/bad\n").unwrap();
        std::fs::write(dir.join("urlhaus-hosts.txt"), "127.0.0.1 malware.test\n").unwrap();
        let lists = ThreatLists::new(&dir);
        lists.index();
        let g = Guard::new(lists);
        assert_eq!(g.check("https://www.evil.test/login").map(|k| k.as_str()), Some("phishing"));
        assert_eq!(g.check("http://malware.test/x.exe").map(|k| k.as_str()), Some("malware"));
        assert!(g.check("https://docs.google.com/forms/bad/view").is_some());
        assert!(g.check("https://docs.google.com/forms/good").is_none());
        g.allow("https://evil.test/");
        assert!(g.check("https://evil.test/login").is_none());
        g.set_enabled(false);
        assert!(g.check("http://malware.test/").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
