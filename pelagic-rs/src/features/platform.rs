//! Unsafe-site warnings, folder sync, profiles, site permissions and tab groups (sync crate).
//! Hook functions are called by features/mod.rs; see there for when each runs.

use crate::App;
use crate::features::NavCheck;
use crate::pages_glue::Effect;
use crate::store::Store;
use serde_json::Value;

#[derive(Default)]
pub struct State {}

pub fn start(_app: &mut App) {}

pub fn init_scripts(_app: &mut App) -> Vec<String> {
    vec![]
}

pub fn nav_check(_app: &mut App) -> Option<NavCheck> {
    None
}

pub fn page_message(_app: &mut App, _tab: u32, _origin: &str, _msg: &Value) -> bool {
    false
}

pub fn page_load(_app: &mut App, _tab: u32, _url: &str, _finished: bool) {}

pub fn tick(_app: &mut App) {}

pub fn internal_command(_app: &mut App, _msg: &Value) -> Option<Effect> {
    None
}

pub fn serve(_store: &Store, _name: &str, _query: &str) -> Option<String> {
    None
}

pub fn infobar(_app: &mut App, _id: &str, _cmd: &str) {}

pub fn agent_step(_app: &mut App, _tab: agent::TabId, _step: &agent::Step) -> Option<agent::ActionResult> {
    None
}

pub fn tab_group(_app: &App, _tab: u32) -> Option<String> {
    None
}

pub fn exit(_app: &mut App) {}
