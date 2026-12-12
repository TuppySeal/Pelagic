//! Extensions/userscripts, the gallery and dark mode for websites (extensions crate).
//! Hook functions are called by features/mod.rs; see there for when each runs.
//!
//! Injection: every new tab gets the profile's loader as an initialization script (baked when the tab is made).
//! wry can't change a tab's initialization scripts later, so after a change each open tab also gets the new
//! loader through DevTools (`Page.addScriptToEvaluateOnNewDocument`), replacing the one it got before. Each loader
//! carries a generation number: the baked one waits until the document gets its first element (still before any
//! of the page's own scripts) and stands down if a newer loader already ran in that document.

use crate::App;
use crate::features::NavCheck;
use crate::pages_glue::Effect;
use crate::store::Store;
use extensions::store::{KIND_CUSTOM, KIND_STYLE};
use extensions::updates::{self, Fetch, HttpFetcher};
use extensions::{Extensions, Matcher, Requires, darkmode, editor, gallery, parse_meta, url};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

const PAGE: &str = include_str!("userscripts/page.html");
const INSTALL_BAR: &str = "ext-install";
const NOTE_BAR: &str = "ext-note";
/// Where a tab is sent instead of a .user.js address: WebView2 refuses to navigate to it, so the tab stays put.
const STAY: &str = "javascript:void(0)";

/// The last website shown in the active tab (for the extensions page's "Dark mode on <site>" and "Find scripts").
static LAST_SITE: Mutex<String> = Mutex::new(String::new());

#[derive(Default)]
pub struct State {
    exts: Option<Extensions>,
    /// Loader generation: bumped on every change.
    generation: u64,
    /// DevTools script ids of the loaders pushed into open tabs: tab -> [(generation, id)].
    pushed: HashMap<u32, Vec<(u64, String)>>,
    /// .user.js addresses being downloaded or waiting for Install / Cancel (shared with the navigation check).
    busy: Arc<Mutex<HashSet<String>>>,
    pending: Option<Pending>,
}

struct Pending {
    url: String,
    code: String,
    reqs: Requires,
}

// ------------------------------------------------------------------ loading

/// First run: bring over the Python Pelagic's extensions (read only) when this profile has none.
fn import_python_extensions(root: &Path, store: &mut Store) {
    let ours = root.join("extensions");
    if ours.join("index.json").exists() {
        return;
    }
    let Some(py) = dirs::data_local_dir().map(|d| d.join("AtlasBrowser")) else { return };
    let theirs = py.join("extensions");
    if !theirs.join("index.json").is_file() || std::fs::create_dir_all(&ours).is_err() {
        return;
    }
    let Ok(dir) = std::fs::read_dir(&theirs) else { return };
    let mut copied = false;
    for f in dir.flatten() {
        let name = f.file_name().to_string_lossy().to_string();
        let wanted = name == "index.json" || name.ends_with(".user.js") || name.ends_with(".requires.json");
        if wanted && f.path().is_file() && std::fs::copy(f.path(), ours.join(&name)).is_ok() {
            copied |= name == "index.json";
        }
    }
    if copied {
        // the per-site dark mode switches, and whether the built-in one was added (so a removal sticks)
        if let Some(Value::Object(s)) = std::fs::read_to_string(py.join("settings.json")).ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            for k in [darkmode::OFF_SITES, darkmode::ADDED] {
                if let Some(v) = s.get(k) {
                    if store.get(k).is_null() {
                        store.set(k, v.clone());
                    }
                }
            }
        }
    }
}

fn ensure_loaded(app: &mut App) {
    if app.features.userscripts.exts.is_some() {
        return;
    }
    let mut store = app.store.lock().unwrap();
    let root = store.root.clone();
    import_python_extensions(&root, &mut store);
    let mut exts = Extensions::open(&root);
    exts.native_dark = super::darkpages::native(); // (the engine darkens pages: darkpages.rs)
    let added = store.get_bool(darkmode::ADDED, false);
    if let Err(e) = darkmode::ensure_builtin(&mut exts, added) {
        eprintln!("could not add dark mode: {e}");
    }
    if !added {
        store.set(darkmode::ADDED, json!(true));
    }
    drop(store);
    app.features.userscripts.exts = Some(exts);
}

pub(crate) fn off_list(app: &App) -> Vec<String> {
    darkmode::off_sites(&app.store.lock().unwrap().get(darkmode::OFF_SITES))
}

/// The loader wrapped with its generation. `baked`: an initialization script (waits, and stands down for newer).
pub fn wrap_loader(loader: &str, generation: u64, baked: bool) -> String {
    format!(
        r#"(function () {{
  var G = {generation};
  function go() {{
    try {{ if ((window.__pelagicExtGen || 0) > G) return; window.__pelagicExtGen = G; }} catch (e) {{}}
{loader}
  }}
  if (!{baked}) return go();
  var d = document, ran = false, mo = null;
  var once = function () {{ if (ran) return; ran = true; try {{ if (mo) mo.disconnect(); }} catch (e) {{}}
    d.removeEventListener('readystatechange', once); go(); }};
  if (d.documentElement && d.documentElement.firstChild) return once();
  try {{ mo = new MutationObserver(once); mo.observe(d, {{ childList: true, subtree: true }}); }} catch (e) {{ return once(); }}
  d.addEventListener('readystatechange', once);
}})();
"#
    )
}

/// After extensions or the dark mode list changed: new tabs get the new loader, open tabs get it pushed (for their
/// next load), and tabs for which `reload(url)` is true reload.
fn changed(app: &mut App, reload: &dyn Fn(&str) -> bool) {
    ensure_loaded(app);
    let off = off_list(app);
    let st = &mut app.features.userscripts;
    st.generation += 1;
    let generation = st.generation;
    let source = wrap_loader(&st.exts.as_ref().unwrap().init_script(&off), generation, false);
    let tabs: Vec<(u32, String)> = app.tabs.iter().map(|t| (t.id, t.url.clone())).collect();
    for (id, url) in tabs {
        let old = app.features.userscripts.pushed.remove(&id).unwrap_or_default();
        let again = reload(&url);
        let ui = app.ui();
        let Some(view) = app.tab_webview(id) else { continue };
        for (_, ident) in old {
            crate::devtools::call(view, "Page.removeScriptToEvaluateOnNewDocument", &json!({"identifier": ident}), |_| {});
        }
        crate::devtools::call(view, "Page.enable", &json!({}), |_| {});
        crate::devtools::call(view, "Page.addScriptToEvaluateOnNewDocument", &json!({"source": source}), move |r| {
            if let Err(e) = &r {
                eprintln!("extensions: could not update a tab's scripts: {e}");
            }
            let ident = r.ok().and_then(|j| serde_json::from_str::<Value>(&j).ok())
                .and_then(|v| v["identifier"].as_str().map(String::from));
            ui.run(move |app| {
                if let Some(ident) = ident {
                    if generation < app.features.userscripts.generation {
                        // a newer change already replaced this one
                        if let Some(v) = app.tab_webview(id) {
                            crate::devtools::call(v, "Page.removeScriptToEvaluateOnNewDocument",
                                                  &json!({"identifier": ident}), |_| {});
                        }
                        return;
                    }
                    app.features.userscripts.pushed.entry(id).or_default().push((generation, ident));
                }
                if again {
                    if let Some(v) = app.tab_webview(id) {
                        let _ = v.reload();
                    }
                }
            });
        });
    }
    app.refresh_internal("extensions");
}

/// Reload test for pages a script (by its code before and/or after the change) runs on.
fn runs_on(codes: Vec<String>) -> impl Fn(&str) -> bool {
    let matchers: Vec<Matcher> = codes.iter().filter(|c| !c.is_empty()).map(|c| Matcher::from_meta(&parse_meta(c))).collect();
    move |url: &str| matchers.iter().any(|m| m.matches(url))
}

pub(crate) fn exts(app: &mut App) -> &mut Extensions {
    ensure_loaded(app);
    app.features.userscripts.exts.as_mut().unwrap()
}

/// After the built-in dark mode was switched on or off, or removed: with the engine drawing it, open pages change
/// at once and nothing reloads. (With the userscript, the pages it runs on reload.)
fn dark_switched(app: &mut App, code: String) {
    if super::darkpages::native() {
        changed(app, &|_| false);
        super::darkpages::refresh(app);
    } else {
        changed(app, &runs_on(vec![code]));
    }
}

fn is_builtin_dark(app: &mut App, id: &str) -> bool {
    exts(app).get(id).is_some_and(|e| e.source == darkmode::SOURCE)
}

// ------------------------------------------------------------------ hooks

pub fn start(app: &mut App) {
    ensure_loaded(app);
}

pub fn init_scripts(app: &mut App) -> Vec<String> {
    ensure_loaded(app);
    let off = off_list(app);
    let st = &app.features.userscripts;
    vec![wrap_loader(&st.exts.as_ref().unwrap().init_script(&off), st.generation, true)]
}

/// A .user.js address the install prompt takes over: https anywhere, plain http only from this computer.
pub fn is_install_url(url: &str) -> bool {
    if updates::is_userscript_url(url) {
        return true;
    }
    match url::Url::parse(url) {
        Ok(u) => u.scheme() == "http" && u.path().ends_with(".user.js")
            && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        Err(_) => false,
    }
}

pub fn nav_check(app: &mut App) -> Option<NavCheck> {
    let ui = Mutex::new(app.ui());
    let busy = app.features.userscripts.busy.clone();
    Some(Arc::new(move |tab, url: &str| {
        if !is_install_url(url) {
            return None;
        }
        if busy.lock().map(|mut b| b.insert(url.to_string())).unwrap_or(false) {
            let u = url.to_string();
            if let Ok(ui) = ui.lock() {
                ui.run(move |app| offer_install(app, tab, u));
            }
        }
        Some(STAY.into())
    }))
}

fn offer_install(app: &mut App, _tab: u32, url: String) {
    app.show_infobar(INSTALL_BAR, "Downloading the script…", &[("cancel", "Cancel")]);
    let ui = app.ui();
    std::thread::spawn(move || {
        let got = updates::fetch_with_requires(&HttpFetcher::default(), &url);
        ui.run(move |app| match got {
            Ok((code, reqs)) => confirm_install(app, url, code, reqs),
            Err(e) => {
                app.features.userscripts.busy.lock().unwrap().remove(&url);
                app.show_infobar(INSTALL_BAR, &format!("Couldn't download the script: {e}"), &[("cancel", "OK")]);
            }
        });
    });
}

/// The install prompt's text.
pub fn install_text(s: &updates::InstallSummary) -> String {
    let mut t = format!("{} {}", s.name, s.version).trim().to_string();
    if !s.description.is_empty() {
        t += &format!(": {}", clip(&s.description, 140));
    }
    t + &format!(" — Runs on: {}. Scripts can read and change the pages they run on. Only install scripts you trust.",
                 s.runs_on)
}

fn confirm_install(app: &mut App, url: String, code: String, reqs: Requires) {
    if let Some(old) = app.features.userscripts.pending.take() {
        app.features.userscripts.busy.lock().unwrap().remove(&old.url);
    }
    let summary = updates::install_summary(exts(app), &code, &url);
    let label = if summary.existing.is_some() { "Update" } else { "Install" };
    app.show_infobar(INSTALL_BAR, &install_text(&summary), &[("install", label), ("cancel", "Cancel")]);
    app.features.userscripts.pending = Some(Pending { url, code, reqs });
}

fn note(app: &App, text: &str) {
    app.show_infobar(NOTE_BAR, text, &[("ok", "OK")]);
}

pub fn infobar(app: &mut App, id: &str, cmd: &str) {
    match id {
        INSTALL_BAR => {
            app.hide_infobar(INSTALL_BAR);
            let pending = app.features.userscripts.pending.take();
            if let Some(p) = &pending {
                app.features.userscripts.busy.lock().unwrap().remove(&p.url);
            } else {
                // Cancel while downloading: let the download finish silently
                app.features.userscripts.busy.lock().unwrap().clear();
            }
            let (Some(p), "install") = (pending, cmd) else { return };
            let old_id = exts(app).by_source(&p.url).map(|e| e.id.clone());
            let old = old_id.map(|id| exts_code(app, &id));
            match exts(app).install(&p.code, &p.url, extensions::store::KIND_USERSCRIPT, Some(&p.reqs), None) {
                Ok(ext) => {
                    changed(app, &runs_on(vec![old.unwrap_or_default(), p.code.clone()]));
                    note(app, &format!("{} is installed. It runs the next time you open or reload a page it works on.",
                                       ext.name));
                }
                Err(e) => note(app, &format!("Couldn't install the script: {e}")),
            }
        }
        NOTE_BAR => app.hide_infobar(NOTE_BAR),
        _ => {}
    }
}

fn exts_code(app: &mut App, id: &str) -> String {
    let e = exts(app);
    e.get(id).cloned().map(|x| e.code(&x)).unwrap_or_default()
}

// ------------------------------------------------------------------ messages from web pages

fn clip(s: &str, n: usize) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(n).collect();
    if s.chars().count() > n { t + "…" } else { t }
}

/// GM_openInTab: (address, background) when it's a web address.
pub fn open_tab_request(msg: &Value) -> Option<(String, bool)> {
    let url = msg["url"].as_str()?.trim();
    if url.len() > 8192 {
        return None;
    }
    let u = url::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return None;
    }
    Some((u.to_string(), msg["background"].as_bool().unwrap_or(false)))
}

fn site_of(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    let h = h.trim_matches('.');
    h.strip_prefix("www.").unwrap_or(h).to_string()
}

/// The dark mode script's per-site switch: (site, off), accepted only for the site the message came from.
pub fn dark_site_request(origin: &str, msg: &Value) -> Option<(String, bool)> {
    let host = msg["host"].as_str()?;
    let off = msg["off"].as_bool()?;
    let from = url::Url::parse(origin).ok()?;
    if !matches!(from.scheme(), "http" | "https") {
        return None;
    }
    let from = site_of(from.host_str()?);
    let host = site_of(host);
    (!host.is_empty() && host == from).then_some((host, off))
}

fn set_dark_site(app: &mut App, host: &str, off: bool) {
    let list = {
        let mut store = app.store.lock().unwrap();
        let mut list = darkmode::off_sites(&store.get(darkmode::OFF_SITES));
        darkmode::set_site_off(&mut list, host, off);
        store.set(darkmode::OFF_SITES, json!(list));
        list
    };
    let js = darkmode::set_off_js(&list);
    for v in app.tabs.iter().filter_map(|t| t.view.as_ref()) {
        let _ = v.evaluate_script(&js);
    }
    changed(app, &|_| false);
    super::darkpages::refresh(app);
}

pub fn page_message(app: &mut App, _tab: u32, origin: &str, msg: &Value) -> bool {
    let cmd = msg["cmd"].as_str().unwrap_or("");
    if !matches!(cmd, "gm_open_tab" | "gm_notification" | "ext_menu" | "darkmode_site") {
        return false;
    }
    ensure_loaded(app);
    if cmd == "darkmode_site" {
        if let Some((host, off)) = dark_site_request(origin, msg) {
            set_dark_site(app, &host, off);
        }
        return true;
    }
    // the other messages come from a script's GM_* calls: it must be one of the enabled scripts
    let ext = msg["ext"].as_str().and_then(|id| exts(app).get(id)).filter(|e| e.enabled).cloned();
    let Some(ext) = ext else { return true };
    match cmd {
        "gm_open_tab" => {
            if let Some((url, background)) = open_tab_request(msg) {
                app.new_tab(Some(url), background);
            }
        }
        "gm_notification" => {
            let title = clip(msg["title"].as_str().unwrap_or(""), 80);
            let text = clip(msg["text"].as_str().unwrap_or(""), 300);
            let head = if title.is_empty() || title == ext.name { ext.name.clone() } else { format!("{} — {title}", ext.name) };
            if !text.is_empty() || !title.is_empty() {
                note(app, &format!("{head}: {text}"));
            }
        }
        _ => {} // ext_menu: the puzzle menu asks the page for its commands each time it opens
    }
    true
}

pub fn page_load(app: &mut App, tab: u32, url: &str, finished: bool) {
    if finished && app.active_tab_id() == Some(tab) {
        if let Ok(u) = url::Url::parse(url) {
            if matches!(u.scheme(), "http" | "https") && u.host_str() != Some(extensions::matching::INTERNAL_HOST) {
                *LAST_SITE.lock().unwrap() = u.host_str().unwrap_or("").to_string();
            }
        }
    }
}

pub fn tick(app: &mut App) {
    let open: HashSet<u32> = app.tabs.iter().map(|t| t.id).collect();
    app.features.userscripts.pushed.retain(|id, _| open.contains(id));
}

// ------------------------------------------------------------------ the toolbar's puzzle menu

/// What the toolbar's extensions (puzzle) menu shows for the active tab: the ad blocker's switch for the site, the
/// scripts that run on the page (on/off), the menu commands they registered (GM_registerMenuCommand), and dark mode's
/// switch for the site. The commands come from the page, so `done` runs once they arrive (or after 400 ms without).
pub fn puzzle_menu(app: &mut App, done: impl FnOnce(&mut App, Value) + Send + 'static) {
    ensure_loaded(app);
    let (tab, url, blocked) = match app.tabs.get(app.active) {
        Some(t) => (t.id, t.url.clone(), t.blocked),
        None => (0, String::new(), 0),
    };
    let web = url::Url::parse(&url).ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str() != Some(extensions::matching::INTERNAL_HOST));
    let host = web.as_ref().and_then(|u| u.host_str()).unwrap_or("").to_string();
    let (adblock, paused) = {
        let store = app.store.lock().unwrap();
        let allow: Vec<String> = store.get("adblock_allow").as_array().into_iter().flatten()
            .filter_map(|v| v.as_str().map(String::from)).collect();
        (store.get_bool("adblock", true), netfilter::adblock::paused_on(&host, &allow))
    };
    let off = off_list(app);
    let exts = app.features.userscripts.exts.as_ref().unwrap();
    let scripts: Vec<Value> = if web.is_some() && extensions::injectable_url(&url) {
        exts.items.iter().filter(|e| Matcher::from_meta(&parse_meta(&exts.code(e))).matches(&url))
            .map(|e| json!({"id": e.id, "name": e.name, "enabled": e.enabled})).collect()
    } else {
        vec![]
    };
    let names: HashMap<String, String> = exts.items.iter().filter(|e| e.enabled).map(|e| (e.id.clone(), e.name.clone())).collect();
    let site = site_of(&host);
    let data = json!({
        "host": host,
        "adblock": {"enabled": adblock, "on": !paused, "blocked": blocked},
        "scripts": scripts,
        "dark": {"show": !site.is_empty() && darkmode::enabled(exts), "site": site, "on": !darkmode::site_off(&off, &site)},
        "commands": [],
    });
    let wait = !host.is_empty() && !names.is_empty();
    let view = app.tab_webview(tab).filter(|_| wait);
    let Some(view) = view else { return done(app, data) };
    let slot: Arc<Mutex<Option<(Value, Box<dyn FnOnce(&mut App, Value) + Send>)>>> =
        Arc::new(Mutex::new(Some((data, Box::new(done)))));
    let (s1, ui) = (slot.clone(), app.ui());
    let got = view.evaluate_script_with_callback(extensions::menu_commands_js(), move |result| {
        let cmds: Vec<Value> = extensions::parse_menu_commands(&result).into_iter()
            .filter_map(|c| names.get(&c.ext_id).map(|n| json!({"ext": c.ext_id, "index": c.index,
                                                                  "label": format!("{n}: {}", clip(&c.caption, 80))})))
            .take(40).collect();
        let s1 = s1.clone();
        ui.run(move |app| {
            if let Some((mut data, f)) = s1.lock().unwrap().take() {
                data["commands"] = json!(cmds);
                f(app, data);
            }
        });
    });
    if got.is_err() {
        let taken = slot.lock().unwrap().take();
        if let Some((d, f)) = taken {
            f(app, d);
        }
        return;
    }
    app.ui().later(400, move |app| {
        if let Some((data, f)) = slot.lock().unwrap().take() {
            f(app, data); // the page didn't answer in time: no commands
        }
    });
}

/// A command from the puzzle menu, run in the tab shown now (only for an enabled script).
fn run_command(app: &mut App, ext: &str, index: usize) {
    if !exts(app).get(ext).is_some_and(|e| e.enabled) {
        return;
    }
    if let Some(id) = app.active_tab_id() {
        app.push_to_tab(id, &extensions::run_menu_command_js(ext, index));
    }
}

// ------------------------------------------------------------------ pelagic://extensions

pub fn internal_command(app: &mut App, msg: &Value) -> Option<Effect> {
    let cmd = msg["cmd"].as_str().unwrap_or("");
    if !cmd.starts_with("ext_") {
        return None;
    }
    let s = |k: &str| msg[k].as_str().unwrap_or("").to_string();
    ensure_loaded(app);
    match cmd {
        "ext_toggle" => {
            let id = s("id");
            let code = exts_code(app, &id);
            let dark = is_builtin_dark(app, &id);
            if exts(app).set_enabled(&id, msg["on"].as_bool().unwrap_or(true)).is_ok() {
                if dark {
                    dark_switched(app, code);
                } else {
                    changed(app, &runs_on(vec![code]));
                }
            }
        }
        "ext_remove" => {
            let id = s("id");
            let code = exts_code(app, &id);
            let dark = is_builtin_dark(app, &id);
            if exts(app).remove(&id).is_ok() {
                if dark {
                    dark_switched(app, code);
                } else {
                    changed(app, &runs_on(vec![code]));
                }
            }
        }
        "ext_save" => {
            let fields = editor::EditorFields {
                style: msg["style"].as_bool().unwrap_or(true),
                name: s("name"),
                sites: s("sites"),
                body: s("body"),
            };
            if fields.name.trim().is_empty() {
                note(app, "Give it a name.");
                return Some(Effect::None);
            }
            let id = s("id");
            let existing = exts(app).get(&id).cloned();
            let old = exts_code(app, &id);
            let (code, kind, src) = match &existing {
                Some(e) => {
                    let (c, k) = editor::save_edit(e, &old, &fields);
                    (c, k, e.source.clone())
                }
                None => {
                    let (c, k) = editor::result_code(&fields);
                    (c, k.to_string(), String::new())
                }
            };
            let res = exts(app).install(&code, &src, &kind, None, existing.as_ref().map(|e| e.id.as_str()));
            match res {
                Ok(_) => changed(app, &runs_on(vec![old, code])),
                Err(e) => note(app, &format!("Couldn't save: {e}")),
            }
        }
        "ext_updates" => check_updates(app),
        "ext_gallery" => {
            let file = s("file");
            let Some(entry) = gallery::entries().into_iter().find(|e| e.file == file) else { return Some(Effect::None) };
            let old = gallery::installed(exts(app), &entry).map(|e| e.id.clone()).map(|id| exts_code(app, &id));
            let res = if s("action") == "uninstall" {
                gallery::uninstall(exts(app), &entry)
            } else {
                gallery::install(exts(app), &entry).map(|_| ())
            };
            match res {
                Ok(()) => changed(app, &runs_on(vec![old.unwrap_or_default(), entry.code.clone()])),
                Err(e) => note(app, &format!("Couldn't change {}: {e}", entry.name)),
            }
        }
        "ext_gallery_all" => {
            let codes: Vec<String> = gallery::entries().into_iter().map(|e| e.code).collect();
            match gallery::install_all(exts(app)) {
                Ok(0) => {}
                Ok(_) => changed(app, &runs_on(codes)),
                Err(e) => note(app, &format!("Couldn't install: {e}")),
            }
        }
        "ext_run_command" => {
            let index = msg["index"].as_u64().unwrap_or(u64::MAX);
            if index < 1000 {
                run_command(app, &s("ext"), index as usize);
            }
        }
        "ext_dark_site" => {
            let host = s("host");
            if !host.is_empty() && host.len() <= 253 {
                set_dark_site(app, &host, !msg["on"].as_bool().unwrap_or(true));
            }
        }
        _ => return None,
    }
    Some(Effect::None)
}

fn check_updates(app: &mut App) {
    let e = exts(app);
    if !e.items.iter().any(|x| !x.source.is_empty() && !x.source.starts_with("pelagic")) {
        note(app, "None of your scripts were installed from a website. Pelagic's own extensions update from the Gallery.");
        return;
    }
    note(app, "Checking for updates…");
    let root = app.store.lock().unwrap().root.clone();
    let ui = app.ui();
    std::thread::spawn(move || {
        let snapshot = Extensions::open(&root);
        let found = updates::check_all(&HttpFetcher::default() as &dyn Fetch, &snapshot);
        ui.run(move |app| {
            if found.is_empty() {
                note(app, "Everything is up to date.");
                return;
            }
            let mut names = vec![];
            let mut codes = vec![];
            for (id, up) in &found {
                codes.push(exts_code(app, id));
                if let Ok(Some(e)) = updates::apply_update(exts(app), id, up) {
                    names.push(e.name);
                    codes.push(up.code.clone());
                }
            }
            changed(app, &runs_on(codes));
            note(app, &format!("Updated: {}", names.join(", ")));
        });
    });
}

/// The page's data: installed scripts, the gallery, and the current site.
pub fn page_data(exts: &Extensions, off: &[String], site: &str) -> Value {
    let items: Vec<Value> = exts.items.iter().map(|e| {
        let code = exts.code(e);
        let f = editor::fields(Some(e), &code);
        json!({
            "id": e.id, "name": e.name, "version": e.version, "enabled": e.enabled, "line": e.list_line(),
            "kind": e.kind, "own": e.kind == KIND_STYLE || e.kind == KIND_CUSTOM,
            "fields": {"style": f.style, "name": f.name, "sites": f.sites, "body": f.body},
        })
    }).collect();
    let gal: Vec<Value> = gallery::entries().iter().map(|g| json!({
        "file": g.file, "icon": g.icon, "name": g.name, "description": g.description, "version": g.version,
        "more": g.more(),
        "state": match gallery::card_state(exts, g) {
            gallery::CardState::Install => "install", gallery::CardState::Update => "update", gallery::CardState::Installed => "installed" },
    })).collect();
    let host = site_of(site);
    json!({
        "items": items, "gallery": gal,
        "site": host,
        "dark": {"available": darkmode::enabled(exts), "on": !darkmode::site_off(off, &host)},
        "find": if host.is_empty() { String::new() } else { updates::greasy_fork_for(&host) },
        "findLabel": if host.is_empty() { String::new() } else { updates::base_domain(&host) },
        "getScripts": updates::GREASY_FORK,
    })
}

/// JSON safe to place inside a <script> element.
pub fn script_json(v: &Value) -> String {
    v.to_string().replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

pub fn serve(store: &Store, name: &str, query: &str) -> Option<String> {
    if name != "extensions" {
        return None;
    }
    let q = crate::pages_glue::parse_query(query);
    let site = q.get("site").cloned().unwrap_or_else(|| LAST_SITE.lock().unwrap().clone());
    let exts = Extensions::open(&store.root);
    let off = darkmode::off_sites(&store.get(darkmode::OFF_SITES));
    Some(PAGE.replace("%DATA%", &script_json(&page_data(&exts, &off, &site))))
}

pub fn agent_step(_app: &mut App, _tab: agent::TabId, _step: &agent::Step) -> Option<agent::ActionResult> {
    None
}

pub fn exit(_app: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_tab_only_web_addresses() {
        assert_eq!(open_tab_request(&json!({"url": "https://example.com/a", "background": true})),
                   Some(("https://example.com/a".into(), true)));
        assert_eq!(open_tab_request(&json!({"url": "http://x.org"})), Some(("http://x.org/".into(), false)));
        for bad in [json!({"url": "javascript:alert(1)"}), json!({"url": "file:///C:/x"}), json!({"url": 5}),
                    json!({"url": "data:text/html,x"}),
                    json!({}), json!({"url": "notaurl"})] {
            assert_eq!(open_tab_request(&bad), None, "{bad}");
        }
    }

    #[test]
    fn dark_site_only_for_the_sending_site() {
        let m = json!({"cmd": "darkmode_site", "host": "example.com", "off": true});
        assert_eq!(dark_site_request("https://www.example.com/page", &m), Some(("example.com".into(), true)));
        assert_eq!(dark_site_request("https://evil.com/", &m), None);
        assert_eq!(dark_site_request("http://pelagic.localhost/x", &json!({"host": "pelagic.localhost", "off": true}))
                       .is_some(), true, "own site only; the loader never runs there anyway");
        assert_eq!(dark_site_request("https://example.com/", &json!({"host": "example.com", "off": "yes"})), None);
        assert_eq!(dark_site_request("https://example.com/", &json!({"host": 3, "off": true})), None);
        assert_eq!(dark_site_request("file:///C:/a.html", &json!({"host": "", "off": true})), None);
    }

    #[test]
    fn install_urls() {
        assert!(is_install_url("https://update.greasyfork.org/scripts/1/A b.user.js"));
        assert!(is_install_url("http://localhost:8123/test.user.js"));
        assert!(is_install_url("http://127.0.0.1/x.user.js"));
        assert!(!is_install_url("http://example.com/x.user.js"));
        assert!(!is_install_url("https://example.com/x.js"));
        assert!(!is_install_url("file:///C:/x.user.js"));
    }

    #[test]
    fn page_json_is_script_safe() {
        let s = script_json(&json!({"a": "</script><b>", "b": "\u{2028}"}));
        assert!(!s.contains('<') && !s.contains('\u{2028}'));
        assert_eq!(serde_json::from_str::<Value>(&s).unwrap()["a"], "</script><b>");
    }

    #[test]
    fn loader_wrapper_and_internal_pages() {
        let w = wrap_loader("X();", 3, true);
        assert!(w.contains("var G = 3") && w.contains("if (!true) return go();") && w.contains("X();"));
        assert!(!extensions::injectable_url("http://pelagic.localhost/start"));
        assert!(extensions::injectable_url("http://example.com/"));
    }

    #[test]
    fn install_prompt_text() {
        let dir = std::env::temp_dir().join(format!("pelagic-us-test-{}", std::process::id()));
        let exts = Extensions::open(&dir);
        let code = "// ==UserScript==\n// @name T\n// @version 2\n// @description D\n// @match *://a.com/*\n// ==/UserScript==\n";
        let s = updates::install_summary(&exts, code, "https://x/y.user.js");
        assert_eq!(install_text(&s), "T 2: D — Runs on: *://a.com/*. Scripts can read and change the pages they run on. \
                                      Only install scripts you trust.");
        let _ = std::fs::remove_dir_all(dir);
    }
}
