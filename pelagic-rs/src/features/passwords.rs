//! Saved passwords and autofill (vault crate): save/update prompts, filling, and the pelagic://passwords and
//! pelagic://autofill pages. Hook functions are called by features/mod.rs; see there for when each runs.
//!
//! - Every web tab gets the vault's page script. It reports login fields being focused and forms being sent
//!   (`pw.*` / `af.*` messages); any page can forge those, so they only ever lead to prompts in the toolbar's info
//!   bar, never to handing out a password.
//! - Fill chooser: when a login (or address/card) field gets focus and there are saved entries for the site, the info
//!   bar offers up to three of them ("Fill a saved password for example.com?  [alice] [bob] [Manage passwords…]
//!   [Not now]"). The info bar belongs to Pelagic's own toolbar, so a page can neither read nor press it. The chosen
//!   entry is filled with the vault's fill script, and only if the tab still shows the same origin (checked here and
//!   again inside the page with `location.origin`).
//! - Nothing is offered or filled while the AI agent is working (the vault's PageContext::agent_busy), and the
//!   passwords page refuses to show, copy or export passwords then. Passwords never appear in the served HTML: the
//!   page asks for one password when the user presses Show.
//! - Stores live in the profile folder. On first use, passwords.dat / autofill.dat are copied from the Python app's
//!   profile (%LOCALAPPDATA%\AtlasBrowser, or $PELAGIC_PYTHON_PROFILE) when this profile has none.

mod pages;

use crate::App;
use crate::features::NavCheck;
use crate::pages_glue::Effect;
use crate::store::{Store, display_url};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use vault::autofill::{self as af, AutofillOffer, Kind};
use vault::passwords::{display_site, origin_of};
use vault::{AutofillStore, LoginChanges, LoginFlow, PageContext, PageMessage, PasswordStore, PendingSave, SaveDecision, SecretBox};

// ---------------------------------------------------------------- the stores (one per process)
pub struct Vault {
    pub passwords: PasswordStore,
    pub autofill: AutofillStore,
    pub flow: LoginFlow,
    pub sb: Arc<SecretBox>,
}

static VAULT: OnceLock<Arc<Vault>> = OnceLock::new();

/// The stores of this profile (made on first use, after copying the Python app's files over if needed).
pub fn vault(root: &Path) -> Arc<Vault> {
    VAULT
        .get_or_init(|| {
            if let Some(from) = python_profile() {
                for f in migrate(root, &from) {
                    eprintln!("passwords: copied {f} from {}", from.display());
                }
            }
            let sb = Arc::new(SecretBox::new(root));
            Arc::new(Vault {
                passwords: PasswordStore::new(root, sb.clone()),
                autofill: AutofillStore::new(root, sb.clone()),
                flow: LoginFlow::new(),
                sb,
            })
        })
        .clone()
}

/// The Python Pelagic's profile folder: $PELAGIC_PYTHON_PROFILE (tests), else %LOCALAPPDATA%\AtlasBrowser, but
/// only for the default profile: a profile chosen with $PELAGIC_HOME (tests, portable use) never gets the real
/// saved passwords copied into it.
fn python_profile() -> Option<PathBuf> {
    match std::env::var_os("PELAGIC_PYTHON_PROFILE") {
        Some(p) if !p.is_empty() => Some(PathBuf::from(p)),
        _ if std::env::var_os("PELAGIC_HOME").is_some_and(|h| !h.is_empty()) => None,
        _ => dirs::data_local_dir().map(|d| d.join("AtlasBrowser")),
    }
}

/// Copies passwords.dat / autofill.dat from `from` into `root` when `root` has no such file (the source is only
/// read). Returns the names copied. DPAPI ties the files to the Windows user, not the folder, so the copies open.
pub fn migrate(root: &Path, from: &Path) -> Vec<&'static str> {
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    };
    if same(root, from) {
        return vec![];
    }
    let mut copied = vec![];
    for name in ["passwords.dat", "autofill.dat"] {
        let (src, dst) = (from.join(name), root.join(name));
        if dst.exists() || !src.is_file() {
            continue;
        }
        let _ = std::fs::create_dir_all(root);
        // copy to a temporary name first so a half-written file is never taken for the real one
        let tmp = root.join(format!("{name}.import"));
        if std::fs::copy(&src, &tmp).is_ok() && std::fs::rename(&tmp, &dst).is_ok() {
            copied.push(name);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    copied
}

fn vault_of(app: &App) -> Arc<Vault> {
    let root = app.store.lock().unwrap().root.clone();
    vault(&root)
}

// ---------------------------------------------------------------- state
/// What the info bar is showing for this feature.
enum Bar {
    Save { pending: PendingSave },
    AutofillSave { offers: Vec<AutofillOffer> },
    /// `section` None = passwords; `ids` are the entries behind the buttons fill:0, fill:1...
    Fill { tab: u32, origin: String, section: Option<Kind>, ids: Vec<String> },
    Message,
}

#[derive(Default)]
pub struct State {
    bar: Option<Bar>,
    /// Fill offers the user turned down ("Not now"), per tab and site, until the tab loads another page.
    dismissed: HashSet<(u32, String)>,
    /// Bumped for every scheduled save prompt, so only the latest one is shown.
    save_seq: u64,
    /// Import from Google Password Manager: armed by the passwords page, consulted by the download handler.
    pub google: Arc<vault::passwords::GoogleImport>,
    /// Google's export being downloaded, in this tab, to this temporary file (imported and shredded when it ends).
    google_file: Option<(u32, std::path::PathBuf)>,
}

/// For main.rs's download handler: is this download Google's password export (started from the passwords page
/// within the last 15 minutes)? `page_host` is the host of the page the download came from.
pub fn google_download_check(app: &App) -> Arc<vault::passwords::GoogleImport> {
    app.features.passwords.google.clone()
}

/// Google's export is downloading, in `tab`, to `path` (a temporary file in the profile).
pub fn google_download_started(app: &mut App, tab: u32, path: std::path::PathBuf) {
    app.features.passwords.google_file = Some((tab, path));
}

/// The tab the export is arriving in, while it is.
pub fn google_download_tab(app: &App) -> Option<u32> {
    app.features.passwords.google_file.as_ref().map(|(tab, _)| *tab)
}

/// A download finished: if it was Google's export, import it, shred the file and say so. True = handled.
pub fn google_download_done(app: &mut App, path: Option<&std::path::Path>, ok: bool) -> bool {
    let Some((_, file)) = app.features.passwords.google_file.clone() else { return false };
    if path != Some(file.as_path()) {
        return false;
    }
    app.features.passwords.google_file = None;
    // three things that can each fail: the download, the import, removing the plain-text file
    let imported = ok.then(|| vault_of(app).passwords.import_csv(&file));
    let removed = vault::passwords::shred(&file).map_err(|e| e.to_string());
    let worked = matches!(imported, Some(Ok(_)));
    let text = google_report(imported, removed, &file);
    notice(app, "passwords", "Import from Google", &text, worked);
    show_message(app, &text); // the passwords page isn't the one on screen
    true
}

/// What the user is told once Google's export has been dealt with. `imported` is None when it never finished
/// downloading; `removed` says whether the plain-text file is really gone.
fn google_report(imported: Option<Result<(usize, usize, usize), String>>, removed: Result<(), String>,
                 file: &std::path::Path) -> String {
    let downloaded = imported.is_some();
    let mut text = match imported {
        None => "The export from Google didn't finish downloading, so nothing was imported. \
                 Try Import from Google again.".to_string(),
        Some(Ok((added, updated, skipped))) => format!(
            "Imported from Google Password Manager: {added} added, {updated} updated, {skipped} skipped."),
        Some(Err(e)) => format!("Couldn't import Google's export: {e}."),
    };
    match removed {
        Ok(()) if downloaded => text.push_str(" The exported file was deleted."),
        Ok(()) => {}
        Err(e) => text.push_str(&format!(
            " The exported file could NOT be deleted ({e}). It holds your passwords unencrypted: delete it \
             yourself: {}", file.display())),
    }
    text
}

/// Removes Google exports (and half-downloaded ones) from the profile folder. Nothing else is ever downloaded
/// there. Returns how many went, and those that wouldn't.
fn clear_exports(root: &std::path::Path) -> (usize, Vec<String>) {
    let (mut removed, mut stuck) = (0, vec![]);
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !(name.starts_with("google-import-") || name.ends_with(".crdownload")) || !entry.path().is_file() {
            continue;
        }
        match vault::passwords::shred(entry.path()) {
            Ok(()) => removed += 1,
            Err(e) => stuck.push(format!("{} ({e})", entry.path().display())),
        }
    }
    (removed, stuck)
}

/// At start: an earlier run may have ended before it could remove Google's export. (Not to be called while another
/// Pelagic uses this profile: it might be importing one.)
pub fn remove_leftover_exports(app: &mut App) {
    let root = app.store.lock().unwrap().root.clone();
    let (removed, stuck) = clear_exports(&root);
    if !stuck.is_empty() {
        show_message(app, &format!("A password export an earlier run left behind couldn't be deleted. It is not \
                                    encrypted: delete it yourself: {}", stuck.join(", ")));
    } else if removed > 0 {
        show_message(app, "Pelagic deleted a Google password export that an earlier run left behind unencrypted. If \
                           you still need those passwords, use Import from Google again.");
    }
}

const BAR_SAVE: &str = "pw-save";
const BAR_AF_SAVE: &str = "af-save";
const BAR_FILL: &str = "pw-fill";
const BAR_MSG: &str = "pw-msg";

fn agent_busy(app: &App) -> bool {
    app.agent.is_some() && !app.agent_waiting()
}

fn context(app: &App, tab: u32, setting: &str) -> PageContext {
    PageContext {
        enabled: app.store.lock().unwrap().get_bool(setting, true),
        private: false,
        agent_busy: agent_busy(app),
        current_tab: app.active_tab_id() == Some(tab),
    }
}

/// The vault's bar texts are HTML (<b>…</b>, escaped text); the info bar shows plain text.
fn plain(html: &str) -> String {
    html.replace("<b>", "").replace("</b>", "").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

// ---------------------------------------------------------------- hooks
pub fn start(app: &mut App) {
    let _ = vault_of(app); // copy the Python app's files early, before any page asks
}

pub fn init_scripts(_app: &mut App) -> Vec<String> {
    vec![vault::page_script()]
}

pub fn nav_check(_app: &mut App) -> Option<NavCheck> {
    None
}

/// What a page message asks this feature to do (decided without touching the UI, so it can be tested).
#[derive(Debug, PartialEq)]
enum Action {
    None,
    OfferSave(PendingSave),
    OfferAutofillSave(Vec<AutofillOffer>),
    OfferFill { section: Option<Kind>, choices: Vec<(String, String)> },
}

/// `password_ctx` uses the "save_passwords" setting, `autofill_ctx` the "autofill" one.
fn decide(v: &Vault, origin: &str, msg: &PageMessage, password_ctx: PageContext, autofill_ctx: PageContext) -> Action {
    match msg {
        PageMessage::PasswordFocus { .. } => {
            // like the Python app, saved logins are offered even when saving new ones is switched off
            let choices: Vec<(String, String)> = v
                .flow
                .fill_menu(&v.passwords, origin, PageContext { enabled: true, ..password_ctx })
                .into_iter()
                .map(|c| (c.id, c.label))
                .collect();
            if choices.is_empty() { Action::None } else { Action::OfferFill { section: None, choices } }
        }
        PageMessage::PasswordSubmit { username, password, .. } => {
            match v.flow.submitted(&v.passwords, origin, username, password, password_ctx) {
                SaveDecision::Offer(p) => Action::OfferSave(p),
                _ => Action::None,
            }
        }
        PageMessage::UsernameSeen { username } => {
            v.flow.username_seen(origin, username);
            Action::None
        }
        PageMessage::AutofillFocus { section, .. } => {
            if origin.is_empty() {
                return Action::None;
            }
            let kind = Kind::from_section(section);
            let choices: Vec<(String, String)> =
                af::fill_menu(&v.autofill, section, autofill_ctx).into_iter().map(|c| (c.id, c.label)).collect();
            if choices.is_empty() { Action::None } else { Action::OfferFill { section: Some(kind), choices } }
        }
        PageMessage::AutofillSubmit { data } => {
            if origin.is_empty() {
                return Action::None;
            }
            let offers = af::submitted(&v.autofill, data, autofill_ctx);
            if offers.is_empty() { Action::None } else { Action::OfferAutofillSave(offers) }
        }
    }
}

pub fn page_message(app: &mut App, tab: u32, origin: &str, msg: &Value) -> bool {
    let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
    if !(kind.starts_with("pw.") || kind.starts_with("af.")) {
        return false;
    }
    let Some(pm) = PageMessage::parse(&msg.to_string()) else { return true };
    let page_origin = origin_of(origin);
    let v = vault_of(app);
    let action = decide(&v, &page_origin, &pm, context(app, tab, "save_passwords"), context(app, tab, "autofill"));
    match action {
        Action::None => {}
        Action::OfferSave(pending) => {
            // let the page navigate first, then ask (like Chrome's post-login bubble)
            app.features.passwords.save_seq += 1;
            let seq = app.features.passwords.save_seq;
            app.ui().later(600, move |app| {
                if app.features.passwords.save_seq == seq && app.tab_webview(tab).is_some() {
                    show_save(app, pending);
                }
            });
        }
        Action::OfferAutofillSave(offers) => {
            app.features.passwords.save_seq += 1;
            let seq = app.features.passwords.save_seq;
            app.ui().later(600, move |app| {
                if app.features.passwords.save_seq == seq && app.tab_webview(tab).is_some() {
                    show_autofill_save(app, offers);
                }
            });
        }
        Action::OfferFill { section, choices } => offer_fill(app, tab, page_origin, section, choices),
    }
    true
}

fn show_save(app: &mut App, pending: PendingSave) {
    let mut buttons = vec![("save", pending.button())];
    if pending.offers_never() {
        buttons.push(("never", "Never for this site"));
    }
    buttons.push(("notnow", "Not now"));
    app.show_infobar(BAR_SAVE, &plain(&pending.text()), &buttons);
    app.features.passwords.bar = Some(Bar::Save { pending });
}

fn show_autofill_save(app: &mut App, offers: Vec<AutofillOffer>) {
    let Some(first) = offers.first() else { return };
    app.show_infobar(BAR_AF_SAVE, &plain(&first.text), &[("save", "Save"), ("notnow", "Not now")]);
    app.features.passwords.bar = Some(Bar::AutofillSave { offers });
}

fn show_message(app: &mut App, text: &str) {
    app.show_infobar(BAR_MSG, text, &[("ok", "OK")]);
    app.features.passwords.bar = Some(Bar::Message);
}

fn fill_key(origin: &str, section: Option<Kind>) -> String {
    format!("{origin}|{}", section.map(Kind::section).unwrap_or("password"))
}

fn offer_fill(app: &mut App, tab: u32, origin: String, section: Option<Kind>, choices: Vec<(String, String)>) {
    let st = &app.features.passwords;
    if st.dismissed.contains(&(tab, fill_key(&origin, section))) {
        return;
    }
    match &st.bar {
        // a save question waits for an answer: don't replace it
        Some(Bar::Save { .. }) | Some(Bar::AutofillSave { .. }) => return,
        Some(Bar::Fill { tab: t, origin: o, section: s, .. }) if *t == tab && *o == origin && *s == section => return,
        _ => {}
    }
    let shown: Vec<(String, String)> = choices.into_iter().take(3).collect();
    let text = match section {
        None => format!("Fill a saved password for {}?", display_site(&origin)),
        Some(Kind::Cards) => "Fill a saved card? (Type the security code yourself.)".to_string(),
        Some(Kind::Addresses) => "Fill a saved address?".to_string(),
    };
    let cmds: Vec<String> = (0..shown.len()).map(|i| format!("fill:{i}")).collect();
    let labels: Vec<String> = shown.iter().map(|(_, l)| short(l, 48)).collect();
    let mut buttons: Vec<(&str, &str)> = cmds.iter().map(String::as_str).zip(labels.iter().map(String::as_str)).collect();
    buttons.push(("manage", if section.is_none() { "Manage passwords…" } else { "Manage addresses and cards…" }));
    buttons.push(("dismiss", "Not now"));
    app.show_infobar(BAR_FILL, &text, &buttons);
    app.features.passwords.bar = Some(Bar::Fill { tab, origin, section, ids: shown.into_iter().map(|(id, _)| id).collect() });
}

/// Fills the entry the user picked, if the tab still shows that site. The script also checks the origin itself.
fn fill(app: &mut App, tab: u32, origin: &str, section: Option<Kind>, id: &str) {
    if agent_busy(app) {
        return;
    }
    let Some(url) = app.tab_url(tab) else { return };
    let page_origin = origin_of(&url);
    if page_origin.is_empty() || page_origin != origin {
        return;
    }
    let v = vault_of(app);
    let script = match section {
        None => v.flow.fill_script(&v.passwords, id, &page_origin),
        Some(kind) => af::fill_script(&v.autofill, kind, id),
    };
    let Some(script) = script else { return };
    if let Some(view) = app.tab_webview(tab) {
        let _ = view.focus();
    }
    app.push_to_tab(tab, &guarded(&page_origin, &script));
}

/// Runs `script` only while the page's own origin (which the page cannot fake) is `origin`.
fn guarded(origin: &str, script: &str) -> String {
    format!("(function(){{if(location.origin==={}){{{script}}}}})();", json!(origin))
}

pub fn page_load(app: &mut App, tab: u32, _url: &str, finished: bool) {
    if finished {
        return;
    }
    let st = &mut app.features.passwords;
    st.dismissed.retain(|(t, _)| *t != tab);
    if matches!(&st.bar, Some(Bar::Fill { tab: t, .. }) if *t == tab) {
        st.bar = None;
        app.hide_infobar(BAR_FILL);
    }
}

pub fn tick(_app: &mut App) {}

pub fn infobar(app: &mut App, id: &str, cmd: &str) {
    if ![BAR_SAVE, BAR_AF_SAVE, BAR_FILL, BAR_MSG].contains(&id) {
        return;
    }
    app.hide_infobar(id);
    let bar = app.features.passwords.bar.take();
    let v = vault_of(app);
    match (id, bar) {
        (BAR_SAVE, Some(Bar::Save { pending })) => {
            let r = match cmd {
                "save" => pending.accept(&v.passwords),
                "never" => pending.never(&v.passwords),
                _ => Ok(()),
            };
            match r {
                Ok(()) => refresh_pages(app, "passwords"),
                Err(e) => show_message(app, &format!("The password wasn't saved: {e}")),
            }
        }
        (BAR_AF_SAVE, Some(Bar::AutofillSave { mut offers })) => {
            if cmd != "save" || offers.is_empty() {
                return;
            }
            let first = offers.remove(0);
            match v.autofill.save(first.kind, &first.fields, None) {
                Ok(_) => {
                    refresh_pages(app, "autofill");
                    // a card and an address in one form: ask about the address next
                    if !offers.is_empty() {
                        show_autofill_save(app, offers);
                    }
                }
                Err(e) => show_message(app, &format!("That wasn't saved: {e}")),
            }
        }
        (BAR_FILL, Some(Bar::Fill { tab, origin, section, ids })) => {
            if let Some(i) = cmd.strip_prefix("fill:").and_then(|n| n.parse::<usize>().ok()) {
                if let Some(entry) = ids.get(i) {
                    fill(app, tab, &origin, section, entry);
                }
            } else if cmd == "manage" {
                app.open(if section.is_none() { "pelagic://passwords" } else { "pelagic://autofill" }, true);
            } else {
                app.features.passwords.dismissed.insert((tab, fill_key(&origin, section)));
            }
        }
        _ => {}
    }
}

pub fn agent_step(_app: &mut App, _tab: agent::TabId, _step: &agent::Step) -> Option<agent::ActionResult> {
    None
}

pub fn exit(_app: &mut App) {}

// ---------------------------------------------------------------- pelagic://passwords and pelagic://autofill
pub fn serve(store: &Store, name: &str, _query: &str) -> Option<String> {
    match name {
        "passwords" => Some(pages::passwords_page(&vault(&store.root), store.get_bool("save_passwords", true))),
        "autofill" => Some(pages::autofill_page(&vault(&store.root), store.get_bool("autofill", true))),
        _ => None,
    }
}

/// Tabs showing pelagic://<name> (with or without #section).
fn page_tabs(app: &App, name: &str) -> Vec<u32> {
    let want = format!("pelagic://{name}");
    app.tabs
        .iter()
        .filter(|t| {
            let d = display_url(&t.url);
            d.strip_prefix(&want).is_some_and(|rest| rest.is_empty() || rest.starts_with(['#', '?', '/']))
        })
        .map(|t| t.id)
        .collect()
}

fn refresh_pages(app: &App, name: &str) {
    for id in page_tabs(app, name) {
        app.push_to_tab(id, "location.reload()");
    }
}

/// Calls `window.<func>(arg)` in the pages named `name`; `active_only` limits it to the tab being shown.
fn push_page(app: &App, name: &str, func: &str, arg: &Value, active_only: bool) {
    let active = app.active_tab_id();
    for id in page_tabs(app, name) {
        if !active_only || Some(id) == active {
            app.push_to_tab(id, &format!("window.{func} && window.{func}({arg})"));
        }
    }
}

fn notice(app: &App, name: &str, title: &str, text: &str, reload: bool) {
    push_page(app, name, "pelagicNotice", &json!({"title": title, "text": text, "reload": reload}), false);
}

const AGENT_BUSY: &str = "Not while the AI agent is working. Stop it first (passwords are never shown to the AI).";

pub fn internal_command(app: &mut App, msg: &Value) -> Option<Effect> {
    let cmd = msg["cmd"].as_str().unwrap_or("");
    if !(cmd.starts_with("pw_") || cmd.starts_with("af_")) {
        return None;
    }
    let s = |k: &str| msg[k].as_str().unwrap_or("").to_string();
    let v = vault_of(app);
    match cmd {
        "pw_google_import" => {
            if agent_busy(app) {
                notice(app, "passwords", "Passwords", AGENT_BUSY, false);
                return Some(Effect::None);
            }
            app.features.passwords.google.start();
            app.open(vault::passwords::GOOGLE_EXPORT_URL, true);
            app.show_infobar(BAR_MSG, "Sign in to Google if asked, then choose Export passwords. Pelagic imports the \
                file and deletes it straight away.", &[("ok", "OK")]);
            app.features.passwords.bar = Some(Bar::Message);
            return Some(Effect::None);
        }
        "pw_setting" => {
            let key = s("key");
            if key == "save_passwords" || key == "autofill" {
                app.store.lock().unwrap().set(&key, Value::Bool(msg["value"].as_bool().unwrap_or(true)));
            }
        }
        "pw_reveal" | "pw_copy" => {
            if agent_busy(app) {
                notice(app, "passwords", "Passwords", AGENT_BUSY, false);
                return Some(Effect::None);
            }
            let Some(login) = v.passwords.get(&s("id")) else { return Some(Effect::None) };
            if cmd == "pw_reveal" {
                push_page(app, "passwords", "pelagicReveal", &json!({"id": login.id, "password": login.password}), true);
            } else {
                match vault::clipboard::copy_secret(&login.password, Duration::from_secs(30)) {
                    Ok(()) => push_page(app, "passwords", "pelagicToast", &json!("Password copied. The clipboard is cleared in 30 seconds."), true),
                    Err(e) => notice(app, "passwords", "Copy password", &format!("Couldn't copy it: {e}"), false),
                }
            }
        }
        "pw_save" => {
            // add (no id) or edit; an empty password when editing keeps the saved one
            if agent_busy(app) {
                notice(app, "passwords", "Passwords", AGENT_BUSY, false);
                return Some(Effect::None);
            }
            let origin = origin_of(&s("origin"));
            if origin.is_empty() {
                notice(app, "passwords", "Site", "Enter a web address such as https://example.com.", false);
                return Some(Effect::None);
            }
            let (id, password) = (s("id"), s("password"));
            let r = if id.is_empty() {
                if password.is_empty() {
                    notice(app, "passwords", "Password", "The password can't be empty.", false);
                    return Some(Effect::None);
                }
                v.passwords.add(&origin, &s("username"), &password, &s("note")).map(|_| ())
            } else {
                v.passwords.update(&id, LoginChanges {
                    origin: Some(origin),
                    username: Some(s("username")),
                    password: (!password.is_empty()).then_some(password),
                    note: Some(s("note")),
                })
            };
            return Some(after_change(app, "passwords", r.map_err(|e| e.to_string())));
        }
        "pw_delete" => return Some(after_change(app, "passwords", v.passwords.delete(&s("id")).map_err(|e| e.to_string()))),
        "pw_never_remove" => {
            return Some(after_change(app, "passwords", v.passwords.remove_never(&s("origin")).map_err(|e| e.to_string())));
        }
        "pw_open_site" => {
            if let Some(l) = v.passwords.get(&s("id")) {
                return Some(Effect::Open { url: format!("{}/", l.origin), new_tab: true });
            }
        }
        "pw_import" => {
            if agent_busy(app) {
                notice(app, "passwords", "Passwords", AGENT_BUSY, false);
                return Some(Effect::None);
            }
            match v.passwords.import_csv_str(&s("text")) {
                Ok((added, updated, skipped)) => notice(app, "passwords", "Import finished", &format!(
                    "Added {added}, updated {updated}, skipped {skipped}.\n\nDelete the CSV file now: it holds your passwords unencrypted."), true),
                Err(e) => notice(app, "passwords", "Import failed", &format!("Couldn't read that file: {e}"), false),
            }
        }
        "pw_export" => {
            if agent_busy(app) {
                notice(app, "passwords", "Passwords", AGENT_BUSY, false);
                return Some(Effect::None);
            }
            let dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
            let mut path = dir.join("Pelagic Passwords.csv");
            let mut n = 1;
            while path.exists() {
                path = dir.join(format!("Pelagic Passwords ({n}).csv"));
                n += 1;
            }
            match v.passwords.export_csv(&path) {
                Ok(()) => notice(app, "passwords", "Export finished", &format!(
                    "Saved {} passwords to {}\n\nThe file is not encrypted: import it where you need it, then delete it.",
                    v.passwords.logins().len(), path.display()), false),
                Err(e) => notice(app, "passwords", "Export failed", &e.to_string(), false),
            }
        }
        "pw_checkup" => {
            let logins = v.passwords.logins();
            if logins.is_empty() {
                push_page(app, "passwords", "pelagicCheckup", &json!({"status": "No saved passwords to check.", "items": []}), false);
                return Some(Effect::None);
            }
            let ui = app.ui();
            std::thread::spawn(move || {
                let out = vault::pwcheck::checkup(&logins, &mut |p| vault::pwcheck::fetch_range(p));
                let result = checkup_report(&logins, &out);
                ui.run(move |app| push_page(app, "passwords", "pelagicCheckup", &result, false));
            });
        }
        "af_save" => {
            let kind = if s("kind") == "cards" { Kind::Cards } else { Kind::Addresses };
            let id = s("id");
            let mut fields: HashMap<String, String> = msg["fields"]
                .as_object()
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
                .unwrap_or_default();
            fields.remove("cc_csc");
            if let Err(why) = check_autofill(&v, kind, &id, &mut fields) {
                notice(app, "autofill", if kind == Kind::Cards { "Card number" } else { "Address" }, why, false);
                return Some(Effect::None);
            }
            let r = v.autofill.save(kind, &fields, (!id.is_empty()).then_some(id.as_str())).map(|_| ());
            return Some(after_change(app, "autofill", r.map_err(|e| e.to_string())));
        }
        "af_delete" => {
            let kind = if s("kind") == "cards" { Kind::Cards } else { Kind::Addresses };
            return Some(after_change(app, "autofill", v.autofill.delete(kind, &s("id")).map_err(|e| e.to_string())));
        }
        _ => return None,
    }
    Some(Effect::None)
}

fn after_change(app: &App, page: &'static str, r: Result<(), String>) -> Effect {
    match r {
        Ok(()) => Effect::Refresh(page),
        Err(e) => {
            notice(app, page, "Not saved", &e, false);
            Effect::None
        }
    }
}

/// Validates an address/card from the autofill page; an empty card number when editing keeps the saved one.
fn check_autofill(v: &Vault, kind: Kind, id: &str, fields: &mut HashMap<String, String>) -> Result<(), &'static str> {
    match kind {
        Kind::Addresses => {
            if vault::autofill::ADDRESS_FIELDS.iter().all(|k| fields.get(*k).is_none_or(|x| x.trim().is_empty())) {
                return Err("Fill in at least one field.");
            }
        }
        Kind::Cards => {
            let number = fields.get("cc_number").cloned().unwrap_or_default();
            if number.trim().is_empty() && !id.is_empty() {
                let old = v.autofill.get(Kind::Cards, id).map(|it| it.field("cc_number").to_string()).unwrap_or_default();
                fields.insert("cc_number".into(), old);
            } else if !af::luhn_ok(&number) {
                return Err("That doesn't look like a valid card number.");
            }
        }
    }
    Ok(())
}

/// The checkup for the page: sites, usernames and reasons, never the passwords.
fn checkup_report(logins: &[vault::Login], out: &vault::pwcheck::Checkup) -> Value {
    let mut rows: Vec<(&vault::Login, &vault::pwcheck::Issue)> =
        logins.iter().filter_map(|l| out.issues.get(&l.id).map(|i| (l, i))).collect();
    rows.sort_by_key(|(_, i)| (i.leaked == 0, std::cmp::Reverse(i.reused), !i.weak));
    let items: Vec<Value> = rows
        .iter()
        .map(|(l, i)| {
            let mut why = vec![];
            if i.leaked > 0 {
                why.push(format!("found in data breaches ({} times)", thousands(i.leaked)));
            }
            if i.reused > 0 {
                why.push(format!("also used on {} other saved login{}", i.reused, if i.reused > 1 { "s" } else { "" }));
            }
            if i.weak {
                why.push("easy to guess".into());
            }
            let mut why = why.join("; ");
            if let Some(c) = why.get(..1) {
                why = c.to_uppercase() + &why[1..];
            }
            json!({"id": l.id, "site": display_site(&l.origin), "username": l.username, "why": why, "leaked": i.leaked > 0})
        })
        .collect();
    let leaked = out.issues.values().filter(|i| i.leaked > 0).count();
    let status = if !out.error.is_empty() {
        format!("Checked for reuse and weak passwords, but {}.", out.error)
    } else if out.issues.is_empty() {
        format!("All {} passwords look fine.", out.checked)
    } else if leaked > 0 {
        format!("{} of {} need attention, {leaked} of them leaked.", out.issues.len(), out.checked)
    } else {
        format!("{} of {} need attention.", out.issues.len(), out.checked)
    };
    json!({"status": status, "items": items})
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pelagic-pw-test-{tag}-{}", vault::secretbox::new_id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn test_vault(root: &Path) -> Vault {
        // the key-file scheme, so tests don't depend on DPAPI or a keyring
        let sb = Arc::new(SecretBox::sealed(root, None, true));
        Vault {
            passwords: PasswordStore::new(root, sb.clone()),
            autofill: AutofillStore::new(root, sb.clone()),
            flow: LoginFlow::new(),
            sb,
        }
    }

    fn ctx() -> PageContext {
        PageContext { enabled: true, private: false, agent_busy: false, current_tab: true }
    }

    fn msg(v: Value) -> PageMessage {
        PageMessage::parse(&v.to_string()).unwrap()
    }

    const SITE: &str = "http://localhost:8000";

    #[test]
    fn submit_offers_save_then_unchanged_then_update() {
        let root = temp_dir("submit");
        let v = test_vault(&root);
        let submit = |pw: &str| msg(json!({"type": "pw.submit", "username": "alice", "password": pw}));
        let Action::OfferSave(p) = decide(&v, SITE, &submit("hunter2-test"), ctx(), ctx()) else { panic!("no offer") };
        assert_eq!(p.button(), "Save");
        assert!(p.offers_never());
        assert_eq!(plain(&p.text()), "Save password for alice for localhost?");
        p.accept(&v.passwords).unwrap();
        // the same password again: nothing to ask
        assert_eq!(decide(&v, SITE, &submit("hunter2-test"), ctx(), ctx()), Action::None);
        // a new one: update
        let Action::OfferSave(p) = decide(&v, SITE, &submit("changed-test"), ctx(), ctx()) else { panic!("no update") };
        assert_eq!(p.button(), "Update");
        assert!(!p.offers_never());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_agent_and_never_stop_the_save_prompt() {
        let root = temp_dir("never");
        let v = test_vault(&root);
        let m = msg(json!({"type": "pw.submit", "username": "bob", "password": "pw-test-1"}));
        let off = PageContext { enabled: false, ..ctx() };
        assert_eq!(decide(&v, SITE, &m, off, ctx()), Action::None);
        let busy = PageContext { agent_busy: true, ..ctx() };
        assert_eq!(decide(&v, SITE, &m, busy, ctx()), Action::None);
        assert_eq!(decide(&v, "", &m, ctx(), ctx()), Action::None, "no origin (file:, data:)");
        let Action::OfferSave(p) = decide(&v, SITE, &m, ctx(), ctx()) else { panic!() };
        p.never(&v.passwords).unwrap();
        assert_eq!(decide(&v, SITE, &m, ctx(), ctx()), Action::None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn two_page_login_remembers_the_username() {
        let root = temp_dir("twopage");
        let v = test_vault(&root);
        decide(&v, SITE, &msg(json!({"type": "pw.username", "username": "carol"})), ctx(), ctx());
        let m = msg(json!({"type": "pw.submit", "username": "", "password": "pw-test-2"}));
        let Action::OfferSave(p) = decide(&v, SITE, &m, ctx(), ctx()) else { panic!() };
        assert_eq!(p.username, "carol");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn fill_offers_only_matching_logins_and_scripts_are_origin_guarded() {
        let root = temp_dir("fill");
        let v = test_vault(&root);
        let l = v.passwords.add(SITE, "dave", "pw-test-3", "").unwrap();
        v.passwords.add("https://other.example", "eve", "pw-test-4", "").unwrap();
        let focus = msg(json!({"type": "pw.focus", "x": 1, "y": 2, "password": true}));
        let Action::OfferFill { section: None, choices } = decide(&v, SITE, &focus, ctx(), ctx()) else { panic!() };
        assert_eq!(choices, vec![(l.id.clone(), "dave".to_string())]);
        // not in a background tab, nor while the agent works, nor with nothing saved for the site
        assert_eq!(decide(&v, SITE, &focus, PageContext { current_tab: false, ..ctx() }, ctx()), Action::None);
        assert_eq!(decide(&v, SITE, &focus, PageContext { agent_busy: true, ..ctx() }, ctx()), Action::None);
        assert_eq!(decide(&v, "https://nothing.example", &focus, ctx(), ctx()), Action::None);
        // a login of another site is never filled
        assert!(v.flow.fill_script(&v.passwords, &l.id, "https://other.example").is_none());
        let script = v.flow.fill_script(&v.passwords, &l.id, SITE).unwrap();
        let g = guarded(SITE, &script);
        assert!(g.starts_with("(function(){if(location.origin===\"http://localhost:8000\"){window.__wfFill"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn autofill_offers_and_fill_menu() {
        let root = temp_dir("af");
        let v = test_vault(&root);
        let data = json!({"type": "af.submit", "data": {"name": "Test Person", "street": "1 Test St", "city": "Testville",
                          "cc_number": "4242 4242 4242 4242", "cc_exp": "12/30", "cc_csc": "123"}});
        let Action::OfferAutofillSave(offers) = decide(&v, SITE, &msg(data.clone()), ctx(), ctx()) else { panic!() };
        assert_eq!(offers.len(), 2);
        assert_eq!(offers[0].kind, Kind::Cards);
        assert!(!offers[0].fields.contains_key("cc_csc"));
        for o in &offers {
            v.autofill.save(o.kind, &o.fields, None).unwrap();
        }
        assert_eq!(decide(&v, SITE, &msg(data), ctx(), ctx()), Action::None, "already saved");
        let focus = msg(json!({"type": "af.focus", "x": 0, "y": 0, "section": "card"}));
        let Action::OfferFill { section: Some(Kind::Cards), choices } = decide(&v, SITE, &focus, ctx(), ctx()) else { panic!() };
        assert!(choices[0].1.starts_with("Visa •••• 4242"));
        let off = PageContext { enabled: false, ..ctx() };
        assert_eq!(decide(&v, SITE, &focus, ctx(), off), Action::None, "autofill switched off");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn card_edit_keeps_number_and_validates() {
        let root = temp_dir("card");
        let v = test_vault(&root);
        let mut f: HashMap<String, String> = [("cc_number".to_string(), "4111 1111 1111 1111".to_string())].into();
        assert!(check_autofill(&v, Kind::Cards, "", &mut f).is_ok());
        let it = v.autofill.save(Kind::Cards, &f, None).unwrap();
        let mut edit: HashMap<String, String> = [("cc_number".to_string(), String::new()), ("cc_name".into(), "T".into())].into();
        check_autofill(&v, Kind::Cards, it.id(), &mut edit).unwrap();
        assert_eq!(edit["cc_number"], "4111111111111111");
        let mut bad: HashMap<String, String> = [("cc_number".to_string(), "1234".to_string())].into();
        assert!(check_autofill(&v, Kind::Cards, "", &mut bad).is_err());
        let mut empty = HashMap::new();
        assert!(check_autofill(&v, Kind::Addresses, "", &mut empty).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn migrates_missing_files_only() {
        let (from, to) = (temp_dir("py"), temp_dir("rs"));
        std::fs::write(from.join("passwords.dat"), "PY-PW").unwrap();
        std::fs::write(from.join("autofill.dat"), "PY-AF").unwrap();
        std::fs::write(to.join("autofill.dat"), "RS-AF").unwrap();
        assert_eq!(migrate(&to, &from), vec!["passwords.dat"]);
        assert_eq!(std::fs::read_to_string(to.join("passwords.dat")).unwrap(), "PY-PW");
        assert_eq!(std::fs::read_to_string(to.join("autofill.dat")).unwrap(), "RS-AF");
        assert_eq!(std::fs::read_to_string(from.join("passwords.dat")).unwrap(), "PY-PW", "source untouched");
        assert!(migrate(&to, &from).is_empty(), "never twice");
        assert!(migrate(&from, &from).is_empty());
        let _ = std::fs::remove_dir_all(from);
        let _ = std::fs::remove_dir_all(to);
    }

    #[test]
    fn checkup_report_has_no_passwords() {
        let root = temp_dir("check");
        let v = test_vault(&root);
        v.passwords.add(SITE, "a", "Secret-Test-Pw-111", "").unwrap();
        v.passwords.add("https://b.example", "b", "Secret-Test-Pw-111", "").unwrap();
        v.passwords.add("https://c.example", "c", "abc", "").unwrap();
        let logins = v.passwords.logins();
        let out = vault::pwcheck::checkup(&logins, &mut |_| Ok(String::new()));
        let r = checkup_report(&logins, &out);
        let text = r.to_string();
        assert!(!text.contains("Secret-Test-Pw-111") && !text.contains("\"abc\""));
        assert_eq!(r["items"].as_array().unwrap().len(), 3);
        assert_eq!(r["status"], "3 of 3 need attention.");
        assert_eq!(thousands(1234567), "1,234,567");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pages_have_no_passwords_or_ipc_global() {
        let root = temp_dir("pages");
        let v = test_vault(&root);
        v.passwords.add(SITE, "<b>frank</b>", "Page-Secret-Test", "").unwrap();
        let mut card = HashMap::new();
        card.insert("cc_number".to_string(), "4242424242424242".to_string());
        v.autofill.save(Kind::Cards, &card, None).unwrap();
        for page in [pages::passwords_page(&v, true), pages::autofill_page(&v, true)] {
            assert!(!page.contains("Page-Secret-Test"));
            assert!(!page.contains("4242424242424242"), "full card numbers stay out of the page");
            assert!(!page.contains("<b>frank"), "user data is escaped");
            for bad in ["function ipc(", "var ipc", "let ipc", "const ipc"] {
                assert!(!page.contains(bad));
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn google_import_reports_download_import_and_removal_separately() {
        let file = Path::new("C:/profile/google-import-1.csv");
        let done = google_report(Some(Ok((2, 1, 0))), Ok(()), file);
        assert!(done.contains("2 added") && done.ends_with("The exported file was deleted."));
        let unreadable = google_report(Some(Err("not a CSV".into())), Ok(()), file);
        assert!(unreadable.starts_with("Couldn't import") && !unreadable.contains("Imported"));
        let kept = google_report(Some(Ok((2, 0, 0))), Err("in use".into()), file);
        assert!(kept.contains("2 added") && kept.contains("could NOT be deleted (in use)"));
        assert!(!kept.contains("was deleted") && kept.contains("google-import-1.csv"));
        let cut_off = google_report(None, Ok(()), file);
        assert!(cut_off.contains("nothing was imported") && !cut_off.contains("deleted"));
        let cut_off_kept = google_report(None, Err("in use".into()), file);
        assert!(cut_off_kept.contains("could NOT be deleted"));
    }

    #[test]
    fn exports_left_by_an_earlier_run_are_removed() {
        let root = temp_dir("leftovers");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["google-import-41.csv", "Unconfirmed 77.crdownload", "settings.json", "My Passwords.csv"] {
            std::fs::write(root.join(name), "x").unwrap();
        }
        assert_eq!(clear_exports(&root), (2, vec![]));
        assert!(!root.join("google-import-41.csv").exists() && !root.join("Unconfirmed 77.crdownload").exists());
        assert!(root.join("settings.json").exists() && root.join("My Passwords.csv").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
