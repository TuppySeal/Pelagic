//! The JavaScript injected into pages: the GM_* API shim, the per-page loader and the puzzle-menu helpers.
//!
//! Messages to the app (`window.ipc.postMessage(JSON.stringify({...}))`, sent only when `window.ipc` exists). They
//! come from page context, so a page can forge them: treat every field as untrusted input.
//!
//! - `{"cmd":"gm_open_tab","ext":"<id>","url":"<absolute url>","background":bool}`: GM_openInTab. Without
//!   `window.ipc` (some frames) it falls back to `window.open`.
//! - `{"cmd":"gm_notification","ext":"<id>","title":"…","text":"…"}`: GM_notification.
//! - `{"cmd":"ext_menu","ext":"<id>"}`: a script added or removed a menu command (the puzzle menu may refresh).
//! - `{"cmd":"darkmode_site","host":"<site>","off":bool}`: the dark mode extension was switched off/on for a site
//!   (from its own menu command, or migrated from the old per-site switch in the site's storage). The app applies
//!   it with [`crate::darkmode::set_site_off`] to the profile's `darkmode_off_sites` setting and then runs
//!   [`crate::darkmode::set_off_js`] in its open tabs.
//!
//! No global named `ipc` is declared anywhere (wry owns a non-configurable `window.ipc`).

/// GM_* API for one script, placed inside that script's own function. `%ID%` and `%INFO%` are JSON literals.
/// Storage is the site's own `localStorage`, keys `__wf_gm_<ext id>_<key>`, the same as the Python app.
pub(crate) const SHIM: &str = r#"
var __wfId = %ID%, __wfKey = '__wf_gm_' + __wfId + '_';
var __wfPost = function (m) { try { if (window.ipc && window.ipc.postMessage) { window.ipc.postMessage(JSON.stringify(m)); return true; } } catch (e) {} return false; };
var unsafeWindow = window;
var GM_info = { script: %INFO%, scriptHandler: 'Pelagic', version: '1.0' };
function GM_addStyle(css) { var s = document.createElement('style'); s.textContent = css;
  (function put() { var p = document.head || document.documentElement;
    if (p) p.appendChild(s); else document.addEventListener('readystatechange', put, { once: true }); })();
  return s; }
function GM_getValue(k, d) { try { var v = localStorage.getItem(__wfKey + k); return v === null ? d : JSON.parse(v); } catch (e) { return d; } }
function GM_setValue(k, v) { try { localStorage.setItem(__wfKey + k, JSON.stringify(v)); } catch (e) {} }
function GM_deleteValue(k) { try { localStorage.removeItem(__wfKey + k); } catch (e) {} }
function GM_listValues() { var out = []; try { for (var i = 0; i < localStorage.length; i++) { var k = localStorage.key(i);
  if (k.indexOf(__wfKey) === 0) out.push(k.slice(__wfKey.length)); } } catch (e) {} return out; }
function GM_openInTab(url, opts) { var bg = typeof opts === 'boolean' ? opts : !!(opts && opts.active === false);
  var abs = String(url); try { abs = new URL(url, location.href).href; } catch (e) {}
  if (__wfPost({ cmd: 'gm_open_tab', ext: __wfId, url: abs, background: bg })) return null;
  return window.open(abs, '_blank'); }
function GM_setClipboard(t) { t = String(t);
  try { navigator.clipboard.writeText(t).catch(function () { __wfCopy(t); }); } catch (e) { __wfCopy(t); } }
function __wfCopy(t) { try { var a = document.createElement('textarea'); a.value = t; a.style.position = 'fixed'; a.style.opacity = '0';
  (document.body || document.documentElement).appendChild(a); a.select(); document.execCommand('copy'); a.remove(); } catch (e) {} }
function GM_notification(d, title) { var text = typeof d === 'string' ? d : d && d.text;
  var head = typeof d === 'string' ? (title || GM_info.script.name) : (d && d.title) || GM_info.script.name;
  console.log('[Pelagic] ' + text);
  __wfPost({ cmd: 'gm_notification', ext: __wfId, title: String(head || ''), text: String(text || '') }); }
function GM_log(m) { console.log(m); }
function GM_registerMenuCommand(caption, fn) {
  var m = window.__wfMenu = window.__wfMenu || {}; (m[__wfId] = m[__wfId] || []).push({ caption: String(caption), fn: fn });
  __wfPost({ cmd: 'ext_menu', ext: __wfId });
  return m[__wfId].length - 1; }
function GM_unregisterMenuCommand(id) {
  var c = (window.__wfMenu || {})[__wfId]; if (c && c[id]) { c[id] = null; __wfPost({ cmd: 'ext_menu', ext: __wfId }); } }   // keeps the other commands' numbers
function GM_xmlhttpRequest(d) {   // an ordinary page request: the browser's same-origin (CORS) rules apply, no cross-site access
  var x = new XMLHttpRequest(); x.open(d.method || 'GET', d.url, true);
  for (var h in (d.headers || {})) try { x.setRequestHeader(h, d.headers[h]); } catch (e) {}
  if (d.responseType) x.responseType = d.responseType;
  if (d.timeout) x.timeout = d.timeout;
  if (d.overrideMimeType) try { x.overrideMimeType(d.overrideMimeType); } catch (e) {}
  var res = function () { return { readyState: x.readyState, status: x.status, statusText: x.statusText,
    responseText: (x.responseType && x.responseType !== 'text') ? '' : x.responseText,
    response: x.response, responseHeaders: x.getAllResponseHeaders(), finalUrl: x.responseURL }; };
  x.onload = function () { d.onload && d.onload(res()); };
  x.onerror = function (e) { d.onerror && d.onerror(res()); };
  x.ontimeout = function () { d.ontimeout && d.ontimeout(res()); };
  x.onabort = function () { d.onabort && d.onabort(res()); };
  x.onloadend = function () { d.onloadend && d.onloadend(res()); };
  x.onreadystatechange = function () { d.onreadystatechange && d.onreadystatechange(res()); };
  x.send(d.data || null); return { abort: function () { x.abort(); } }; }
var GM = { info: GM_info, addStyle: GM_addStyle, openInTab: GM_openInTab, setClipboard: GM_setClipboard,
  notification: GM_notification, registerMenuCommand: GM_registerMenuCommand, xmlHttpRequest: GM_xmlhttpRequest,
  getValue: function (k, d) { return Promise.resolve(GM_getValue(k, d)); },
  setValue: function (k, v) { return Promise.resolve(GM_setValue(k, v)); },
  deleteValue: function (k) { return Promise.resolve(GM_deleteValue(k)); },
  listValues: function () { return Promise.resolve(GM_listValues()); } };
"#;

/// Lists the menu commands the scripts on the page registered, as a JSON string `[[extId, index, caption], …]`.
/// Run it in the tab (wry `evaluate_script_with_callback`) and read the result with [`parse_menu_commands`].
pub fn menu_commands_js() -> &'static str {
    "(function(){var m=window.__wfMenu||{},o=[];for(var id in m)m[id].forEach(function(c,i){if(c)o.push([id,i,c.caption]);});\nreturn JSON.stringify(o);})()"
}

/// Runs one menu command (from [`menu_commands_js`]) in the page.
pub fn run_menu_command_js(ext_id: &str, index: usize) -> String {
    let id = serde_json::to_string(ext_id).unwrap();
    format!("(function(){{var c=(window.__wfMenu||{{}})[{id}];c&&c[{index}]&&c[{index}].fn();}})()")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuCommand {
    pub ext_id: String,
    pub index: usize,
    pub caption: String,
}

/// Reads [`menu_commands_js`]'s result. Accepts the JSON array itself, or that JSON as a JSON string (what wry's
/// evaluate callback hands over for a string result). Anything malformed gives no commands.
pub fn parse_menu_commands(result: &str) -> Vec<MenuCommand> {
    let mut v: serde_json::Value = serde_json::from_str(result.trim()).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::String(s) = &v {
        v = serde_json::from_str(s).unwrap_or(serde_json::Value::Null);
    }
    let Some(list) = v.as_array() else { return vec![] };
    list.iter()
        .filter_map(|row| {
            let row = row.as_array()?;
            Some(MenuCommand {
                ext_id: row.first()?.as_str()?.to_string(),
                index: row.get(1)?.as_u64()? as usize,
                caption: row.get(2)?.as_str()?.to_string(),
            })
        })
        .collect()
}

/// The loader around the scripts: decides per document (and per frame) which scripts run, and when.
/// `%SCRIPTS%` is a JS array of `{id, frames, runAt, all, inc: [[src, flags]…], exc: […], run: function}`.
pub(crate) const LOADER: &str = r#"(function () {
  if (!/^(https?|file):$/.test(location.protocol) || location.hostname === 'pelagic.localhost') return;
  var done = window.__pelagicExtDone = window.__pelagicExtDone || {};
  var href = location.href.split('#')[0], top = false;
  try { top = window.top === window; } catch (e) {}
  function hit(list) { for (var i = 0; i < list.length; i++) { try { if (new RegExp(list[i][0], list[i][1]).test(href)) return true; } catch (e) {} } return false; }
  function later(when, fn) {
    if (when === 'document-start') return fn();
    var ran = false, once = function () { if (!ran) { ran = true; fn(); } };
    if (when === 'document-idle') {
      var idle = function () { setTimeout(once, 500); };
      if (document.readyState === 'complete') return once();
      window.addEventListener('load', once, { once: true });
      if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', idle, { once: true }); else idle();
      return;
    }
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', once, { once: true }); else once();
  }
  var S = %SCRIPTS%;
  S.forEach(function (s) {
    if (done[s.id] || (!top && !s.frames)) return;
    if (!s.all && !hit(s.inc)) return;
    if (hit(s.exc)) return;
    done[s.id] = true;
    later(s.runAt, s.run);
  });
})();
"#;
