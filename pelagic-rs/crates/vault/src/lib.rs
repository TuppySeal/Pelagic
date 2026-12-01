//! Pelagic's saved secrets, ported from the Python app (secretbox, passwords, autofill, pwcheck, pwguard and the
//! API-key part of store). Files stay compatible with what the Python app wrote.

pub mod autofill;
pub mod clipboard;
pub mod crypto;
mod csv;
mod encfile;
pub mod keys;
pub mod passwords;
pub mod pwcheck;
pub mod pwguard;
pub mod secretbox;

pub use autofill::{AutofillStore, Item, Kind};
pub use keys::KeyStore;
pub use passwords::{Login, LoginChanges, LoginFlow, PageContext, PasswordStore, PendingSave, SaveDecision};
pub use secretbox::{KeyringBackend, SecretBox, SecretError, SystemKeyring};

use serde_json::{Map, Value};

/// Both page scripts, to add as one initialization script (top frame) to every non-background tab.
pub fn page_script() -> String {
    format!("{}\n{}", passwords::PAGE_JS, autofill::PAGE_JS)
}

/// A message posted by [`page_script`] through `window.ipc.postMessage`. Pages can forge these, so they only
/// ever lead to menus and prompts, never to handing out a password.
#[derive(Clone, Debug, PartialEq)]
pub enum PageMessage {
    /// `pw.focus`: a login field got focus at (x, y) CSS px in the viewport (left, bottom of the field).
    PasswordFocus { x: f64, y: f64, password: bool },
    /// `pw.submit`: a login form was sent.
    PasswordSubmit { username: String, password: String, new_password: bool },
    /// `pw.username`: the first page of a two-page login was sent.
    UsernameSeen { username: String },
    /// `af.focus`: an address or card field got focus; section is "address" or "card".
    AutofillFocus { x: f64, y: f64, section: String },
    /// `af.submit`: a form with address or card fields was sent.
    AutofillSubmit { data: Map<String, Value> },
}

impl PageMessage {
    /// None for anything that isn't one of the vault's messages (other code may share window.ipc).
    pub fn parse(msg: &str) -> Option<PageMessage> {
        let v: Value = serde_json::from_str(msg).ok()?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let f = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        Some(match v.get("type")?.as_str()? {
            "pw.focus" => PageMessage::PasswordFocus { x: f("x"), y: f("y"), password: b("password") },
            "pw.submit" => PageMessage::PasswordSubmit {
                username: s("username"),
                password: s("password"),
                new_password: b("newPassword"),
            },
            "pw.username" => PageMessage::UsernameSeen { username: s("username") },
            "af.focus" => PageMessage::AutofillFocus {
                x: f("x"),
                y: f("y"),
                section: if s("section") == "card" { "card".into() } else { "address".into() },
            },
            "af.submit" => PageMessage::AutofillSubmit { data: v.get("data")?.as_object()?.clone() },
            _ => return None,
        })
    }
}
