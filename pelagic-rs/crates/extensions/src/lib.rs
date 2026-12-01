//! Pelagic extensions, ported from the Python app: userscripts and the person's own site scripts and styles (per
//! profile), the built-in gallery and dark mode, the opt-in memory notes file and the sleeping-tabs rules.
//!
//! The app injects scripts with [`Extensions::init_script`] (or per page with [`Extensions::page_script`]); see
//! [`shim`] for the GM_* API and the `window.ipc` messages scripts send.

pub mod darkmode;
pub mod editor;
pub mod gallery;
pub mod matching;
pub mod memory;
pub mod meta;
pub mod shim;
pub mod sleeper;
pub mod store;
pub mod updates;

pub use matching::{Matcher, Rule, injectable_url};
pub use meta::{Meta, RunAt, compare_versions, header_for, is_newer, parse_meta, site_patterns};
pub use shim::{MenuCommand, menu_commands_js, parse_menu_commands, run_menu_command_js};
pub use store::{Extension, Extensions, PageScript, Requires};
pub use updates::{Fetch, HttpFetcher, is_userscript_url};
/// The `url` crate, for the app (which has no direct dependency on it).
pub use url;
