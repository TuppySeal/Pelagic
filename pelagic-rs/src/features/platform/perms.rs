//! Site permissions (sitesettings.py + the prompt in webview.py): remembered Allow/Block answers per origin in
//! `<profile>/site_permissions.json`, a pelagic://permissions page to change or reset them, and the prompt.
//!
//! A remembered Allow/Block answers at once. Otherwise the engine holds the request while an info bar asks about it,
//! naming the origin that asked (and the page it is embedded in, if another). Each request waits on its own and the
//! buttons answer exactly the one on the bar, plus any identical ones. The bar only shows over the tab that asked; if
//! that tab loads another page, closes or goes to sleep, the request is refused and nothing is remembered. Screen
//! sharing is granted (its own picker asks); kinds Pelagic doesn't list keep the engine's default.

use super::html::{esc, js, page as html_page};
use crate::pages_glue::Effect;
use crate::store::Store;
use crate::{App, Ui};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use sync::sitesettings::{EMPTY_TEXT, origin_of};
use sync::{Decision, Permission, SitePermissions};
use wry::{WebView, WebViewBuilder};

/// The info bar's id is this followed by the request's number, so a button can only answer what it was shown for.
const BAR: &str = "site-permission-";

/// A request waiting for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub id: u64,
    pub tab: u32,
    /// Who asked: the origin of the page, or of a frame inside it.
    pub origin: String,
    pub perm: Permission,
    /// The page's origin, when it isn't the one asking.
    pub inside: Option<String>,
}

#[derive(Default)]
pub struct Queue(Vec<Ask>);

impl Queue {
    pub fn add(&mut self, ask: Ask) {
        self.0.push(ask);
    }

    pub fn get(&self, id: u64) -> Option<&Ask> {
        self.0.iter().find(|a| a.id == id)
    }

    /// The oldest request of a tab.
    pub fn first_of(&self, tab: u32) -> Option<&Ask> {
        self.0.iter().find(|a| a.tab == tab)
    }

    /// Removes the requests `gone` picks, and returns them.
    pub fn take_where(&mut self, gone: impl Fn(&Ask) -> bool) -> Vec<Ask> {
        let (out, keep) = std::mem::take(&mut self.0).into_iter().partition(|a| gone(a));
        self.0 = keep;
        out
    }

    /// Removes request `id` and the others for the same origin and permission (in its own tab only, if `own_tab`).
    pub fn take_like(&mut self, id: u64, own_tab: bool) -> Vec<Ask> {
        let Some(one) = self.get(id).cloned() else { return vec![] };
        self.take_where(|a| a.origin == one.origin && a.perm == one.perm && a.inside == one.inside
            && (!own_tab || a.tab == one.tab))
    }
}

#[derive(Default)]
pub struct PermState {
    perms: Option<Arc<Mutex<SitePermissions>>>,
    waiting: Queue,
}

fn shared(app: &mut App) -> Arc<Mutex<SitePermissions>> {
    if let Some(p) = &app.features.platform.perms.perms {
        return p.clone();
    }
    let root = app.store.lock().unwrap().root.clone();
    let p = Arc::new(Mutex::new(SitePermissions::load(&root)));
    app.features.platform.perms.perms = Some(p.clone());
    p
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Allow,
    Deny,
    Ask,
}

/// What happens to `origin` asking for `perm`.
pub fn decide(perms: &SitePermissions, origin: &str, perm: Permission) -> Answer {
    match perms.get(origin, perm) {
        Decision::Allow => Answer::Allow,
        Decision::Block => Answer::Deny,
        Decision::Ask if perm.prompt_phrase().is_none() => Answer::Allow, // screen sharing: its own picker asks
        Decision::Ask if origin.starts_with("http://") || origin.starts_with("https://") => Answer::Ask,
        Decision::Ask => Answer::Deny, // pages without an origin can't be remembered
    }
}

/// How an origin reads in the question: the host for an ordinary https site, otherwise the whole of it.
fn shown(origin: &str) -> &str {
    origin.strip_prefix("https://").unwrap_or(origin)
}

pub fn question(ask: &Ask) -> String {
    let who = match &ask.inside {
        Some(page) => format!("{} (embedded in {})", shown(&ask.origin), shown(page)),
        None => shown(&ask.origin).to_string(),
    };
    ask.perm.prompt(&who).unwrap_or_default()
}

// ---------------------------------------------------------------- the engine

/// What a tab's web view needs to deal with a permission request from inside its own callbacks.
pub struct Watch {
    tab: u32,
    perms: Arc<Mutex<SitePermissions>>,
    page_url: Arc<Mutex<String>>,
    ui: Ui,
}

impl Watch {
    /// A request from `asker` (an address in the page or one of its frames): answered from memory, or queued.
    fn take(&self, id: u64, asker: &str, perm: Permission) -> Answer {
        let origin = origin_of(asker);
        let answer = self.perms.lock().map_or(Answer::Deny, |p| decide(&p, &origin, perm));
        if answer == Answer::Ask {
            let page = self.page_url.lock().map(|p| origin_of(&p)).unwrap_or_default();
            let inside = (!page.is_empty() && page != origin && page.starts_with("http")).then_some(page);
            let ask = Ask { id, tab: self.tab, origin, perm, inside };
            // (queued: this runs after any "new page" news already on its way)
            self.ui.run(move |app| asked(app, ask));
        }
        answer
    }
}

pub fn watch_for(app: &mut App, tab: u32, page_url: Arc<Mutex<String>>) -> Watch {
    Watch { tab, perms: shared(app), page_url, ui: app.ui() }
}

/// Connects a new web view's permission requests. On Windows that happens once the view exists: what is returned
/// goes to [`engine::watch`] then.
pub fn connect<'a>(builder: WebViewBuilder<'a>, watch: Watch) -> (WebViewBuilder<'a>, Option<Watch>) {
    #[cfg(windows)]
    {
        (builder, Some(watch))
    }
    #[cfg(not(windows))]
    {
        // this engine can't hold a request: it is refused now, and allowed when the page asks again
        let builder = builder.with_permission_handler(move |kind| {
            let Some(perm) = permission_of(kind) else { return wry::PermissionResponse::Default };
            let page = watch.page_url.lock().map(|p| p.clone()).unwrap_or_default();
            match watch.take(engine::next_id(), &page, perm) {
                Answer::Allow => wry::PermissionResponse::Allow,
                _ => wry::PermissionResponse::Deny,
            }
        });
        (builder, None)
    }
}

#[cfg(not(windows))]
fn permission_of(kind: wry::PermissionKind) -> Option<Permission> {
    use wry::PermissionKind as K;
    Some(match kind {
        K::Geolocation => Permission::Location,
        K::Microphone => Permission::Microphone,
        K::Camera => Permission::Camera,
        K::Notifications => Permission::Notifications,
        K::ClipboardRead => Permission::Clipboard,
        K::DisplayCapture => Permission::ScreenSharing,
        K::PointerLock => Permission::PointerLock,
        K::LocalFonts => Permission::LocalFonts,
        _ => return None,
    })
}

#[cfg(windows)]
pub mod engine {
    use super::{Answer, Watch};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use sync::{Decision, Permission};
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{GetNonDefaultPermissionSettingsCompletedHandler, PermissionRequestedEventHandler,
                       SetPermissionStateCompletedHandler, take_pwstr};
    use windows::core::{HSTRING, Interface, PWSTR};
    use wry::{WebView, WebViewExtWindows};

    type Held = (ICoreWebView2PermissionRequestedEventArgs, ICoreWebView2Deferral);

    thread_local! {
        static HELD: RefCell<HashMap<u64, Held>> = RefCell::new(HashMap::new());
    }

    pub fn next_id() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn permission_of(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<Permission> {
        Some(match kind {
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => Permission::Location,
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Permission::Microphone,
            COREWEBVIEW2_PERMISSION_KIND_CAMERA => Permission::Camera,
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => Permission::Notifications,
            COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => Permission::Clipboard,
            COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS => Permission::LocalFonts,
            _ => return None,
        })
    }

    pub fn watch(view: &WebView, watch: Watch) -> Result<(), String> {
        let core = view.webview();
        let handler = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            unsafe { args.PermissionKind(&mut kind)? };
            let Some(perm) = permission_of(kind) else { return Ok(()) };
            // Pelagic keeps the answers; an answer the engine kept would outlast "Not now" and "Reset this site"
            if let Ok(a) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                unsafe { a.SetSavesInProfile(false)? };
            }
            let mut raw = PWSTR::null();
            unsafe { args.Uri(&mut raw)? };
            let asker = take_pwstr(raw);
            let id = next_id();
            match watch.take(id, &asker, perm) {
                Answer::Allow => unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_ALLOW)? },
                Answer::Deny => unsafe { args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)? },
                Answer::Ask => {
                    let deferral = unsafe { args.GetDeferral()? };
                    HELD.with_borrow_mut(|h| h.insert(id, (args.clone(), deferral)));
                }
            }
            Ok(())
        }));
        let mut token = Default::default();
        unsafe { core.add_PermissionRequested(&handler, &mut token) }.map_err(|e| e.to_string())
    }

    /// Answers a held request. None: refused for this once.
    pub fn answer(id: u64, decision: Option<Decision>) {
        let Some((args, deferral)) = HELD.with_borrow_mut(|h| h.remove(&id)) else { return };
        let state = if decision == Some(Decision::Allow) {
            COREWEBVIEW2_PERMISSION_STATE_ALLOW
        } else {
            COREWEBVIEW2_PERMISSION_STATE_DENY
        };
        if let Err(e) = unsafe { args.SetState(state).and_then(|()| deferral.Complete()) } {
            eprintln!("could not answer a permission request: {e}");
        }
    }

    /// Earlier versions let the engine keep its own answers, including the refusal given while Pelagic was still
    /// asking; those would stop a site from ever asking again. Clears them.
    pub fn forget_engine_answers(view: &WebView) -> Result<(), String> {
        let core: ICoreWebView2_13 = view.webview().cast().map_err(|e| e.to_string())?;
        let profile: ICoreWebView2Profile4 =
            unsafe { core.Profile() }.and_then(|p| p.cast()).map_err(|e| e.to_string())?;
        let target = profile.clone();
        let listed = GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(move |status, list| {
            status?;
            let Some(list) = list else { return Ok(()) };
            let mut count = 0;
            unsafe { list.Count(&mut count)? };
            for i in 0..count {
                let setting = unsafe { list.GetValueAtIndex(i)? };
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                let mut raw = PWSTR::null();
                unsafe {
                    setting.PermissionKind(&mut kind)?;
                    setting.PermissionOrigin(&mut raw)?;
                }
                let origin = HSTRING::from(take_pwstr(raw));
                if permission_of(kind).is_none() {
                    continue; // not one of ours: the engine's own question, and its answer, stay
                }
                let done = SetPermissionStateCompletedHandler::create(Box::new(|status| status));
                unsafe { target.SetPermissionState(kind, &origin, COREWEBVIEW2_PERMISSION_STATE_DEFAULT, &done)? };
            }
            Ok(())
        }));
        unsafe { profile.GetNonDefaultPermissionSettings(&listed) }.map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
pub mod engine {
    use super::Watch;
    use std::sync::atomic::{AtomicU64, Ordering};
    use sync::Decision;
    use wry::WebView;

    pub fn next_id() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    pub fn watch(_view: &WebView, _watch: Watch) -> Result<(), String> {
        Ok(())
    }

    pub fn answer(_id: u64, _decision: Option<Decision>) {}

    pub fn forget_engine_answers(_view: &WebView) -> Result<(), String> {
        Ok(())
    }
}

/// Once per profile, on its first web view: drop the answers the engine kept under earlier versions.
pub fn first_view(app: &mut App, view: &WebView) {
    const DONE: &str = "engine_permissions_cleared";
    if app.store.lock().unwrap().get_bool(DONE, false) {
        return;
    }
    match engine::forget_engine_answers(view) {
        Ok(()) => app.store.lock().unwrap().set(DONE, json!(true)),
        Err(e) => eprintln!("could not clear the engine's saved site permissions: {e}"),
    }
}

// ---------------------------------------------------------------- the prompt

fn asked(app: &mut App, ask: Ask) {
    app.features.platform.perms.waiting.add(ask);
    refresh(app);
}

fn refuse(requests: Vec<Ask>) {
    for r in requests {
        engine::answer(r.id, None);
    }
}

/// Puts the question of the tab on screen on the info bar, or takes ours down; refuses the requests of tabs that are
/// gone or asleep. Another feature's bar is left in place: ours follows when it closes.
pub fn refresh(app: &mut App) {
    let live: HashSet<u32> = app.tabs.iter().filter(|t| t.view.is_some()).map(|t| t.id).collect();
    let state = &mut app.features.platform.perms;
    refuse(state.waiting.take_where(|a| !live.contains(&a.tab)));
    let active = app.active_tab_id();
    let wanted = active.and_then(|t| app.features.platform.perms.waiting.first_of(t));
    let showing = app.infobar_showing();
    match wanted {
        Some(ask) => {
            let bar = format!("{BAR}{}", ask.id);
            if showing != bar && (showing.is_empty() || showing.starts_with(BAR)) {
                app.show_infobar(&bar, &question(ask), &[("allow", "Allow"), ("block", "Block"), ("later", "Not now")]);
            }
        }
        None if showing.starts_with(BAR) => app.hide_infobar(&showing),
        None => {}
    }
}

/// `tab` is closing or going to sleep: what it asked is refused. Only that; the bar follows at the next
/// [`refresh`] (the tab strip may be half-way through a change here).
pub fn tab_gone(app: &mut App, tab: u32) {
    refuse(app.features.platform.perms.waiting.take_where(|a| a.tab == tab));
}

/// `tab` is showing a new page: what the old one asked is refused.
pub fn navigated(app: &mut App, tab: u32) {
    tab_gone(app, tab);
    refresh(app);
}

/// A site the user lets notify them, or use the camera or microphone, is expected to keep running: its tabs aren't
/// put to sleep on a timer.
pub fn keeps_running(app: &App, url: &str) -> bool {
    let Some(perms) = &app.features.platform.perms.perms else { return false };
    let Ok(p) = perms.lock() else { return false };
    [Permission::Notifications, Permission::Camera, Permission::Microphone].iter().any(|k| p.get(url, *k) == Decision::Allow)
}

/// A button on some info bar was pressed.
pub fn infobar(app: &mut App, id: &str, cmd: &str) {
    let Some(number) = id.strip_prefix(BAR).and_then(|n| n.parse::<u64>().ok()) else {
        refresh(app); // another bar closed: ours may be waiting
        return;
    };
    let Some(ask) = app.features.platform.perms.waiting.get(number).cloned() else {
        refresh(app); // that request is no longer waiting: its button answers nothing
        return;
    };
    let decision = match cmd {
        "allow" => Some(Decision::Allow),
        "block" => Some(Decision::Block),
        _ => None, // "Not now": refused this once, ask again next time
    };
    let answered = app.features.platform.perms.waiting.take_like(number, decision.is_none());
    if let Some(d) = decision {
        let perms = shared(app);
        let saved = perms.lock().unwrap_or_else(std::sync::PoisonError::into_inner).set(&ask.origin, ask.perm, d);
        if let Err(e) = saved {
            could_not_save(app, &e);
        }
    }
    for a in &answered {
        engine::answer(a.id, decision);
    }
    // an engine that couldn't hold the request needs the page to ask again
    if !cfg!(windows)
        && decision == Some(Decision::Allow)
        && let Some(v) = app.tab_webview(ask.tab)
    {
        let _ = v.reload();
    }
    app.refresh_internal("permissions");
    refresh(app);
}

pub fn command(app: &mut App, cmd: &str, msg: &Value) -> Option<Effect> {
    let site = msg["site"].as_str().unwrap_or("").to_string();
    let perms = shared(app);
    let mut p = perms.lock().unwrap();
    // reread: another window of this profile may have changed the file
    *p = SitePermissions::load(&app.store.lock().unwrap().root);
    let mut saved = Ok(());
    match cmd {
        "perm_set" => {
            let perm = Permission::from_key(msg["perm"].as_str().unwrap_or(""))?;
            let d = match msg["decision"].as_str().unwrap_or("") {
                "allow" => Decision::Allow,
                "block" => Decision::Block,
                _ => Decision::Ask,
            };
            if !site.is_empty() {
                // (an entry of an earlier version is a bare host, which stood for its https origin)
                let address = if site.contains("://") { site.clone() } else { format!("https://{site}/") };
                saved = p.set(&address, perm, d);
            }
        }
        "perm_reset" => saved = p.reset_site(&site),
        _ => return None,
    }
    drop(p);
    if let Err(e) = saved {
        could_not_save(app, &e);
    }
    app.refresh_internal("permissions");
    Some(Effect::None)
}

fn could_not_save(app: &App, e: &std::io::Error) {
    app.show_infobar("permission-save", &format!("Your site permissions couldn't be saved: {e}"), &[("", "OK")]);
}

pub fn page(store: &Store) -> String {
    let perms = SitePermissions::load(&store.root);
    let sites: Vec<Value> = perms.list("").iter().map(|e| json!({
        "site": e.site,
        "perms": e.permissions.iter().map(|(p, d)| json!({
            "key": p.key(), "label": p.label(),
            "decision": match d { Decision::Allow => "allow", Decision::Block => "block", Decision::Ask => "ask" },
        })).collect::<Vec<_>>(),
    })).collect();
    let body = format!(r#"<h1>Site permissions</h1>
<input id=q placeholder="Search sites" style="width:100%;box-sizing:border-box">
<div id=list></div>
<p class=muted>Sites ask before using these. Your answers are remembered here, separately for each address: http and
https, and each port, count as different sites.</p>
<template id=empty><p class=muted>{empty}</p></template>"#, empty = esc(EMPTY_TEXT));
    let script = format!(r#"const S={sites};
const list=document.getElementById('list'), q=document.getElementById('q');
const draw=()=>{{
  list.textContent=''; const f=q.value.trim().toLowerCase();
  const shown=S.filter(s=>!f||s.site.toLowerCase().includes(f));
  if(!shown.length){{list.append(document.getElementById('empty').content.cloneNode(true)); return;}}
  for(const s of shown){{
    const c=document.createElement('div'); c.className='card';
    const h=document.createElement('div'); h.className='row';
    const n=document.createElement('span'); n.className='grow site'; n.textContent=s.site;
    const r=document.createElement('button'); r.textContent='Reset this site'; r.title='Forget every choice for this site; it will ask again';
    r.onclick=()=>send('perm_reset',{{site:s.site}});
    h.append(n,r); c.append(h);
    const t=document.createElement('table');
    for(const p of s.perms){{
      const tr=t.insertRow(); tr.insertCell().textContent=p.label;
      const sel=document.createElement('select');
      for(const [v,l] of [['allow','Allow'],['block','Block'],['ask','Ask']]){{const o=new Option(l,v); o.selected=v===p.decision; sel.add(o);}}
      sel.onchange=()=>send('perm_set',{{site:s.site,perm:p.key,decision:sel.value}});
      tr.insertCell().append(sel);
    }}
    c.append(t); list.append(c);
  }}
}};
q.oninput=draw; draw();"#, sites = js(&Value::Array(sites)));
    html_page("Site permissions", &body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(id: u64, tab: u32, origin: &str, perm: Permission) -> Ask {
        Ask { id, tab, origin: origin.into(), perm, inside: None }
    }

    fn ids(v: &[Ask]) -> Vec<u64> {
        v.iter().map(|a| a.id).collect()
    }

    #[test]
    fn decisions() {
        let dir = std::env::temp_dir().join(format!("pelagic-perms-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), "{}").unwrap();
        let mut p = SitePermissions::load(&dir);
        let origin = "https://maps.example.com";
        assert_eq!(decide(&p, origin, Permission::Location), Answer::Ask);
        assert_eq!(question(&ask(1, 1, origin, Permission::Location)),
                   "maps.example.com wants to access your location. Allow?");
        p.set(origin, Permission::Location, Decision::Allow).unwrap();
        assert_eq!(decide(&p, origin, Permission::Location), Answer::Allow);
        assert_eq!(decide(&p, "http://maps.example.com", Permission::Location), Answer::Ask, "http is another origin");
        p.set(origin, Permission::Camera, Decision::Block).unwrap();
        assert_eq!(decide(&p, origin, Permission::Camera), Answer::Deny);
        assert_eq!(decide(&p, origin, Permission::ScreenSharing), Answer::Allow);
        assert_eq!(decide(&p, "about:blank", Permission::Camera), Answer::Deny);
        let framed = Ask { inside: Some("https://news.example".into()), ..ask(2, 1, "http://ads.example:8080", Permission::Camera) };
        assert_eq!(question(&framed),
                   "http://ads.example:8080 (embedded in news.example) wants to access your camera. Allow?");
        let reloaded = SitePermissions::load(&dir);
        assert_eq!(reloaded.list("maps")[0].permissions.len(), 2);
        let page_html = super::page(&Store::open(dir.clone()));
        assert!(page_html.contains("maps.example.com") && page_html.contains("geolocation"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn competing_requests_each_keep_their_own_answer() {
        let mut q = Queue::default();
        q.add(ask(1, 1, "https://a.example", Permission::Camera));
        q.add(ask(2, 1, "https://b.example", Permission::Camera));
        q.add(ask(3, 2, "https://a.example", Permission::Camera));
        q.add(ask(4, 1, "https://a.example", Permission::Location));
        q.add(ask(5, 1, "https://a.example", Permission::Camera));
        assert_eq!(q.first_of(1).map(|a| a.id), Some(1), "the second doesn't replace the first");
        assert_eq!(q.first_of(2).map(|a| a.id), Some(3), "each tab has its own");
        // "Not now" on request 1: it and its twin in the same tab
        assert_eq!(ids(&q.take_like(1, true)), [1, 5]);
        assert_eq!(q.first_of(1).map(|a| a.id), Some(2));
        // a remembered answer reaches every request it applies to, and no other
        q.add(ask(6, 1, "https://a.example", Permission::Camera));
        assert_eq!(ids(&q.take_like(3, false)), [3, 6]);
        assert!(q.take_like(1, false).is_empty(), "an old button answers nothing");
        // the tab navigates: what it asked goes
        assert_eq!(ids(&q.take_where(|a| a.tab == 1)), [2, 4]);
        assert!(q.first_of(1).is_none());
    }

    #[test]
    fn an_embedded_frame_is_not_the_page_itself() {
        let mut q = Queue::default();
        q.add(ask(1, 1, "https://maps.example", Permission::Location));
        q.add(Ask { inside: Some("https://other.example".into()), ..ask(2, 2, "https://maps.example", Permission::Location) });
        assert_eq!(ids(&q.take_like(1, false)), [1], "the bar named the page itself, not the frame elsewhere");
    }
}
