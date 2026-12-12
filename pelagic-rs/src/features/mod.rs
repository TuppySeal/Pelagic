//! Feature hooks: the app calls these at fixed points, and each feature module fills in its own part.
//! Each submodule owns its state struct and these functions (same names, with an `app: &mut App` first argument):
//!
//! - `start(app)`                        once, after the first tab opens
//! - `init_scripts(app) -> Vec<String>`   scripts every new web tab gets (with_initialization_script)
//! - `nav_check(app) -> Option<NavCheck>` a thread-safe check run in each tab's navigation handler
//! - `page_message(app, tab, origin, msg) -> bool`  IPC from a web page (not Pelagic's own pages); true = handled
//! - `page_load(app, tab, url, finished)` a tab started/finished loading a page
//! - `tick(app)`                          every 2 seconds (timers: automations, sync, sleeping tabs)
//! - `internal_command(app, msg) -> Option<Effect>`  commands from pelagic:// pages that pages_glue doesn't know
//! - `serve(store, name, query) -> Option<String>`  HTML for extra pelagic://<name> pages
//! - `infobar(app, id, cmd)`              a button on the toolbar's info bar was pressed (see App::show_infobar)
//! - `agent_step(app, tab, step) -> Option<ActionResult>`  agent steps the feature implements (groups, watches)
//! - `tab_group(app, tab) -> Option<String>`  colour of the tab's group, for the tab strip
//! - `exit(app)`                          the window is closing
//!
//! Every page script may only talk to the app through `window.ipc.postMessage(JSON.stringify({...}))` and must
//! never declare a global named `ipc` (wry's window.ipc is not configurable).

pub mod automations;
pub mod darkpages;
pub mod passwords;
pub mod platform;
pub mod privacy;
pub mod reading;
pub mod userscripts;

use crate::App;
use crate::pages_glue::Effect;
use crate::store::Store;
use serde_json::Value;
use std::sync::Arc;

/// Decides about a top-level navigation from a tab's navigation handler (any thread): Some(url) = show that
/// (internal) page instead, e.g. an unsafe-site warning.
pub type NavCheck = Arc<dyn Fn(u32, &str) -> Option<String> + Send + Sync>;

#[derive(Default)]
pub struct Features {
    pub passwords: passwords::State,
    pub userscripts: userscripts::State,
    pub automations: automations::State,
    pub platform: platform::State,
    pub darkpages: darkpages::State,
}

impl App {
    pub fn features_start(&mut self) {
        passwords::start(self);
        userscripts::start(self);
        automations::start(self);
        platform::start(self);
        crate::localfiles::start(self);
    }

    pub fn features_init_scripts(&mut self) -> Vec<String> {
        // (a private window fills in no passwords and runs no extensions)
        let mut v = if crate::private::is_private() { vec![] } else { passwords::init_scripts(self) };
        if !crate::private::is_private() {
            v.extend(userscripts::init_scripts(self));
        }
        v.extend(automations::init_scripts(self));
        v.extend(platform::init_scripts(self));
        v
    }

    pub fn features_nav_checks(&mut self) -> Vec<NavCheck> {
        [passwords::nav_check(self), userscripts::nav_check(self), automations::nav_check(self), platform::nav_check(self),
         crate::localfiles::nav_check(self)]
            .into_iter().flatten().collect()
    }

    pub fn features_page_message(&mut self, tab: u32, origin: &str, msg: &Value) -> bool {
        passwords::page_message(self, tab, origin, msg)
            || userscripts::page_message(self, tab, origin, msg)
            || automations::page_message(self, tab, origin, msg)
            || platform::page_message(self, tab, origin, msg)
    }

    pub fn features_page_load(&mut self, tab: u32, url: &str, finished: bool) {
        passwords::page_load(self, tab, url, finished);
        userscripts::page_load(self, tab, url, finished);
        darkpages::page_load(self, tab, url, finished);
        automations::page_load(self, tab, url, finished);
        platform::page_load(self, tab, url, finished);
    }

    pub fn features_tick(&mut self) {
        passwords::tick(self);
        userscripts::tick(self);
        darkpages::tick(self);
        automations::tick(self);
        platform::tick(self);
    }

    pub fn features_internal_command(&mut self, msg: &Value) -> Option<Effect> {
        passwords::internal_command(self, msg)
            .or_else(|| userscripts::internal_command(self, msg))
            .or_else(|| automations::internal_command(self, msg))
            .or_else(|| platform::internal_command(self, msg))
            .or_else(|| reading::internal_command(self, msg))
            .or_else(|| privacy::internal_command(self, msg))
    }

    pub fn features_infobar(&mut self, id: &str, cmd: &str) {
        passwords::infobar(self, id, cmd);
        userscripts::infobar(self, id, cmd);
        automations::infobar(self, id, cmd);
        platform::infobar(self, id, cmd);
        reading::infobar(self, id, cmd);
    }

    pub fn features_agent_step(&mut self, tab: agent::TabId, step: &agent::Step) -> Option<agent::ActionResult> {
        passwords::agent_step(self, tab, step)
            .or_else(|| userscripts::agent_step(self, tab, step))
            .or_else(|| automations::agent_step(self, tab, step))
            .or_else(|| platform::agent_step(self, tab, step))
    }

    pub fn features_tab_group(&self, tab: u32) -> Option<String> {
        platform::tab_group(self, tab)
    }

    pub fn features_exit(&mut self) {
        passwords::exit(self);
        userscripts::exit(self);
        automations::exit(self);
        platform::exit(self);
        crate::localfiles::exit(self);
    }
}

pub fn features_serve(store: &Store, name: &str, query: &str) -> Option<String> {
    passwords::serve(store, name, query)
        .or_else(|| userscripts::serve(store, name, query))
        .or_else(|| automations::serve(store, name, query))
        .or_else(|| platform::serve(store, name, query))
        .or_else(|| reading::serve(store, name, query))
        .or_else(|| privacy::serve(store, name, query))
}
