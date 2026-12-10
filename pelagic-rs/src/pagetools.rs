//! Page tools from the Python Pelagic (tools.py, and the matching actions in window.py): find in page, screenshots
//! (an area, what is on screen, the whole page), save the page as a PDF or a single MHTML file, view source,
//! picture-in-picture and the notice that says where a saved file went.
//!
//! Everything works on the tab on screen through its page scripts and the engine's DevTools protocol, so it needs
//! nothing from the page. Files go to the Downloads folder (pages) and Pictures\Pelagic Screenshots (screenshots);
//! test runs write to PELAGIC_TEST_DOWNLOADS instead and never touch the clipboard.

use crate::{App, devtools, downloads};
use base64::Engine;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const FIND_JS: &str = include_str!("pagetools/find.js");
const AREA_JS: &str = include_str!("pagetools/area.js");
const PIP_JS: &str = include_str!("pagetools/pip.js");

/// The tallest and widest page a whole-page screenshot takes in (the engine can't draw much more in one piece).
const MAX_SHOT_H: f64 = 20_000.0;
const MAX_SHOT_W: f64 = 8_000.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ShotKind {
    Area,
    Visible,
    Full,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SaveKind {
    Pdf,
    Mhtml,
}

/// A name that is safe as a file name: no path or reserved characters, not too long, never empty.
pub fn safe_name(text: &str, fallback: &str, max: usize) -> String {
    let cleaned: String = text.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { ' ' } else { c }).collect();
    let squeezed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = squeezed.chars().take(max).collect();
    let cut = cut.trim().trim_end_matches('.').trim().to_string();
    if cut.is_empty() { fallback.to_string() } else { cut }
}

/// "2026-12-09 14.05.33" in local time (file names can't hold colons).
fn local_stamp() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime only fills in the returned struct
        let t = unsafe { GetLocalTime() };
        format!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    }
    #[cfg(not(windows))]
    {
        format!("{}", crate::store::now() as u64)
    }
}

fn test_dir() -> Option<PathBuf> {
    if crate::test_offscreen() {
        return std::env::var_os("PELAGIC_TEST_DOWNLOADS").filter(|d| !d.is_empty()).map(PathBuf::from);
    }
    None
}

/// Where screenshots go: Pictures\Pelagic Screenshots (as in the Python Pelagic).
pub fn pictures_dir() -> PathBuf {
    if let Some(d) = test_dir() {
        return d;
    }
    dirs::picture_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("Pelagic Screenshots")
}

/// Writes `bytes` as `name` in `dir` (made if needed), under another name if that one is taken.
fn write_unique(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = downloads::unique_path(dir, "", Path::new(name), &[]);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// The `value` a Runtime.evaluate answer carries (Null when the script threw or gave nothing).
fn evaluated(answer: Result<String, String>) -> Value {
    answer.ok().and_then(|j| serde_json::from_str::<Value>(&j).ok()).map(|v| v["result"]["value"].clone()).unwrap_or(Value::Null)
}

impl App {
    // ------------------------------------------------------------------------------------------ find in page

    /// Ctrl+F: shows the find bar (starting with the text selected on the page) and puts the cursor in it.
    pub(crate) fn find_open(&mut self) {
        if self.page_fs.is_some() || self.current_view().is_none() {
            return;
        }
        let ui = self.ui();
        let asked = self.current_view().is_some_and(|v| {
            v.evaluate_script_with_callback("String(getSelection()).slice(0, 200)", move |raw| {
                let text: String = serde_json::from_str(&raw).unwrap_or_default();
                ui.run(move |app| app.find_show(&text));
            }).is_ok()
        });
        if !asked {
            self.find_show("");
        }
    }

    fn find_show(&mut self, selection: &str) {
        let picked = selection.split_whitespace().collect::<Vec<_>>().join(" ");
        if !picked.is_empty() {
            self.find_text = picked;
        }
        let was_open = self.find_open.replace(true);
        if !was_open {
            self.layout();
        }
        let _ = self.chrome.focus();
        let _ = self.chrome.evaluate_script(&format!("window.findOpen && window.findOpen({})",
                                                     json!({"open": true, "text": self.find_text, "case": self.find_case})));
    }

    /// Searches the page: `dir` is "new" (the words changed), "next" or "prev".
    pub(crate) fn find_run(&mut self, text: &str, dir: &str, case: bool) {
        self.find_text = text.to_string();
        self.find_case = case;
        let Some(tab) = self.active_tab_id() else { return };
        let Some(v) = self.current_view() else { return };
        let js = format!("({FIND_JS})({}, {}, {})", json!(text), json!(dir), case);
        let ui = self.ui();
        let _ = v.evaluate_script_with_callback(&js, move |raw| {
            let found: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            ui.run(move |app| app.find_result(tab, found));
        });
    }

    fn find_result(&mut self, tab: u32, found: Value) {
        if self.find_open.get() && self.active_tab_id() == Some(tab) && !found.is_null() {
            let _ = self.chrome.evaluate_script(&format!("window.findResult && window.findResult({found})"));
        }
    }

    /// F3 / Shift+F3 (or Ctrl+G): the next or previous match; opens the bar if it isn't.
    pub(crate) fn find_next(&mut self, backward: bool) {
        if !self.find_open.get() {
            return self.find_open();
        }
        let (text, case) = (self.find_text.clone(), self.find_case);
        self.find_run(&text, if backward { "prev" } else { "next" }, case);
    }

    /// Esc in the find bar: the highlights go, the match stays selected, and the keyboard goes back to the page.
    pub(crate) fn find_close(&mut self) {
        if !self.find_open.replace(false) {
            return;
        }
        if let Some(v) = self.current_view() {
            let _ = v.evaluate_script(&format!("({FIND_JS})('', 'stop', false)"));
        }
        let _ = self.chrome.evaluate_script("window.findOpen && window.findOpen({open: false})");
        self.layout();
        if let Some(v) = self.current_view() {
            let _ = v.focus();
        }
    }

    // ------------------------------------------------------------------------------------------ view source

    /// Ctrl+U: the page's source in a new tab (the engine's own source viewer).
    pub(crate) fn view_source(&mut self) {
        let Some(url) = self.current().map(|t| t.url.clone()) else { return };
        if ["http://", "https://", "file://"].iter().any(|p| url.starts_with(p)) && !url.starts_with(crate::store::INTERNAL_PREFIX) {
            self.open_tab(Some(format!("view-source:{url}")), false);
        } else {
            self.show_infobar("notice", "This page has no source to show.", &[("", "OK")]);
        }
    }

    // ------------------------------------------------------------------------------------------ saving a page

    /// Ctrl+S ("Save page as…", one MHTML file with everything in it) and "Save page as PDF…": into Downloads.
    pub(crate) fn save_page_as(&mut self, kind: SaveKind) {
        let Some(t) = self.current() else { return };
        if !(t.url.starts_with("http://") || t.url.starts_with("https://") || t.url.starts_with("file://")) {
            return self.show_infobar("notice", "Only web pages can be saved.", &[("", "OK")]);
        }
        let host = crate::intercept::host_of(&t.url);
        let stem = safe_name(&t.title, if host.is_empty() { "page" } else { &host }, 80);
        let Some(v) = self.current_view() else { return };
        let (method, params, ext) = match kind {
            SaveKind::Pdf => ("Page.printToPDF", json!({"printBackground": true, "preferCSSPageSize": true,
                                                       "transferMode": "ReturnAsBase64"}), "pdf"),
            SaveKind::Mhtml => ("Page.captureSnapshot", json!({"format": "mhtml"}), "mhtml"),
        };
        let name = format!("{stem}.{ext}");
        let ui = self.ui();
        devtools::call(v, method, &params, move |r| ui.run(move |app| app.finish_save(kind, name, r)));
    }

    fn finish_save(&mut self, kind: SaveKind, name: String, answer: Result<String, String>) {
        let what = if kind == SaveKind::Pdf { "the page as a PDF" } else { "the page" };
        let data = answer.as_ref().ok().and_then(|j| serde_json::from_str::<Value>(j).ok())
            .and_then(|v| v["data"].as_str().map(String::from));
        let bytes = match (&data, kind) {
            (Some(d), SaveKind::Pdf) => base64::engine::general_purpose::STANDARD.decode(d).ok(),
            (Some(d), SaveKind::Mhtml) => Some(d.clone().into_bytes()),
            _ => None,
        };
        let Some(bytes) = bytes else {
            let why = answer.err().unwrap_or_else(|| "the engine sent nothing back".into());
            return self.show_infobar("notice", &format!("Couldn't save {what}: {why}"), &[("", "OK")]);
        };
        match write_unique(&crate::downloads_dir(), &name, &bytes) {
            Ok(path) => self.saved_notice(path, &format!("Saved {what}")),
            Err(e) => self.show_infobar("notice", &format!("Couldn't save {what}: {e}"), &[("", "OK")]),
        }
    }

    /// "Saved …: name", with buttons to open the file or find it in its folder.
    pub(crate) fn saved_notice(&mut self, path: PathBuf, text: &str) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.last_saved = Some(path);
        self.show_infobar("saved", &format!("{text}: {name}"), &[("open", "Open"), ("show", "Show in folder"), ("", "OK")]);
        self.ui().later(12_000, |app| app.hide_infobar("saved"));
    }

    /// A button of the "Saved" notice.
    pub(crate) fn saved_choice(&mut self, cmd: &str) {
        if let Some(p) = self.last_saved.clone() {
            match cmd {
                "open" => crate::pages_glue::open_path(&p.to_string_lossy(), false),
                "show" => crate::pages_glue::open_path(&p.to_string_lossy(), true),
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------------------------------------ screenshots

    /// Ctrl+Shift+S (an area) and the Screenshot menu.
    pub(crate) fn screenshot(&mut self, kind: ShotKind) {
        let Some(tab) = self.active_tab_id() else { return };
        let Some(v) = self.current_view() else { return };
        let ui = self.ui();
        match kind {
            ShotKind::Visible => self.capture(tab, None, false),
            ShotKind::Full => {
                devtools::call(v, "Page.getLayoutMetrics", &json!({}), move |r| {
                    let m = r.ok().and_then(|j| serde_json::from_str::<Value>(&j).ok()).unwrap_or(Value::Null);
                    let size = if m["cssContentSize"].is_object() { &m["cssContentSize"] } else { &m["contentSize"] };
                    let (w, h) = (size["width"].as_f64().unwrap_or(0.0), size["height"].as_f64().unwrap_or(0.0));
                    ui.run(move |app| {
                        let clip = (w >= 1.0 && h >= 1.0).then(|| {
                            json!({"x": 0, "y": 0, "width": w.min(MAX_SHOT_W), "height": h.min(MAX_SHOT_H), "scale": 1})
                        });
                        app.capture(tab, clip, true);
                    });
                });
            }
            ShotKind::Area => {
                let params = json!({"expression": format!("({AREA_JS})()"), "awaitPromise": true, "returnByValue": true,
                                    "userGesture": true});
                devtools::call(v, "Runtime.evaluate", &params, move |r| {
                    let rc = evaluated(r);
                    if rc.is_object() {
                        let clip = json!({"x": rc["x"], "y": rc["y"], "width": rc["w"], "height": rc["h"], "scale": 1});
                        ui.run(move |app| app.capture(tab, Some(clip), false));
                    }
                });
            }
        }
    }

    fn capture(&mut self, tab: u32, clip: Option<Value>, beyond: bool) {
        let Some(v) = self.tab_webview(tab) else { return };
        let mut params = json!({"format": "png", "fromSurface": true, "captureBeyondViewport": beyond});
        if let Some(c) = clip {
            params["clip"] = c;
        }
        let title = self.tabs.iter().find(|t| t.id == tab).map(|t| t.title.clone()).unwrap_or_default();
        let ui = self.ui();
        devtools::call(v, "Page.captureScreenshot", &params, move |r| ui.run(move |app| app.finish_shot(tab, title, r)));
    }

    fn finish_shot(&mut self, tab: u32, title: String, answer: Result<String, String>) {
        let b64 = answer.as_ref().ok().and_then(|j| serde_json::from_str::<Value>(j).ok())
            .and_then(|v| v["data"].as_str().map(String::from));
        let Some(b64) = b64 else {
            let why = answer.err().unwrap_or_else(|| "the engine sent nothing back".into());
            return self.show_infobar("notice", &format!("Couldn't take the screenshot: {why}"), &[("", "OK")]);
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&b64) else { return };
        let name = format!("{} {}.png", safe_name(&title, "Screenshot", 60), local_stamp());
        let path = match write_unique(&pictures_dir(), &name, &bytes) {
            Ok(p) => p,
            Err(e) => return self.show_infobar("notice", &format!("Couldn't save the screenshot: {e}"), &[("", "OK")]),
        };
        // (it is on the clipboard as well, like the Python Pelagic's: the page is asked to put it there)
        if crate::test_offscreen() || b64.len() > 12_000_000 {
            return self.saved_notice(path, "Screenshot saved");
        }
        let Some(v) = self.tab_webview(tab) else { return self.saved_notice(path, "Screenshot saved") };
        let script = format!("(async()=>{{try{{const s=atob('{b64}'),u=new Uint8Array(s.length);\
                              for(let i=0;i<s.length;i++)u[i]=s.charCodeAt(i);\
                              await navigator.clipboard.write([new ClipboardItem({{'image/png':new Blob([u],{{type:'image/png'}})}})]);\
                              return true}}catch(e){{return false}}}})()");
        let ui = self.ui();
        devtools::call(v, "Runtime.evaluate", &json!({"expression": script, "awaitPromise": true, "returnByValue": true,
                                                       "userGesture": true}), move |r| {
            let copied = evaluated(r).as_bool().unwrap_or(false);
            ui.run(move |app| app.saved_notice(path, if copied { "Screenshot saved and copied" } else { "Screenshot saved" }));
        });
    }

    // ------------------------------------------------------------------------------------------ picture-in-picture

    /// Pops the playing video out into a small window that stays on top (again: back in the page).
    pub(crate) fn picture_in_picture(&mut self) {
        let Some(v) = self.current_view() else { return };
        // (a test only asks whether there is a video: a real pop-out window would land on the user's screen)
        let script = format!("({PIP_JS})({})", crate::test_offscreen());
        let ui = self.ui();
        devtools::call(v, "Runtime.evaluate", &json!({"expression": script, "awaitPromise": true, "returnByValue": true,
                                                       "userGesture": true}), move |r| {
            let said = evaluated(r).as_str().unwrap_or("error:no answer").to_string();
            ui.run(move |app| match said.as_str() {
                "none" => app.show_infobar("notice", "There's no video on this page to pop out.", &[("", "OK")]),
                s if s.starts_with("error") => app.show_infobar("notice", "This video can't pop out: the site or the engine doesn't allow it.", &[("", "OK")]),
                _ => {}
            });
        });
    }

    // ------------------------------------------------------------------------------------------ shortcuts

    /// Browser shortcuts and menu items that belong to the tools above.
    pub(crate) fn run_tool_key(&mut self, key: &str) {
        match key {
            "find" => self.find_open(),
            "find_next" => self.find_next(false),
            "find_prev" => self.find_next(true),
            "view_source" => self.view_source(),
            "save_page" => self.save_page_as(SaveKind::Mhtml),
            "save_pdf" => self.save_page_as(SaveKind::Pdf),
            "screenshot" | "screenshot_area" => self.screenshot(ShotKind::Area),
            "screenshot_visible" => self.screenshot(ShotKind::Visible),
            "screenshot_full" => self.screenshot(ShotKind::Full),
            "pip" => self.picture_in_picture(),
            "reader" => self.reader_toggle(),
            "reading_add" => self.reading_add(),
            "summarize" => self.summarize_page(),
            "private_window" => self.open_private_window(),
            "split_view" => self.split_toggle(),
            "clear_data" => self.open("pelagic://clear", true),
            "usage" => self.open("pelagic://usage", true),
            "open_file" => {
                // (a dialog would stop a test run, and land on the user's screen)
                if !crate::test_offscreen()
                    && let Some(path) = crate::dialogs::pick_file(&self.window)
                {
                    self.open(&path.to_string_lossy(), true);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_name("a/b: c?*", "x", 60), "a b c");
        assert_eq!(safe_name("   ", "page", 60), "page");
        assert_eq!(safe_name("ends with dots...", "x", 60), "ends with dots");
        assert_eq!(safe_name(&"w".repeat(200), "x", 10).len(), 10);
        assert_eq!(safe_name("two\n lines\t here", "x", 60), "two lines here");
    }

    #[test]
    fn scripts_are_function_expressions() {
        for js in [FIND_JS, AREA_JS, PIP_JS] {
            assert!(js.trim_start().starts_with("function"), "wrapped in parentheses to be called");
        }
    }

    /// The names a shortcut table returns: `return 'name'`.
    fn shortcut_names(text: &str) -> std::collections::HashSet<String> {
        text.split("return '").skip(1).filter_map(|r| r.split('\'').next()).filter(|n| !n.is_empty()).map(String::from).collect()
    }

    #[test]
    fn every_shortcut_a_page_forwards_is_one_the_toolbar_knows() {
        let toolbar = shortcut_names(include_str!("chrome.html"));
        for name in shortcut_names(crate::PAGE_SCRIPT) {
            assert!(toolbar.contains(&name), "pages forward '{name}' but the toolbar's shortcut table has no such key");
        }
    }

    #[test]
    fn evaluate_answers() {
        assert_eq!(evaluated(Ok(r#"{"result":{"type":"boolean","value":true}}"#.into())), json!(true));
        assert_eq!(evaluated(Ok(r#"{"result":{"type":"object","subtype":"null","value":null}}"#.into())), Value::Null);
        assert_eq!(evaluated(Err("x".into())), Value::Null);
    }
}
