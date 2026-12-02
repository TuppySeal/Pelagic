//! Unsafe-site warnings, folder sync, profiles, site permissions and tab groups (sync crate).
//! Hook functions are called by features/mod.rs; see there for when each runs.
//!
//! Internal pages served here: pelagic://unsafe (the warning), pelagic://sync, pelagic://profiles and
//! pelagic://permissions. Their IPC commands are prefixed (unsafe_*, sync_*, profile_*, perm_*).

mod groups;
mod html;
#[allow(dead_code)] // the permission handler waits on main.rs (see permission_check)
mod perms;
mod profiles;
mod safe;
mod syncing;

use crate::App;
use crate::features::NavCheck;
use crate::pages_glue::Effect;
use crate::store::Store;
use serde_json::Value;
use std::path::{Path, PathBuf};

// for main.rs / agent_run.rs (see the report: they aren't wired in yet)
#[allow(unused_imports)]
pub use groups::{AUTO_KEY as AUTO_GROUP_KEY, Group, Groups};
#[allow(unused_imports)]
pub use perms::{PermissionCheck, permission_check};
#[allow(unused_imports)]
pub use safe::download_check;

#[derive(Default)]
pub struct State {
    safe: safe::SafeState,
    sync: syncing::SyncState,
    perms: perms::PermState,
    pub groups: Groups,
}

/// The main data folder (where profiles.json and the shared safe-browsing lists live): the profile folder itself
/// for the first profile, else the folder above `<main>/profiles/<id>`.
pub fn main_root(root: &Path) -> PathBuf {
    if let (Some(parent), Some(_)) = (root.parent(), root.file_name()) {
        if parent.file_name().is_some_and(|n| n == "profiles") {
            if let Some(main) = parent.parent() {
                return main.to_path_buf();
            }
        }
    }
    root.to_path_buf()
}

/// This window's profile id ("default" for the main data folder).
pub fn profile_id(root: &Path) -> String {
    let main = main_root(root);
    if main == root {
        sync::DEFAULT_ID.to_string()
    } else {
        root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| sync::DEFAULT_ID.into())
    }
}

/// The name of this window's profile, for the ⋮ menu ("" if profiles.json doesn't know it).
pub fn current_profile_name(app: &App) -> String {
    let root = app.store.lock().unwrap().root.clone();
    let profiles = sync::profiles::Profiles::load(main_root(&root));
    profiles.get(&profile_id(&root)).map(|p| p.name.clone()).unwrap_or_default()
}

pub fn start(app: &mut App) {
    safe::start(app);
    profiles::start(app);
    syncing::start(app);
}

pub fn init_scripts(_app: &mut App) -> Vec<String> {
    vec![]
}

pub fn nav_check(app: &mut App) -> Option<NavCheck> {
    Some(safe::nav_check(app))
}

pub fn page_message(_app: &mut App, _tab: u32, _origin: &str, _msg: &Value) -> bool {
    false
}

pub fn page_load(app: &mut App, _tab: u32, _url: &str, finished: bool) {
    groups::page_load(app, finished);
}

pub fn tick(app: &mut App) {
    safe::tick(app);
    syncing::tick(app);
    let live: Vec<u32> = app.tabs.iter().map(|t| t.id).collect();
    if app.features.platform.groups.prune(&live) {
        app.render();
    }
}

pub fn internal_command(app: &mut App, msg: &Value) -> Option<Effect> {
    let cmd = msg["cmd"].as_str().unwrap_or("");
    if cmd.starts_with("unsafe_") {
        safe::command(app, cmd, msg)
    } else if cmd.starts_with("sync_") {
        syncing::command(app, cmd, msg)
    } else if cmd.starts_with("profile_") {
        profiles::command(app, cmd, msg)
    } else if cmd.starts_with("perm_") {
        perms::command(app, cmd, msg)
    } else if cmd.starts_with("group_") || cmd == "ungroup_tabs" {
        groups::command(app, cmd, msg)
    } else {
        None
    }
}

pub fn serve(store: &Store, name: &str, query: &str) -> Option<String> {
    match name {
        "unsafe" => Some(safe::page(query)),
        "sync" => Some(syncing::page(store)),
        "profiles" => Some(profiles::page(store)),
        "permissions" => Some(perms::page(store)),
        _ => None,
    }
}

pub fn infobar(app: &mut App, id: &str, cmd: &str) {
    perms::infobar(app, id, cmd);
}

pub fn agent_step(app: &mut App, _tab: agent::TabId, step: &agent::Step) -> Option<agent::ActionResult> {
    groups::agent_step(app, step)
}

pub fn tab_group(app: &App, tab: u32) -> Option<String> {
    app.features.platform.groups.color_of(tab)
}

/// The name of the tab's group for the agent's tab list (`Some("")` = an unnamed group).
#[allow(dead_code)] // used once main.rs installs it
pub fn group_name(app: &App, tab: u32) -> Option<String> {
    app.features.platform.groups.name_of(tab)
}

pub fn exit(app: &mut App) {
    syncing::exit(app);
}
