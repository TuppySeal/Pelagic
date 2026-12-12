//! Profiles (profiles.py / profiles_ui.py): pelagic://profiles lists the profiles in `<main>/profiles.json`, and
//! adds, renames, recolours and deletes them. "Open" starts another Pelagic process whose PELAGIC_HOME is that
//! profile's folder. The first profile can't be deleted; a deleted profile's folder is erased at the next start of
//! the main profile (when no window holds it open).

use super::html::{esc, js, page as html_page};
use super::{main_root, profile_id};
use crate::App;
use crate::pages_glue::Effect;
use crate::store::Store;
use serde_json::{Value, json};
use std::sync::Mutex;
use sync::{DEFAULT_ID, Profiles};

static STATUS: Mutex<String> = Mutex::new(String::new());

fn set_status(s: &str) {
    *STATUS.lock().unwrap() = s.to_string();
}

fn registry(app: &App) -> (Profiles, String) {
    let root = app.store.lock().unwrap().root.clone();
    (Profiles::load(main_root(&root)), profile_id(&root))
}

pub fn start(app: &mut App) {
    let (mut p, me) = registry(app);
    if me == DEFAULT_ID && !p.pending_delete.is_empty() {
        let _ = p.purge_pending();
    }
}

fn valid_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit())
}

/// Starts Pelagic for a profile in its own process.
fn open_profile(folder: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.env("PELAGIC_HOME", folder);
    // engine switches (proxy, a DevTools port) belong to this process; the new one applies its own settings
    cmd.env_remove("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS");
    crate::netproxy::clean_child(&mut cmd);
    crate::resources::spawn_uncapped(&mut cmd, 0).map(|_| ())
}

pub fn command(app: &mut App, cmd: &str, msg: &Value) -> Option<Effect> {
    let text = |k: &str| msg[k].as_str().unwrap_or("").trim().to_string();
    let (mut p, me) = registry(app);
    let pid = text("id");
    let result: Result<(), String> = match cmd {
        "profile_add" => {
            let name = text("name");
            if name.is_empty() {
                Ok(())
            } else {
                let name: String = name.chars().take(60).collect();
                p.add(&name, None).map(|_| set_status(&format!("Added {name}."))).map_err(|e| e.to_string())
            }
        }
        "profile_rename" => {
            let name: String = text("name").chars().take(60).collect();
            if p.get(&pid).is_none() || name.is_empty() { Ok(()) } else { p.update(&pid, Some(&name), None).map_err(|e| e.to_string()) }
        }
        "profile_color" => {
            let color = text("color").to_lowercase();
            if p.get(&pid).is_none() || !valid_color(&color) { Ok(()) } else { p.update(&pid, None, Some(&color)).map_err(|e| e.to_string()) }
        }
        "profile_delete" => match p.get(&pid).map(|x| x.name.clone()) {
            None => Ok(()),
            Some(name) if pid == DEFAULT_ID => Err(format!("{name} is the original profile and can't be deleted.")),
            Some(name) if pid == me => Err(format!("{name} is open in this window. Delete it from another profile's window.")),
            Some(name) => p.remove(&pid).map(|_| set_status(&format!("Deleted {name}. Its data is erased the next time Pelagic starts."))),
        },
        "profile_open" => match p.get(&pid).cloned() {
            None => Ok(()),
            Some(x) if pid == me => Err(format!("{} is the profile of this window.", x.name)),
            Some(x) => {
                let _ = p.set_last(&pid);
                open_profile(&p.folder(&pid)).map(|_| set_status(&format!("Opened {} in a new window.", x.name)))
                    .map_err(|e| format!("Could not open {}: {e}", x.name))
            }
        },
        _ => return None,
    };
    if let Err(e) = result {
        set_status(&e);
    }
    app.refresh_internal("profiles");
    Some(Effect::None)
}

pub fn page(store: &Store) -> String {
    let p = Profiles::load(main_root(&store.root));
    let me = profile_id(&store.root);
    let list: Vec<Value> = p.items.iter().map(|x| json!({
        "id": x.id, "name": x.name, "color": if valid_color(&x.color) { x.color.clone() } else { "#8a8fa3".into() },
        "me": x.id == me, "first": x.id == DEFAULT_ID,
    })).collect();
    let status = STATUS.lock().unwrap().clone();
    let body = format!(r#"<h1>Profiles</h1>
<p class=muted>Each profile has its own passwords, history, bookmarks, sign-ins, tabs and automations. Each one opens in
its own window.</p>
<div id=list></div>
<div class=row style="margin-top:16px"><input id=name class=grow placeholder="Profile name (for example Work)" maxlength=60>
<button id=add class=primary>Add profile</button></div>
<div id=status class=muted>{status}</div>"#, status = esc(&status));
    let script = format!(r#"const P={list};
const list=document.getElementById('list');
for(const p of P){{
  const d=document.createElement('div'); d.className='card row';
  const dot=document.createElement('span'); dot.className='dot'; dot.style.background=p.color;
  const n=document.createElement('span'); n.className='grow site'; n.textContent=p.name+(p.me?'   (this window)':'');
  const b=(t,f,dis)=>{{const x=document.createElement('button'); x.textContent=t; x.onclick=f; if(dis)x.disabled=true; return x;}};
  const col=document.createElement('input'); col.type='color'; col.value=p.color; col.title='Color';
  col.onchange=()=>send('profile_color',{{id:p.id,color:col.value}});
  d.append(dot,n,
    b('Open',()=>send('profile_open',{{id:p.id}}),p.me),
    b('Rename…',()=>{{const v=prompt('Name:',p.name); if(v&&v.trim())send('profile_rename',{{id:p.id,name:v.trim()}});}}),
    col,
    b('Delete…',()=>{{if(confirm('Delete the '+p.name+' profile? Its saved passwords, history, bookmarks, sign-ins and automations will be erased. This can\'t be undone.'))send('profile_delete',{{id:p.id}});}},p.first||p.me));
  list.append(d);
}}
const add=()=>{{const v=document.getElementById('name').value.trim(); if(v)send('profile_add',{{name:v}});}};
document.getElementById('add').onclick=add;
document.getElementById('name').onkeydown=e=>{{if(e.key==='Enter')add();}};"#, list = js(&Value::Array(list)));
    html_page("Profiles", &body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn roots_and_ids() {
        let main = Path::new("C:/data/Pelagic");
        assert_eq!(main_root(main), main);
        assert_eq!(profile_id(main), "default");
        let other = main.join("profiles").join("ab12");
        assert_eq!(main_root(&other), main);
        assert_eq!(profile_id(&other), "ab12");
        assert!(valid_color("#F0782A") && !valid_color("red") && !valid_color("#12345g"));
    }

    #[test]
    fn first_profile_is_never_deleted() {
        let dir = std::env::temp_dir().join(format!("pelagic-profiles-{}", std::process::id()));
        let mut p = Profiles::load(&dir);
        let x = p.add("Work", None).unwrap();
        assert!(p.remove(DEFAULT_ID).is_err());
        assert_eq!(p.folder(&x.id), dir.join("profiles").join(&x.id));
        assert_eq!(main_root(&p.folder(&x.id)), dir);
        p.remove(&x.id).unwrap();
        assert_eq!(Profiles::load(&dir).items.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
