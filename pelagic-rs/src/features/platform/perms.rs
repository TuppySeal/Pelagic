//! Site permissions (sitesettings.py + the prompt in webview.py): remembered Allow/Block answers per site in
//! `<profile>/site_permissions.json`, a pelagic://permissions page to change or reset them, and the decision
//! for wry's permission handler ([`permission_check`]; main.rs has to install it on each tab).
//!
//! A remembered Allow/Block answers at once. With nothing remembered, the request is denied for now and an info
//! bar asks "<site> wants to access …. Allow?"; Allow remembers it and reloads the tab so the site can ask again.
//! Screen sharing is granted (its own picker asks); kinds Pelagic doesn't list keep the engine's default.

use super::html::{esc, js, page as html_page};
use crate::App;
use crate::pages_glue::Effect;
use crate::store::Store;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use sync::sitesettings::{EMPTY_TEXT, site_of};
use sync::{Decision, Permission, SitePermissions};
use wry::{PermissionKind, PermissionResponse};

const BAR: &str = "site-permission";

/// (tab id, the tab's page address, what is asked) → the answer. Thread-safe; runs inside the engine's event.
pub type PermissionCheck = Arc<dyn Fn(u32, &str, PermissionKind) -> PermissionResponse + Send + Sync>;

#[derive(Default)]
pub struct PermState {
    perms: Option<Arc<Mutex<SitePermissions>>>,
    /// The question on the info bar: (tab, site, permission).
    asking: Arc<Mutex<Option<(u32, String, Permission)>>>,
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

pub fn permission_of(kind: PermissionKind) -> Option<Permission> {
    Some(match kind {
        PermissionKind::Geolocation => Permission::Location,
        PermissionKind::Microphone => Permission::Microphone,
        PermissionKind::Camera => Permission::Camera,
        PermissionKind::Notifications => Permission::Notifications,
        PermissionKind::ClipboardRead => Permission::Clipboard,
        PermissionKind::DisplayCapture => Permission::ScreenSharing,
        PermissionKind::PointerLock => Permission::PointerLock,
        PermissionKind::LocalFonts => Permission::LocalFonts,
        _ => return None,
    })
}

/// What happens to a request: the engine's answer, plus Some(prompt) when the user should be asked.
pub fn decide(perms: &SitePermissions, page_url: &str, kind: PermissionKind) -> (PermissionResponse, Option<String>) {
    let Some(perm) = permission_of(kind) else { return (PermissionResponse::Default, None) };
    match perms.get(page_url, perm) {
        Decision::Allow => (PermissionResponse::Allow, None),
        Decision::Block => (PermissionResponse::Deny, None),
        Decision::Ask => match perm.prompt(&site_of(page_url)) {
            Some(q) if page_url.starts_with("http://") || page_url.starts_with("https://") => (PermissionResponse::Deny, Some(q)),
            Some(_) => (PermissionResponse::Deny, None), // pages without a site can't be remembered
            None => (PermissionResponse::Allow, None),   // screen sharing: its own picker asks
        },
    }
}

/// The handler main.rs installs with `WebViewBuilder::with_permission_handler`.
pub fn permission_check(app: &mut App) -> PermissionCheck {
    let perms = shared(app);
    let asking = app.features.platform.perms.asking.clone();
    let ui = app.ui();
    Arc::new(move |tab: u32, page_url: &str, kind: PermissionKind| {
        let (answer, prompt) = decide(&perms.lock().unwrap(), page_url, kind);
        if let (Some(q), Some(perm)) = (prompt, permission_of(kind)) {
            let site = site_of(page_url);
            let mut a = asking.lock().unwrap();
            if a.as_ref() != Some(&(tab, site.clone(), perm)) {
                *a = Some((tab, site, perm));
                ui.run(move |app| app.show_infobar(BAR, &q, &[("allow", "Allow"), ("block", "Block")]));
            }
        }
        answer
    })
}

pub fn infobar(app: &mut App, id: &str, cmd: &str) {
    if id != BAR {
        return;
    }
    let asked = app.features.platform.perms.asking.lock().unwrap().take();
    app.hide_infobar(BAR);
    let Some((tab, site, perm)) = asked else { return };
    let decision = match cmd {
        "allow" => Decision::Allow,
        "block" => Decision::Block,
        _ => return, // closed without answering: ask again next time
    };
    let perms = shared(app);
    let _ = perms.lock().unwrap().set(&format!("https://{site}/"), perm, decision);
    if decision == Decision::Allow {
        if let Some(v) = app.tab_webview(tab) {
            let _ = v.reload(); // the site asks again and now gets its answer
        }
    }
    app.refresh_internal("permissions");
}

pub fn command(app: &mut App, cmd: &str, msg: &Value) -> Option<Effect> {
    let site = msg["site"].as_str().unwrap_or("").to_string();
    let perms = shared(app);
    let mut p = perms.lock().unwrap();
    // reread: another window of this profile may have changed the file
    *p = SitePermissions::load(&app.store.lock().unwrap().root);
    match cmd {
        "perm_set" => {
            let perm = Permission::from_key(msg["perm"].as_str().unwrap_or(""))?;
            let d = match msg["decision"].as_str().unwrap_or("") {
                "allow" => Decision::Allow,
                "block" => Decision::Block,
                _ => Decision::Ask,
            };
            if !site.is_empty() {
                let _ = p.set(&format!("https://{site}/"), perm, d);
            }
        }
        "perm_reset" => {
            let _ = p.reset_site(&site);
        }
        _ => return None,
    }
    drop(p);
    app.refresh_internal("permissions");
    Some(Effect::None)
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
<p class=muted>Sites ask before using these. Your answers are remembered here.</p>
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

    #[test]
    fn decisions() {
        let dir = std::env::temp_dir().join(format!("pelagic-perms-{}", std::process::id()));
        let mut p = SitePermissions::load(&dir);
        let page = "https://maps.example.com/where";
        let (a, q) = decide(&p, page, PermissionKind::Geolocation);
        assert_eq!(a, PermissionResponse::Deny);
        assert_eq!(q.as_deref(), Some("maps.example.com wants to access your location. Allow?"));
        p.set(page, Permission::Location, Decision::Allow).unwrap();
        assert_eq!(decide(&p, "https://maps.example.com/other", PermissionKind::Geolocation), (PermissionResponse::Allow, None));
        p.set(page, Permission::Camera, Decision::Block).unwrap();
        assert_eq!(decide(&p, page, PermissionKind::Camera).0, PermissionResponse::Deny);
        assert_eq!(decide(&p, page, PermissionKind::DisplayCapture), (PermissionResponse::Allow, None));
        assert_eq!(decide(&p, page, PermissionKind::Midi), (PermissionResponse::Default, None));
        assert_eq!(decide(&p, "about:blank", PermissionKind::Camera), (PermissionResponse::Deny, None));
        let reloaded = SitePermissions::load(&dir);
        assert_eq!(reloaded.list("maps")[0].permissions.len(), 2);
        let page_html = super::page(&Store::open(dir.clone()));
        assert!(page_html.contains("maps.example.com") && page_html.contains("geolocation"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
