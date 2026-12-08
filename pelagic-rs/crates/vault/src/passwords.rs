//! Saved passwords: an encrypted store, the save/update/never decision, autofill matching, the page script and
//! import/export of Google / Chrome / Edge / Firefox CSVs. Port of atlasbrowser/passwords.py without the Qt UI.
//!
//! Passwords stay on the Rust side until the user picks an account to fill; the page script only ever sees what
//! is filled into the form.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

use crate::encfile::{ReadError, now, read_json, write_json};
use crate::secretbox::{SecretBox, SecretError, new_id};

pub const GOOGLE_EXPORT_URL: &str = "https://passwords.google.com/options?ep=1";

// ---------------------------------------------------------------- origins
/// scheme://host[:port], lower-case; "" for anything that is not http(s). A bare "example.com" means https.
pub fn origin_of(url: &str) -> String {
    let s = url.trim();
    let full = if url.contains("://") { s.to_string() } else { format!("https://{s}") };
    let Ok(u) = Url::parse(&full) else { return String::new() };
    if !matches!(u.scheme(), "http" | "https") {
        return String::new();
    }
    let Some(host) = u.host_str().filter(|h| !h.is_empty()) else { return String::new() };
    match u.port() {
        // Url drops the scheme's default port itself
        Some(p) => format!("{}://{}:{p}", u.scheme(), host.to_lowercase()),
        None => format!("{}://{}", u.scheme(), host.to_lowercase()),
    }
}

fn host_of(origin: &str) -> String {
    Url::parse(origin).ok().and_then(|u| u.host_str().map(|h| h.to_lowercase())).unwrap_or_default()
}

fn strip_www(h: &str) -> &str {
    h.strip_prefix("www.").unwrap_or(h)
}

/// The site's name for lists: the host without "www.".
pub fn display_site(origin: &str) -> String {
    strip_www(&host_of(origin)).to_string()
}

/// Same site: identical origin, www/non-www twins, or a saved http login used on the https page
/// (never an https login on a plain-http page).
pub fn matches(saved: &str, page: &str) -> bool {
    if saved == page {
        return true;
    }
    let (Ok(s), Ok(p)) = (Url::parse(saved), Url::parse(page)) else { return false };
    let port = |u: &Url| u.port().map(i32::from).unwrap_or(-1);
    let (sp, pp) = (port(&s), port(&p));
    let usual = |x: i32| matches!(x, -1 | 80 | 443);
    if sp != pp && !(usual(sp) && usual(pp)) {
        return false;
    }
    if s.scheme() == "https" && p.scheme() == "http" {
        return false;
    }
    let (sh, ph) = (s.host_str().unwrap_or("").to_lowercase(), p.host_str().unwrap_or("").to_lowercase());
    !sh.is_empty() && strip_www(&sh) == strip_www(&ph)
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

// ---------------------------------------------------------------- the store
/// One saved login, as in passwords.dat. Unknown fields are kept as they are.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Login {
    pub id: String,
    pub origin: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created: f64,
    #[serde(default)]
    pub updated: f64,
    #[serde(default)]
    pub last_used: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Fields to change with [`PasswordStore::update`]; None leaves a field as it is.
#[derive(Clone, Debug, Default)]
pub struct LoginChanges {
    pub origin: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub note: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    logins: Vec<Login>,
    #[serde(default)]
    never: Vec<String>,
}

enum State {
    Unloaded,
    Ready(Data),
    /// Never overwrite a file we could not read (e.g. copied from another Windows account).
    Unreadable(String),
}

/// Logins in `<root>/passwords.dat`: base64(protect(JSON {"logins": [...], "never": [origins]})).
pub struct PasswordStore {
    path: PathBuf,
    sb: Arc<SecretBox>,
    state: Mutex<State>,
}

const UNREADABLE: &str = "The saved passwords file could not be decrypted, so it was left untouched.";

impl PasswordStore {
    pub fn new(root: impl AsRef<Path>, sb: Arc<SecretBox>) -> Self {
        PasswordStore { path: root.as_ref().join("passwords.dat"), sb, state: Mutex::new(State::Unloaded) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        let mut st = self.state.lock().unwrap();
        if matches!(*st, State::Unloaded) {
            *st = match read_json(&self.sb, &self.path) {
                Ok(v) => match serde_json::from_value::<Data>(v) {
                    Ok(d) => State::Ready(d),
                    Err(e) => State::Unreadable(e.to_string()),
                },
                Err(ReadError::Missing) => State::Ready(Data::default()),
                // a locked keyring: try again next time, and don't write meanwhile
                Err(ReadError::Secret(SecretError::KeyringMissing(_))) => State::Unloaded,
                Err(ReadError::Secret(e)) => State::Unreadable(e.to_string()),
                Err(ReadError::Other(e)) => State::Unreadable(e),
            };
        }
        st
    }

    fn read<T>(&self, f: impl FnOnce(&Data) -> T) -> T {
        let st = self.lock();
        match &*st {
            State::Ready(d) => f(d),
            _ => f(&Data::default()),
        }
    }

    /// Change the data and save it; nothing is written when `f` returns false.
    fn write<T>(&self, f: impl FnOnce(&mut Data) -> (T, bool)) -> Result<T, SecretError> {
        let mut st = self.lock();
        match &mut *st {
            State::Ready(d) => {
                let (out, changed) = f(d);
                if changed {
                    let value = serde_json::json!({"logins": d.logins, "never": d.never});
                    write_json(&self.sb, &self.path, &value)?;
                }
                Ok(out)
            }
            State::Unreadable(_) => Err(SecretError::Invalid(UNREADABLE.into())),
            State::Unloaded => {
                // only a locked keyring leaves it unloaded: report why
                drop(st);
                Err(match read_json(&self.sb, &self.path) {
                    Err(ReadError::Secret(e)) => e,
                    _ => SecretError::Invalid(UNREADABLE.into()),
                })
            }
        }
    }

    /// Why the file could not be read (shown in the passwords page), if it couldn't.
    pub fn unreadable(&self) -> Option<String> {
        match &*self.lock() {
            State::Unreadable(why) => Some(why.clone()),
            _ => None,
        }
    }

    // -- queries
    /// Everything, sorted by site then username.
    pub fn logins(&self) -> Vec<Login> {
        let mut v = self.read(|d| d.logins.clone());
        v.sort_by_cached_key(|x| (display_site(&x.origin), x.username.to_lowercase()));
        v
    }

    /// Logins usable on this page: exact origin first, then most recently used.
    pub fn for_origin(&self, origin: &str) -> Vec<Login> {
        if origin.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<Login> =
            self.read(|d| d.logins.iter().filter(|x| matches(&x.origin, origin)).cloned().collect());
        found.sort_by(|a, b| {
            (a.origin != origin)
                .cmp(&(b.origin != origin))
                .then(b.last_used.partial_cmp(&a.last_used).unwrap_or(std::cmp::Ordering::Equal))
        });
        found
    }

    pub fn get(&self, login_id: &str) -> Option<Login> {
        self.read(|d| d.logins.iter().find(|x| x.id == login_id).cloned())
    }

    pub fn find(&self, origin: &str, username: &str) -> Option<Login> {
        self.for_origin(origin).into_iter().find(|x| x.username == username)
    }

    // -- changes
    pub fn add(&self, origin: &str, username: &str, password: &str, note: &str) -> Result<Login, SecretError> {
        let t = now();
        let entry = Login {
            id: new_id(),
            origin: origin.into(),
            username: username.into(),
            password: password.into(),
            note: note.into(),
            created: t,
            updated: t,
            last_used: t,
            extra: Map::new(),
        };
        self.write(|d| {
            d.logins.push(entry.clone());
            ((), true)
        })?;
        Ok(entry)
    }

    pub fn update(&self, login_id: &str, changes: LoginChanges) -> Result<(), SecretError> {
        self.write(|d| match d.logins.iter_mut().find(|x| x.id == login_id) {
            Some(x) => {
                if let Some(v) = changes.origin {
                    x.origin = v;
                }
                if let Some(v) = changes.username {
                    x.username = v;
                }
                if let Some(v) = changes.password {
                    x.password = v;
                }
                if let Some(v) = changes.note {
                    x.note = v;
                }
                x.updated = now();
                ((), true)
            }
            None => ((), false),
        })
    }

    /// Mark as just used (sorts it first next time).
    pub fn touch(&self, login_id: &str) -> Result<(), SecretError> {
        self.write(|d| match d.logins.iter_mut().find(|x| x.id == login_id) {
            Some(x) => {
                x.last_used = now();
                ((), true)
            }
            None => ((), false),
        })
    }

    pub fn delete(&self, login_id: &str) -> Result<(), SecretError> {
        self.write(|d| {
            d.logins.retain(|x| x.id != login_id);
            ((), true)
        })
    }

    pub fn is_never(&self, origin: &str) -> bool {
        self.read(|d| d.never.iter().any(|n| matches(n, origin)))
    }

    pub fn never_sites(&self) -> Vec<String> {
        self.read(|d| d.never.clone())
    }

    pub fn add_never(&self, origin: &str) -> Result<(), SecretError> {
        self.write(|d| {
            if d.never.iter().any(|n| n == origin) {
                return ((), false);
            }
            d.never.push(origin.into());
            ((), true)
        })
    }

    pub fn remove_never(&self, origin: &str) -> Result<(), SecretError> {
        self.write(|d| {
            d.never.retain(|n| n != origin);
            ((), true)
        })
    }

    // -- import / export
    /// Google Password Manager / Chrome / Edge export (name,url,username,password,note); Firefox's
    /// (url,username,password,...) works too. Returns (added, updated, skipped).
    pub fn import_csv(&self, path: impl AsRef<Path>) -> Result<(usize, usize, usize), String> {
        let mut text = String::new();
        fs::File::open(path).and_then(|mut f| f.read_to_string(&mut text)).map_err(|e| e.to_string())?;
        self.import_csv_str(&text)
    }

    pub fn import_csv_str(&self, text: &str) -> Result<(usize, usize, usize), String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut all = crate::csv::parse(text).into_iter();
        let headers: Vec<String> = all.next().unwrap_or_default().iter().map(|h| h.trim().to_lowercase()).collect();
        let rows: Vec<HashMap<String, String>> = all
            .map(|rec| headers.iter().enumerate().map(|(i, h)| (h.clone(), rec.get(i).cloned().unwrap_or_default())).collect())
            .collect();
        let pick = |row: &HashMap<String, String>, keys: &[&str]| -> String {
            keys.iter().map(|k| row.get(*k).map(String::as_str).unwrap_or("")).find(|v| !v.is_empty()).unwrap_or("").to_string()
        };
        self.write(|d| {
            let (mut added, mut updated, mut skipped) = (0, 0, 0);
            for row in &rows {
                let origin = origin_of(&pick(row, &["url", "origin", "website"]));
                let username = pick(row, &["username", "login"]);
                let password = pick(row, &["password"]);
                if origin.is_empty() || password.is_empty() {
                    skipped += 1;
                    continue;
                }
                match d.logins.iter_mut().find(|x| x.origin == origin && x.username == username) {
                    None => {
                        let t = now();
                        d.logins.push(Login {
                            id: new_id(),
                            origin,
                            username,
                            password,
                            note: pick(row, &["note", "notes"]),
                            created: t,
                            updated: t,
                            last_used: 0.0,
                            extra: Map::new(),
                        });
                        added += 1;
                    }
                    Some(x) if x.password != password => {
                        x.password = password;
                        x.updated = now();
                        updated += 1;
                    }
                    Some(_) => skipped += 1,
                }
            }
            ((added, updated, skipped), added + updated > 0)
        })
        .map_err(|e| e.to_string())
    }

    /// All logins as a CSV in Google / Chrome's format (name,url,username,password,note), which Google Password
    /// Manager, Chrome, Edge, Firefox and Pelagic all import. Plain text: write it only where the user chose.
    pub fn export_csv_string(&self) -> String {
        let mut out = String::new();
        crate::csv::write_row(&mut out, &["name", "url", "username", "password", "note"]);
        for x in self.logins() {
            let url = format!("{}/", x.origin);
            crate::csv::write_row(&mut out, &[&display_site(&x.origin), &url, &x.username, &x.password, &x.note]);
        }
        out
    }

    pub fn export_csv(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        fs::write(path, self.export_csv_string())
    }
}

/// Overwrite then delete a temporary export so the plaintext does not linger on disk. An error means the file is
/// still there.
pub fn shred(path: impl AsRef<Path>) -> std::io::Result<()> {
    let path = path.as_ref();
    // overwriting is a precaution (a disk may keep old blocks anyway); what has to succeed is the removal
    if let Ok(meta) = fs::metadata(path)
        && let Ok(mut f) = fs::OpenOptions::new().write(true).open(path)
    {
        use std::io::Write;
        let _ = f.write_all(&vec![0u8; meta.len() as usize]);
        let _ = f.sync_all();
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Import from Google Password Manager: open [`GOOGLE_EXPORT_URL`] after [`GoogleImport::start`]; for every
/// download ask [`GoogleImport::take`] whether it is Google's export (then save it to a temporary file, run
/// `import_csv` on it and [`shred`] it).
#[derive(Default)]
pub struct GoogleImport {
    until: Mutex<Option<Instant>>,
}

impl GoogleImport {
    pub fn start(&self) {
        *self.until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(900));
    }

    /// True (once) when an import is pending and this download is a .csv from passwords.google.com.
    pub fn take(&self, page_host: &str, file_name: &str) -> bool {
        let mut until = self.until.lock().unwrap();
        let pending = until.is_some_and(|t| Instant::now() <= t);
        if !pending || page_host != "passwords.google.com" || !file_name.to_lowercase().ends_with(".csv") {
            return false;
        }
        *until = None;
        true
    }
}

// ---------------------------------------------------------------- save / fill decisions
/// What the app knows about the tab when the page reports something.
#[derive(Clone, Copy, Debug)]
pub struct PageContext {
    /// The "save_passwords" (or, for autofill, "autofill") setting is not off.
    pub enabled: bool,
    /// Private window: never save.
    pub private: bool,
    /// The AI agent is running and not waiting for the user: no prompts, no fill menus.
    pub agent_busy: bool,
    /// The tab is the window's current tab (fill menus only).
    pub current_tab: bool,
}

/// A login the user may save or update: show [`PendingSave::text`] with buttons [`PendingSave::button`],
/// "Never for this site" (when [`PendingSave::offers_never`]) and "Not now". Show it ~600 ms after the
/// submit so the page can navigate first (like Chrome's post-login bubble).
#[derive(Clone, Debug, PartialEq)]
pub struct PendingSave {
    pub origin: String,
    pub username: String,
    pub password: String,
    pub existing: Option<Login>,
}

impl PendingSave {
    /// HTML for the save bar.
    pub fn text(&self) -> String {
        let who = if self.username.is_empty() { String::new() } else { format!(" for <b>{}</b>", esc(&self.username)) };
        let site = esc(&display_site(&self.origin));
        if self.existing.is_some() {
            format!("Update saved password{who} on {site}?")
        } else {
            format!("Save password{who} for {site}?")
        }
    }

    pub fn button(&self) -> &'static str {
        if self.existing.is_some() { "Update" } else { "Save" }
    }

    pub fn offers_never(&self) -> bool {
        self.existing.is_none()
    }

    /// The user pressed Save / Update.
    pub fn accept(&self, store: &PasswordStore) -> Result<(), SecretError> {
        match &self.existing {
            Some(e) => store.update(&e.id, LoginChanges { password: Some(self.password.clone()), ..Default::default() }),
            None => store.add(&self.origin, &self.username, &self.password, "").map(|_| ()),
        }
    }

    /// The user pressed "Never for this site".
    pub fn never(&self, store: &PasswordStore) -> Result<(), SecretError> {
        store.add_never(&self.origin)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SaveDecision {
    /// Nothing to do.
    Ignore,
    /// Same login and password as saved: it was marked as used.
    Unchanged(String),
    /// Ask the user.
    Offer(PendingSave),
}

/// An entry of the fill menu shown under a focused login field.
#[derive(Clone, Debug, PartialEq)]
pub struct FillChoice {
    pub id: String,
    pub label: String,
}

/// Per-browser state between page events (two-page logins: the username is seen first, the password later).
#[derive(Default)]
pub struct LoginFlow {
    usernames: Mutex<HashMap<String, (String, Instant)>>,
}

impl LoginFlow {
    pub fn new() -> Self {
        Self::default()
    }

    /// `pw.username` from the page: remember it for a password that comes on the next page.
    pub fn username_seen(&self, origin: &str, username: &str) {
        if !origin.is_empty() {
            self.usernames.lock().unwrap().insert(origin.into(), (username.into(), Instant::now()));
        }
    }

    /// `pw.submit` from the page: save, update, or nothing.
    pub fn submitted(&self, store: &PasswordStore, origin: &str, username: &str, password: &str, ctx: PageContext) -> SaveDecision {
        if origin.is_empty() || password.is_empty() || !ctx.enabled || ctx.private || ctx.agent_busy || store.is_never(origin) {
            return SaveDecision::Ignore;
        }
        let mut username = username.to_string();
        if username.is_empty() {
            if let Some((u, t)) = self.usernames.lock().unwrap().get(origin) {
                if t.elapsed() < Duration::from_secs(600) {
                    username = u.clone();
                }
            }
        }
        let existing = store.find(origin, &username);
        if let Some(e) = &existing {
            if e.password == password {
                let _ = store.touch(&e.id);
                return SaveDecision::Unchanged(e.id.clone());
            }
        }
        SaveDecision::Offer(PendingSave { origin: origin.into(), username, password: password.into(), existing })
    }

    /// `pw.focus` from the page: the accounts to offer (at most 8); empty means show no menu. Add a
    /// "Manage passwords…" item after them.
    pub fn fill_menu(&self, store: &PasswordStore, origin: &str, ctx: PageContext) -> Vec<FillChoice> {
        if ctx.agent_busy || !ctx.current_tab {
            return Vec::new();
        }
        store
            .for_origin(origin)
            .into_iter()
            .take(8)
            .map(|l| {
                let mut label = if l.username.is_empty() { "(no username)".to_string() } else { l.username.clone() };
                if l.origin != origin {
                    label += &format!("   ·  {}", display_site(&l.origin));
                }
                FillChoice { id: l.id, label }
            })
            .collect()
    }

    /// The user chose an account: the script to run in the tab (None when it doesn't belong to this page).
    /// Marks the login as used.
    pub fn fill_script(&self, store: &PasswordStore, login_id: &str, page_origin: &str) -> Option<String> {
        let login = store.get(login_id)?;
        if !matches(&login.origin, page_origin) {
            return None;
        }
        let _ = store.touch(login_id);
        Some(fill_call(&login.username, &login.password))
    }
}

/// `window.__wfFill(username, password)`, safely quoted.
pub fn fill_call(username: &str, password: &str) -> String {
    format!(
        "window.__wfFill && window.__wfFill({}, {})",
        serde_json::to_string(username).unwrap(),
        serde_json::to_string(password).unwrap()
    )
}

// ---------------------------------------------------------------- page side
/// Injected at document start in the top frame of every non-background tab (together with
/// [`crate::autofill::PAGE_JS`]; see [`crate::page_script`]). Messages to the app, through
/// `window.ipc.postMessage(JSON)` (parse them with [`crate::PageMessage::parse`]):
///
/// - `{"type":"pw.focus","x":left,"y":bottom,"password":bool}`: a login field got focus (CSS px in the viewport)
/// - `{"type":"pw.submit","username":"…","password":"…","newPassword":bool}`: a login form was sent
/// - `{"type":"pw.username","username":"…"}`: first page of a two-page login
///
/// Defines `window.__wfFill(username, password)` (read-only), called by [`fill_call`].
pub const PAGE_JS: &str = r#"
(function () {
  if (window.top !== window || window.__wfPw) return;
  Object.defineProperty(window, '__wfPw', { value: true });
  var host = window.ipc, send = host && host.postMessage, toJson = JSON.stringify, lastSent = '';
  function post(m) { try { if (send) send.call(host, toJson(m)); } catch (e) {} }
  function visible(el) { var r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0 && !el.disabled; }
  function isPw(el) { return el && el.tagName === 'INPUT' && (el.type || '').toLowerCase() === 'password'; }
  function isUser(el) {
    if (!el || el.tagName !== 'INPUT') return false;
    var t = (el.type || 'text').toLowerCase(), ac = (el.autocomplete || '').toLowerCase();
    return ac.indexOf('username') >= 0 || t === 'email' || ((t === 'text' || t === 'tel') && ac !== 'off' &&
      /user|login|mail|account|ident|phone|name/i.test((el.name || '') + ' ' + (el.id || '') + ' ' + (el.placeholder || '') + ' ' + (el.getAttribute('aria-label') || '')));
  }
  function scope(el) { return (el && el.form) || document; }
  function fields(from) {
    var root = scope(from), inputs = Array.prototype.slice.call(root.querySelectorAll('input')).filter(visible);
    var pw = inputs.filter(isPw), pwField = isPw(from) ? from : pw[0] || null, user = null;
    var limit = pwField ? inputs.indexOf(pwField) : inputs.length;
    for (var i = limit - 1; i >= 0; i--) { if (isUser(inputs[i])) { user = inputs[i]; break; } }
    if (!user) for (var j = limit - 1; j >= 0; j--) {
      var t = (inputs[j].type || 'text').toLowerCase();
      if (t === 'text' || t === 'email' || t === 'tel') { user = inputs[j]; break; }
    }
    return { user: user, pw: pwField, newPassword: pw.length > 1 };
  }
  var valueSetter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
  function setValue(el, v) {
    el.focus(); valueSetter.call(el, v);
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }
  Object.defineProperty(window, '__wfFill', { value: function (u, p) {
    var a = document.activeElement, f = fields(isPw(a) || isUser(a) ? a : null);
    if (f.user && u) setValue(f.user, u);
    if (f.pw && p) setValue(f.pw, p);
    if (f.pw) f.pw.blur();
  } });
  function capture(from) {
    var f = fields(from);
    if (f.pw && f.pw.value) {
      var u = f.user ? f.user.value : '', key = u + '\u0000' + f.pw.value;
      if (key === lastSent) return;
      lastSent = key;
      post({ type: 'pw.submit', username: u, password: f.pw.value, newPassword: f.newPassword });
    } else if (f.user && f.user.value && !f.pw) {
      post({ type: 'pw.username', username: f.user.value });   // first step of a two-page login
    }
  }
  document.addEventListener('focusin', function (e) {
    var el = e.target;
    if (!e.isTrusted || !(isPw(el) || (isUser(el) && fields(el).pw))) return;
    var r = el.getBoundingClientRect();
    post({ type: 'pw.focus', x: r.left, y: r.bottom, password: isPw(el) });
  }, true);
  document.addEventListener('submit', function (e) { capture(e.target.querySelector('input[type=password]') || e.target.querySelector('input')); }, true);
  document.addEventListener('keydown', function (e) {
    if (e.key === 'Enter' && e.target && (isPw(e.target) || isUser(e.target))) capture(e.target);
  }, true);
  document.addEventListener('click', function (e) {
    var b = e.target && e.target.closest && e.target.closest('button, input[type=submit], input[type=button], [role=button]');
    if (!b) return;
    var pw = document.querySelector('input[type=password]');
    capture(b.form ? (b.form.querySelector('input[type=password]') || b.form.querySelector('input')) : pw);
  }, true);
  window.addEventListener('pagehide', function () { var pw = document.querySelector('input[type=password]'); if (pw && pw.value) capture(pw); }, true);
})();
"#;
