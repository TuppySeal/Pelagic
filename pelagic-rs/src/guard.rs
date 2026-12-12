//! What keeps a web page from commanding the browser.
//!
//! Every web page gets a small script (`PAGE_SCRIPT` in main.rs) that passes the browser's shortcuts on to the app.
//! The page shares that channel and could write the same message itself, so a shortcut counts only with a word made
//! afresh for each run, which the script holds and the page can't see. The webviews that show the app's own pages
//! (toolbar, AI panel, resource limiter, downloads) never take a web page in their place.

use crate::store::is_internal;
use serde_json::Value;
use std::sync::{Arc, LazyLock, Mutex};
use wry::{NewWindowResponse, WebViewBuilder};

static KEY_WORD: LazyLock<String> =
    LazyLock::new(|| vault::crypto::random_bytes(16).iter().map(|b| format!("{b:02x}")).collect());

/// The page script with this run's word in it.
pub fn page_script(script: &str) -> String {
    script.replace("__KEY_WORD__", &KEY_WORD)
}

/// The shortcut a page's message asks for; None unless the page script sent it.
pub fn page_key(msg: &Value) -> Option<&str> {
    if msg["word"].as_str()? != KEY_WORD.as_str() {
        return None;
    }
    msg["key"].as_str()
}

/// A webview showing one page of the app's own (toolbar, AI panel, resource limiter): it counts the loads the app has
/// asked for and refuses every other one.
#[derive(Clone)]
pub struct OwnPage(Arc<Mutex<u32>>);

impl OwnPage {
    /// For a webview about to be made with its page: that first load is the one it takes.
    pub fn first_load() -> Self {
        Self(Arc::new(Mutex::new(1)))
    }

    /// Call before loading the page into the webview again.
    pub fn loading_again(&self) {
        *self.0.lock().unwrap() += 1;
    }

    /// A page is starting to load: true if the app asked for it.
    fn take(&self) -> bool {
        let mut due = self.0.lock().unwrap();
        let asked = *due > 0;
        *due = due.saturating_sub(1);
        asked
    }

    /// No other page can take its place (a link dropped on it would), and it opens no windows.
    pub fn lock<'a>(&self, builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        let page = self.clone();
        builder
            .with_navigation_handler(move |_| page.take())
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
    }
}

/// The same for the downloads views, which load the app's own addresses again and again.
pub fn internal_only(builder: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
    builder
        .with_navigation_handler(|url| is_internal(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_shortcut_needs_the_word_the_page_script_was_given() {
        let script = page_script("const word = '__KEY_WORD__';");
        let word = script.split('\'').nth(1).unwrap();
        assert_eq!(word.len(), 32);
        assert_eq!(page_key(&json!({"cmd": "key", "key": "new_tab", "word": word})), Some("new_tab"));
        assert_eq!(page_key(&json!({"cmd": "key", "key": "new_tab"})), None);
        assert_eq!(page_key(&json!({"cmd": "key", "key": "new_tab", "word": ""})), None);
        assert_eq!(page_key(&json!({"cmd": "key", "key": "new_tab", "word": "0".repeat(32)})), None);
        assert_eq!(page_key(&json!({"cmd": "key", "word": word})), None);
    }

    #[test]
    fn an_own_page_takes_only_the_loads_the_app_asked_for() {
        let page = OwnPage::first_load();
        assert!(page.take(), "the page it is made with");
        assert!(!page.take(), "a dropped link");
        page.loading_again();
        assert!(page.take());
        assert!(!page.take());
    }
}
