//! Sign in with OpenRouter (OAuth PKCE), the same flow as the Python app's oauth.py: log in on openrouter.ai instead of
//! pasting an API key. The tab catches the localhost callback itself (nothing listens on the port), the state value is
//! checked, the code is exchanged off the UI thread, and the key is saved encrypted (vault) like any other API key.
//! Claude.ai / Claude Code subscription logins only work in Anthropic's own apps, so they aren't offered.

use crate::App;
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const AUTH_URL: &str = "https://openrouter.ai/auth";
pub const CALLBACK: &str = "http://localhost:47319/pelagic-openrouter";
const LIFETIME: Duration = Duration::from_secs(15 * 60);

struct Pending {
    verifier: String,
    state: String,
    started: Instant,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

fn exchange_url() -> String {
    std::env::var("PELAGIC_OPENROUTER_EXCHANGE").unwrap_or_else(|_| "https://openrouter.ai/api/v1/auth/keys".into())
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

/// A fresh sign-in: returns the OpenRouter page to open.
pub fn start() -> String {
    let verifier = b64(&vault::crypto::random_bytes(48));
    let state = b64(&vault::crypto::random_bytes(16));
    let challenge = b64(&Sha256::digest(verifier.as_bytes()));
    *PENDING.lock().unwrap() = Some(Pending { verifier, state: state.clone(), started: Instant::now() });
    format!("{AUTH_URL}?callback_url={}&code_challenge={challenge}&code_challenge_method=S256&key_label=Pelagic&state={state}",
            urlencoding::encode(CALLBACK))
}

pub fn is_callback(url: &str) -> bool {
    url.starts_with(CALLBACK)
}

/// The code and verifier from the callback address, or the reason it's refused. A sign-in can be used only once.
pub fn take_code(url: &str) -> Result<(String, String), String> {
    let pending = PENDING.lock().unwrap().take();
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    let q = crate::pages_glue::parse_query(query);
    let Some(p) = pending.filter(|p| p.started.elapsed() <= LIFETIME) else {
        return Err("That sign-in link has expired. Start again from Settings.".into());
    };
    if q.get("state").map(String::as_str) != Some(p.state.as_str()) {
        return Err("That sign-in didn't come from this Pelagic, so it was ignored.".into());
    }
    match q.get("code").filter(|c| !c.is_empty()) {
        Some(code) => Ok((code.clone(), p.verifier)),
        None => Err("OpenRouter didn't sign you in (it may have been cancelled).".into()),
    }
}

/// Runs off the UI thread: code + verifier -> the user's OpenRouter API key.
pub fn exchange(code: &str, verifier: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .into();
    let body = json!({"code": code, "code_verifier": verifier, "code_challenge_method": "S256"}).to_string();
    let mut resp = agent.post(&exchange_url()).header("Content-Type", "application/json").send(body.as_bytes())
        .map_err(|e| format!("Couldn't reach OpenRouter: {e}"))?;
    let status = resp.status().as_u16();
    let raw = resp.body_mut().read_to_string().unwrap_or_default();
    if status != 200 {
        return Err(format!("OpenRouter refused the sign-in (HTTP {status}). Try again."));
    }
    serde_json::from_str::<Value>(&raw).ok().and_then(|v| v["key"].as_str().map(String::from)).filter(|k| !k.is_empty())
        .ok_or_else(|| "OpenRouter's answer had no key in it. Try again.".into())
}

impl App {
    /// Opens OpenRouter's sign-in page in a new tab.
    pub fn openrouter_signin(&mut self) {
        let url = start();
        self.new_tab(Some(url), false);
        self.show_infobar("openrouter", "Log in to OpenRouter and choose Authorize. Pelagic saves the key it gets, encrypted.",
                          &[("", "OK")]);
    }

    /// A tab reached the callback: exchange the code, save the key, switch Pelagic AI to OpenRouter.
    pub fn openrouter_callback(&mut self, tab: u32, url: String) {
        if let Some(i) = self.tabs.iter().position(|t| t.id == tab) {
            let home = self.home_url();
            let _ = self.tabs[i].view.load_url(&home);
        }
        let (code, verifier) = match take_code(&url) {
            Ok(v) => v,
            Err(e) => return self.show_infobar("openrouter", &e, &[("", "OK")]),
        };
        self.show_infobar("openrouter", "Finishing the OpenRouter sign-in…", &[]);
        let ui = self.ui();
        std::thread::spawn(move || {
            let out = exchange(&code, &verifier);
            ui.run(move |app| match out {
                Err(e) => app.show_infobar("openrouter", &e, &[("", "OK")]),
                Ok(key) => {
                    let root = app.store.lock().unwrap().root.clone();
                    let keys = vault::KeyStore::new(&root, std::sync::Arc::new(vault::SecretBox::new(&root)));
                    if let Err(e) = keys.set_key("openrouter", &key) {
                        return app.show_infobar("openrouter", &format!("Signed in, but the key couldn't be saved: {e}"), &[("", "OK")]);
                    }
                    if let Ok(mut map) = app.api_keys.lock() {
                        map.insert("openrouter".into(), key);
                    }
                    {
                        let mut store = app.store.lock().unwrap();
                        store.set("selected", json!("openrouter"));
                        store.set("panel_local", json!(false));
                    }
                    app.panel_init();
                    app.show_infobar("openrouter", "Signed in with OpenRouter. Pelagic AI now uses your OpenRouter account \
                                     (pick any model in the AI panel).", &[("", "OK")]);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_values_and_state() {
        let url = start();
        let verifier = PENDING.lock().unwrap().as_ref().unwrap().verifier.clone();
        assert!(url.contains(&format!("code_challenge={}", b64(&Sha256::digest(verifier.as_bytes())))));
        assert!(url.contains("code_challenge_method=S256") && !url.contains(&verifier));
        let state = PENDING.lock().unwrap().as_ref().unwrap().state.clone();
        assert!(take_code(&format!("{CALLBACK}?code=abc&state=forged")).is_err(), "forged state refused");
        assert!(take_code(&format!("{CALLBACK}?code=abc&state={state}")).is_err(), "a refused attempt ends the sign-in");
        let _ = start();
        let state = PENDING.lock().unwrap().as_ref().unwrap().state.clone();
        assert_eq!(take_code(&format!("{CALLBACK}?code=abc&state={state}")).unwrap().0, "abc");
        assert!(take_code(&format!("{CALLBACK}?code=abc&state={state}")).is_err(), "no replay");
    }
}
