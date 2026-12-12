//! The built-in "Dark mode for websites" extension (darkmode.py, app.py).
//!
//! WebView2 has no Qt ForceDarkMode, so this uses the userscript (`assets/darkmode.user.js`), installed into each
//! profile's extensions with the source `pelagic:darkmode` so it shows, switches off and updates like any other.
//!
//! The sites it's off for are one list in the profile's settings, `darkmode_off_sites` (as in the Python app). When
//! the script is injected, [`prelude`] makes its `GM_getValue('darkmode-off')` read that list and its
//! `GM_setValue('darkmode-off', …)` (its "Turn off for this site" menu command) send
//! `{"cmd":"darkmode_site","host":…,"off":…}` to the app instead of writing the site's storage. A site switched off
//! with the old script (its switch is in the site's own localStorage, `__wf_gm_<id>_darkmode-off`) is migrated the
//! first time it's opened: the key is removed and the same message is sent with `off: true`.
//!
//! Pelagic (Rust) normally has the web engine draw pages dark itself (the app's features/darkpages.rs), like the
//! Python app with Qt's ForceDarkMode: the script's colour inversion made pictures on shops like Amazon come out as
//! negatives and long pages slow to draw. The extension then injects [`native_helper`] in place of the script's own
//! code ([`crate::Extensions::native_dark`]); the script stays the same file, for a WebView2 without that.

use std::io;

use serde_json::Value;

use crate::meta::{is_newer, parse_meta};
use crate::store::{Extension, Extensions, KIND_USERSCRIPT};

pub const SOURCE: &str = "pelagic:darkmode";
pub const OFF_SITES: &str = "darkmode_off_sites";
/// Profile setting: the built-in extension was added once (so removing it sticks).
pub const ADDED: &str = "darkmode_added";
/// The userscript's own GM_setValue key for its per-site switch.
pub const OLD_OFF_KEY: &str = "darkmode-off";
pub const SCRIPT: &str = include_str!("../assets/darkmode.user.js");

pub fn builtin(exts: &Extensions) -> Option<&Extension> {
    exts.items.iter().find(|e| e.source == SOURCE)
}

pub fn enabled(exts: &Extensions) -> bool {
    builtin(exts).is_some_and(|e| e.enabled)
}

/// Adds the built-in extension once per profile, and updates it when Pelagic ships a different version (unless
/// the person removed it). `added` is the profile's `darkmode_added` setting; store `true` afterwards.
/// Returns true when it installed or updated the script.
pub fn ensure_builtin(exts: &mut Extensions, added: bool) -> io::Result<bool> {
    let version = parse_meta(SCRIPT).version().to_string();
    let mine = builtin(exts).map(|e| e.version.clone());
    let install = if !added { true } else { mine.is_some_and(|v| v != version) };
    if install {
        exts.install(SCRIPT, SOURCE, KIND_USERSCRIPT, None, None)?;
    }
    Ok(install)
}

/// True if Pelagic's bundled script is newer than the installed one.
pub fn bundled_is_newer(exts: &Extensions) -> bool {
    builtin(exts).is_some_and(|e| is_newer(parse_meta(SCRIPT).version(), &e.version))
}

fn site(host: &str) -> String {
    let h = host.to_lowercase();
    let h = h.trim_matches('.');
    h.strip_prefix("www.").unwrap_or(h).to_string()
}

/// The off list from the settings value (`store.get("darkmode_off_sites")`; null or junk gives an empty list).
pub fn off_sites(setting: &Value) -> Vec<String> {
    setting.as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// Turned off for this site (or a site it's part of: off for example.com covers mail.example.com).
pub fn site_off(off: &[String], host: &str) -> bool {
    let host = site(host);
    if host.is_empty() {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    (0..parts.len()).any(|i| off.iter().any(|o| *o == parts[i..].join(".")))
}

/// Switches dark mode off (or back on) for a site, in the off list. Store the list back under `darkmode_off_sites`.
pub fn set_site_off(off: &mut Vec<String>, host: &str, is_off: bool) {
    let host = site(host);
    if host.is_empty() {
        return;
    }
    off.retain(|h| *h != host);
    if is_off {
        off.push(host);
    }
}

/// Whether a page at `url` is darkened: the extension is on, it's a website and the site isn't switched off.
pub fn applies_to(exts: &Extensions, off: &[String], url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    enabled(exts)
        && (lower.starts_with("http://") || lower.starts_with("https://"))
        && !site_off(off, &crate::store::url_host(url))
}

/// Whether the web engine is to draw a page at `url` dark: as [`applies_to`], and never Pelagic's own pages.
pub fn engine_applies(exts: &Extensions, off: &[String], url: &str) -> bool {
    applies_to(exts, off, url) && crate::store::url_host(url) != crate::matching::INTERNAL_HOST
}

/// Sets whether the page blends anything into its background (`mix-blend-mode`): not while the engine draws it dark.
/// Pages blending pictures into a light background (Amazon's product tiles use `multiply`) would show them nearly
/// black on a dark one. Called with true or false; does nothing where constructed style sheets don't exist.
const BLEND_FN: &str = r#"function (dark) {
  try {
    var s = window.__pelagicNoBlend;
    if (!s) { s = new CSSStyleSheet(); s.replaceSync('* { mix-blend-mode: normal !important; }'); window.__pelagicNoBlend = s; }
    var list = Array.prototype.slice.call(document.adoptedStyleSheets || []), has = list.indexOf(s) >= 0;
    if (dark && !has) document.adoptedStyleSheets = list.concat([s]);
    else if (!dark && has) document.adoptedStyleSheets = list.filter(function (x) { return x !== s; });
  } catch (e) {}
}"#;

/// The extension's code while the engine draws pages dark (it replaces the script's body; the header and the
/// prelude's per-site switch stay): only the no-blending style, on the sites dark mode is on for. The prelude's
/// `__pelagicDarkSetOff` calls `__pelagicDarkSync` when the off list changes.
pub fn native_helper() -> String {
    format!(
        "// Pelagic: the web engine draws this page dark. Nothing blends into the (now dark) background meanwhile.\n\
         var __pelagicBlend = {BLEND_FN};\n\
         window.__pelagicDarkSync = function () {{ __pelagicBlend(!GM_getValue('darkmode-off', false)); }};\n\
         window.__pelagicDarkSync();\n"
    )
}

/// For a page that is already open when its dark mode changes: blending stops (`dark`) or comes back at once.
pub fn blend_js(dark: bool) -> String {
    format!("(function () {{ var f = {BLEND_FN}; f({dark}); }})();")
}

/// Runs in open tabs after the off list changed: the page darkens or lightens at once (no reload needed).
pub fn set_off_js(off: &[String]) -> String {
    format!(
        "(function(){{try{{if(window.__pelagicDarkSetOff)window.__pelagicDarkSetOff({});}}catch(e){{}}}})()",
        serde_json::to_string(off).unwrap()
    )
}

/// Reads (and clears) the old script's per-site switch from the site's own storage. Returns "true", "false" or null.
pub fn migrate_js(ext_id: &str) -> String {
    let key = serde_json::to_string(&format!("__wf_gm_{ext_id}_{OLD_OFF_KEY}")).unwrap();
    format!(
        "(function(){{try{{var v=localStorage.getItem({key});if(v===null)return null;localStorage.removeItem({key});return v;}}catch(e){{return null;}}}})()"
    )
}

/// Placed in the dark mode script's function, after the GM shim: the per-site switch lives in the app's settings.
pub(crate) fn prelude(off: &[String]) -> String {
    let list = serde_json::to_string(off).unwrap();
    format!(
        r#"var __pdList = {list};
function __pdSite() {{ var h = String(location.hostname || '').toLowerCase().replace(/^\.+|\.+$/g, ''); return h.indexOf('www.') === 0 ? h.slice(4) : h; }}
function __pdIsOff() {{ var p = __pdSite().split('.'); if (!p[0]) return false; for (var i = 0; i < p.length; i++) if (__pdList.indexOf(p.slice(i).join('.')) >= 0) return true; return false; }}
function __pdSet(off) {{ var h = __pdSite(); if (!h) return; __pdList = __pdList.filter(function (x) {{ return x !== h; }}); if (off) __pdList.push(h);
  __wfPost({{ cmd: 'darkmode_site', host: h, off: !!off }}); }}
try {{ var __pdOld = localStorage.getItem(__wfKey + 'darkmode-off');
  if (__pdOld !== null) {{ localStorage.removeItem(__wfKey + 'darkmode-off'); if (__pdOld === 'true' && !__pdIsOff() && window.top === window) __pdSet(true); }} }} catch (e) {{}}
var __pdGet = GM_getValue, __pdPut = GM_setValue;
GM_getValue = function (k, d) {{ return k === 'darkmode-off' ? __pdIsOff() : __pdGet(k, d); }};
GM_setValue = function (k, v) {{ if (k === 'darkmode-off') __pdSet(v); else __pdPut(k, v); }};
if (window.top === window) window.__pelagicDarkSetOff = function (list) {{
  try {{ __pdList = Array.prototype.slice.call(list).map(String); }} catch (e) {{ return; }}
  if (window.__pelagicDarkSync) window.__pelagicDarkSync();
  if (typeof addMenu === 'function') try {{ addMenu(); }} catch (e) {{}} }};
"#
    )
}
