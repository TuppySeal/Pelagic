//! HTML for pelagic://passwords and pelagic://autofill, in the look of the other library pages (crates/pages).
//!
//! Neither page carries a password or a full card number: the passwords page asks for one password with
//! `{cmd:"pw_reveal", id}` when the user presses Show and gets it back through `window.pelagicReveal({id, password})`.
//! Commands (handled in passwords.rs `internal_command`): pw_setting, pw_reveal, pw_copy, pw_save, pw_delete,
//! pw_never_remove, pw_open_site, pw_import, pw_export, pw_checkup, af_save, af_delete. Replies come back through
//! `window.pelagicNotice({title, text, reload})`, `window.pelagicToast(text)` and `window.pelagicCheckup({status, items})`.

use super::Vault;
use serde_json::{Value, json};
use vault::autofill::{self as af, Kind};
use vault::passwords::display_site;

const SHELL: &str = include_str!("shell.html");
const PASSWORDS_BODY: &str = include_str!("passwords.html");
const PASSWORDS_JS: &str = include_str!("passwords.js");
const AUTOFILL_BODY: &str = include_str!("autofill.html");
const AUTOFILL_JS: &str = include_str!("autofill.js");

fn nonce() -> String {
    vault::crypto::random_bytes(16).iter().map(|b| format!("{b:02x}")).collect()
}

fn escape(s: &str) -> String {
    pages::escape(s)
}

/// A value as a JavaScript literal that is safe inside a `<script>` element.
fn js_data(v: &Value) -> String {
    let mut out = String::new();
    for c in v.to_string().chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}

fn shell(title: &str, current: &str, body: &str, script: &str, data: &Value) -> String {
    let nav: String = [("passwords", "Passwords", "pelagic://passwords"), ("autofill", "Addresses and cards", "pelagic://autofill")]
        .iter()
        .map(|(k, label, url)| {
            let on = if *k == current { " class=\"on\" aria-current=\"page\"" } else { "" };
            format!("<a href=\"#\" data-nav=\"{url}\"{on}>{label}</a>")
        })
        .collect();
    SHELL
        .replace("{{NONCE}}", &nonce())
        .replace("{{TITLE}}", &escape(title))
        .replace("{{NAV}}", &nav)
        .replace("{{BODY}}", body)
        .replace("{{SCRIPT}}", script)
        // last, so user data can never be taken for a placeholder
        .replace("{{DATA}}", &js_data(data))
}

pub fn passwords_page(v: &Vault, offer: bool) -> String {
    let logins: Vec<Value> = v
        .passwords
        .logins()
        .into_iter()
        .map(|l| json!({"id": l.id, "origin": l.origin, "site": display_site(&l.origin), "username": l.username, "note": l.note}))
        .collect();
    let data = json!({
        "logins": logins,
        "never": v.passwords.never_sites(),
        "offer": offer,
        "unreadable": v.passwords.unreadable(),
        "protectedBy": v.sb.protected_by(),
    });
    shell("Passwords", "passwords", PASSWORDS_BODY, PASSWORDS_JS, &data)
}

pub fn autofill_page(v: &Vault, offer: bool) -> String {
    let addresses: Vec<Value> = v
        .autofill
        .items(Kind::Addresses)
        .into_iter()
        .map(|it| {
            let f = it.fields(Kind::Addresses);
            json!({"id": it.id(), "label": af::address_label(&f), "fields": f})
        })
        .collect();
    let cards: Vec<Value> = v
        .autofill
        .items(Kind::Cards)
        .into_iter()
        .map(|it| {
            let f = it.fields(Kind::Cards);
            let num = af::digits(&f["cc_number"]);
            let last4 = num[num.len().saturating_sub(4)..].to_string();
            json!({"id": it.id(), "label": af::card_label(&f), "last4": last4, "fields": {
                "cc_name": f["cc_name"], "cc_month": f["cc_month"], "cc_year": f["cc_year"], "nickname": f["nickname"]}})
        })
        .collect();
    let data = json!({
        "addresses": addresses,
        "cards": cards,
        "offer": offer,
        "unreadable": v.autofill.unreadable(),
        "protectedBy": v.sb.protected_by(),
    });
    shell("Addresses and cards", "autofill", AUTOFILL_BODY, AUTOFILL_JS, &data)
}
