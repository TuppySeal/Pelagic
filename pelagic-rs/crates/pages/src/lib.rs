//! HTML for Pelagic's built-in pages, served by the app over the custom scheme `pelagic://<page>`.
//!
//! Every page is a self-contained `String` (inline CSS and JS, no network fetches). Pages talk to the app with
//! `window.ipc.postMessage(JSON.stringify({cmd: ..., ...}))` (wry IPC) and the app can push new data into an
//! open page by evaluating `window.pelagicUpdate(<json>)`. The commands and update payloads of each page are
//! documented on its render function:
//!
//! | page | function | module |
//! |------|----------|--------|
//! | `pelagic://newtab` (start page) | [`start_page`] | [`start`] |
//! | `pelagic://history` | [`history_page`] | [`history`] |
//! | `pelagic://bookmarks` | [`bookmarks_page`] | [`bookmarks`] |
//! | `pelagic://downloads` | [`downloads_page`] | [`downloads`] |
//! | `pelagic://reading-list` | [`reading_list_page`] | [`readinglist`] |
//! | `pelagic://clear`, `pelagic://usage` | [`clear_data_page`], [`usage_page`] | [`privacy`] |
//! | unsafe-site warning | [`unsafe_site_page`] | [`safety`] |
//! | reader view | [`reader_page`] | [`reader`] |
//! | a Markdown or text file from the computer | [`file_page`] | [`fileview`] |
//!
//! Commands shared by the library pages (history, bookmarks, downloads):
//! - `{cmd:"open", url, new_tab: bool}` — open a URL (middle or Ctrl+click sets `new_tab`). The app must vet the
//!   scheme; pages never navigate to user-supplied URLs themselves except plain `http(s)`/`ftp`/`file` links.
//! - `{cmd:"open", url:"pelagic://history"|"pelagic://bookmarks"|"pelagic://downloads", new_tab:false}` — the
//!   header's page switcher.
//!
//! Security notes for the app: only accept IPC messages whose source URL is a `pelagic://` page (wry passes the
//! request URL to the IPC handler); every page carries a Content-Security-Policy that allows only its own
//! nonce-tagged scripts, so markup injected through user data (or reader-view article HTML) cannot run script.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

pub mod bookmarks;
pub mod downloads;
pub mod fileview;
pub mod history;
pub mod privacy;
pub mod reader;
pub mod readinglist;
pub mod safety;
pub mod start;

pub use bookmarks::{Bookmark, bookmarks_page};
pub use downloads::{Download, DownloadState, downloads_page, human_size, human_time};
pub use fileview::{FilePage, file_page};
pub use history::{HistoryEntry, history_page};
pub use privacy::{ClearInfo, UsageEntry, UsageInfo, UsageProvider, clear_data_page, usage_page};
pub use reader::{READER_JS, ReaderArticle, ReaderPrefs, reader_page};
pub use readinglist::{ReadingItem, reading_list_page};
pub use safety::{UnsafeKind, unsafe_site_page};
pub use start::{
    HomeSettings, MAX_SHORTCUTS, Shortcut, StartEnv, host_of, most_visited, normalize_url, start_page,
};

const PELAGIC_SVG: &[u8] = include_bytes!("../assets/pelagic.svg");
const PELAGIC_PNG: &[u8] = include_bytes!("../assets/pelagic.png");

/// Static files bundled with the pages (served e.g. as `pelagic://assets/<path>`): `(bytes, mime type)`.
/// The pages themselves don't need any of them (their logo is inline); they're here for the app (window icon,
/// favicons of the built-in pages).
pub fn asset(path: &str) -> Option<(&'static [u8], &'static str)> {
    match path.trim_start_matches('/') {
        "pelagic.svg" => Some((PELAGIC_SVG, "image/svg+xml")),
        "pelagic.png" => Some((PELAGIC_PNG, "image/png")),
        _ => None,
    }
}

// ------------------------------------------------------------------ shared helpers

/// Escapes text for HTML element content and quoted attribute values.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// A value as a JavaScript literal that is safe inside a `<script>` element (no `</script>`, no `<!--`, and
/// U+2028/2029 escaped).
pub(crate) fn js_data<T: serde::Serialize + ?Sized>(v: &T) -> String {
    let s = serde_json::to_string(v).unwrap_or_else(|_| "null".into());
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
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

/// Escapes a string for use inside a single-quoted CSS `url('...')`.
pub(crate) fn css_url(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\'' | '"' | '\\' | '<' | '>' | '(' | ')' | '\n' | '\r' | '\x0c' => {
                out.push_str(&format!("\\{:x} ", c as u32))
            }
            c if c.is_control() => {}
            _ => out.push(c),
        }
    }
    out
}

/// Characters of `s`, at most `n` of them (Python's `s[:n]`).
pub(crate) fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// A fresh, unpredictable nonce for a page's Content-Security-Policy.
pub(crate) fn nonce() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    if let Ok(t) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        h.write_u128(t.as_nanos());
    }
    let a = h.finish();
    h.write_u64(a);
    format!("{:016x}{:016x}", a, h.finish())
}

/// `<meta>` Content-Security-Policy: only scripts with this nonce run; images may come from anywhere.
pub(crate) fn csp(nonce: &str) -> String {
    format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
         img-src * data: blob: pelagic:; media-src * data: blob:; style-src 'unsafe-inline'; \
         font-src data:; script-src 'nonce-{nonce}'; base-uri 'none'; form-action 'none'\">"
    )
}

/// Pieces of a URL: (scheme, host without userinfo/port, path). Lower-cased scheme and host.
pub(crate) fn split_url(url: &str) -> (String, String, String) {
    let url = url.trim();
    let (scheme, rest) = match url.find(':') {
        Some(i)
            if i > 0
                && url[..i].chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && url[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) =>
        {
            (url[..i].to_ascii_lowercase(), &url[i + 1..])
        }
        _ => (String::new(), url),
    };
    let Some(rest) = rest.strip_prefix("//") else {
        let path = rest.split(['?', '#']).next().unwrap_or("");
        return (scheme, String::new(), path.to_string());
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let after = &rest[end..];
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let host = if let Some(v6) = hostport.strip_prefix('[') {
        v6.split(']').next().unwrap_or("").to_string()
    } else {
        hostport.split(':').next().unwrap_or("").to_string()
    };
    let path = after.split(['?', '#']).next().unwrap_or("");
    (scheme, host.to_ascii_lowercase(), path.to_string())
}

/// `url` if it is safe as a plain link from a privileged page (http, https, ftp, file), else `None`.
pub(crate) fn safe_href(url: &str) -> Option<&str> {
    let (scheme, _, _) = split_url(url);
    matches!(scheme.as_str(), "http" | "https" | "ftp" | "file").then_some(url)
}

/// The Pelagic mark (from homepage.py), drawn inline.
pub(crate) const LOGO_SVG: &str = concat!(
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="88" height="88" role="img" aria-label="Pelagic">"##,
    r##"<defs><radialGradient id="pm-bg" cx="32" cy="24" r="40" gradientUnits="userSpaceOnUse"><stop offset="0" stop-c"##,
    r##"olor="#C21A1E"/><stop offset=".55" stop-color="#650B12"/><stop offset="1" stop-color="#26050B"/></radialGradie"##,
    r##"nt><radialGradient id="pm-glow" cx="32" cy="30" r="22" gradientUnits="userSpaceOnUse"><stop offset="0" stop-co"##,
    r##"lor="#FF8A2A" stop-opacity=".45"/><stop offset="1" stop-color="#FF8A2A" stop-opacity="0"/></radialGradient><li"##,
    r##"nearGradient id="pm-m" x1="0" y1="15" x2="0" y2="58" gradientUnits="userSpaceOnUse"><stop offset="0" stop-colo"##,
    r##"r="#FFE38F"/><stop offset=".35" stop-color="#FF8C2B"/><stop offset="1" stop-color="#E3261F"/></linearGradient>"##,
    r##"<clipPath id="pm-cl"><circle cx="32" cy="32" r="31"/></clipPath></defs><circle cx="32" cy="32" r="31" fill="ur"##,
    r##"l(#pm-bg)"/><g clip-path="url(#pm-cl)"><circle cx="32" cy="30" r="22" fill="url(#pm-glow)"/><path d="M32 21 C2"##,
    r##"8.5 21 25.5 24.5 21 26 C15.5 27.8 10.5 25 7.5 17.5 C7 22 8 25.5 9.5 27.5 C8 27.2 6.8 26.4 6 25.5 C7.5 31.5 14 "##,
    r##"37 24 39.5 C27 41 29.5 44 32 58 C34.5 44 37 41 40 39.5 C50 37 56.5 31.5 58 25.5 C57.2 26.4 56 27.2 54.5 27.5 C"##,
    r##"56 25.5 57 22 56.5 17.5 C53.5 25 48.5 27.8 43 26 C38.5 24.5 35.5 21 32 21 Z" fill="url(#pm-m)"/><path d="M29 2"##,
    r##"1.8 C27.5 19.5 27.8 16.5 29.5 15 C29.3 17.5 30 19.8 31 21 Z M35 21.8 C36.5 19.5 36.2 16.5 34.5 15 C34.7 17.5 3"##,
    r##"4 19.8 33 21 Z" fill="#FFC14D"/><path d="M32 27 C30 31 30 35 32 39 C34 35 34 31 32 27 Z" fill="#FFE6B0" opacit"##,
    r##"y=".85"/></g>"##,
    r##"</svg>"##
);

/// The logo as a data: URI, for `<link rel=icon>`.
pub(crate) fn favicon_link() -> String {
    let mut enc = String::new();
    for b in LOGO_SVG.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b' ' | b'=' | b':' | b'/' | b',' => {
                enc.push(b as char)
            }
            _ => enc.push_str(&format!("%{b:02X}")),
        }
    }
    format!("<link rel=\"icon\" href=\"data:image/svg+xml,{}\">", enc.replace(' ', "%20"))
}

/// JS shared by every page: `pelagicIpc(msg)`, `$(sel)`, `el(tag, cls, text)`, a `modal()` dialog and `normalizeUrl`.
pub(crate) const COMMON_JS: &str = r#"
function pelagicIpc(m){try{window.ipc.postMessage(JSON.stringify(m));}catch(e){console.warn('pelagic ipc unavailable',m);}}
function $(s,r){return (r||document).querySelector(s);}
function el(tag,cls,text){var e=document.createElement(tag);if(cls)e.className=cls;if(text!=null)e.textContent=text;return e;}
function hostOf(u){var m=/^[a-z][a-z0-9+.-]*:\/\/(?:[^@\/?#]*@)?(\[[^\]]*\]|[^:\/?#]*)/i.exec(u||'');var h=m?m[1].toLowerCase():(u||'');return h.replace(/^www\./,'');}
function normalizeUrl(t){t=(t||'').trim();if(!t)return '';return /^[a-z][a-z0-9+.-]*:/i.test(t)?t:'https://'+t;}
function safeHref(u){return /^(https?|ftp|file):/i.test(u||'');}
function openUrl(u,ev){pelagicIpc({cmd:'open',url:u,new_tab:!!(ev&&(ev.ctrlKey||ev.metaKey||ev.button===1))});}
function linkTo(a,u){a.href=safeHref(u)?u:'#';a.addEventListener('click',function(ev){ev.preventDefault();openUrl(u,ev);});
 a.addEventListener('auxclick',function(ev){if(ev.button===1){ev.preventDefault();openUrl(u,ev);}});}
/* modal({title, text, fields:[{name,label,value,type:'text'|'select',options:[[value,label]]}], buttons:[{label,value,cls}]}, cb(value, fields))
   Enter = the first button, Escape = cancel (cb not called). */
function modal(o,cb){var back=el('div','modal-back'),box=el('div','modal');box.setAttribute('role','dialog');
 box.appendChild(el('h2',null,o.title||''));if(o.text)box.appendChild(el('p','modal-text',o.text));var inputs={};
 (o.fields||[]).forEach(function(f){var lab=el('label');lab.appendChild(el('span',null,f.label));var inp;
  if(f.type==='select'){inp=el('select');f.options.forEach(function(p){var op=el('option',null,p[1]);op.value=p[0];inp.appendChild(op);});inp.value=f.value||'';}
  else{inp=el('input');inp.type='text';inp.value=f.value||'';if(f.placeholder)inp.placeholder=f.placeholder;inp.spellcheck=false;}
  if(f.onchange)inp.addEventListener('change',function(){f.onchange(inp);});
  inputs[f.name]=inp;lab.appendChild(inp);box.appendChild(lab);});
 var row=el('div','modal-row');function close(){document.removeEventListener('keydown',key,true);back.remove();}
 function pick(v){var vals={};for(var k in inputs)vals[k]=inputs[k].value;if(cb(v,vals,inputs)!==false)close();}
 (o.buttons||[{label:'OK',value:'ok',cls:'primary'}]).forEach(function(b){var btn=el('button',b.cls||'',b.label);
  btn.addEventListener('click',function(){pick(b.value);});row.appendChild(btn);});
 var cancel=el('button','',o.cancel||'Cancel');cancel.addEventListener('click',close);row.appendChild(cancel);
 function key(ev){if(ev.key==='Escape'){ev.preventDefault();close();}else if(ev.key==='Enter'&&ev.target.tagName!=='BUTTON'){ev.preventDefault();pick((o.buttons||[{value:'ok'}])[0].value);}}
 document.addEventListener('keydown',key,true);box.appendChild(row);back.appendChild(box);
 back.addEventListener('mousedown',function(ev){if(ev.target===back)close();});document.body.appendChild(back);
 var first=box.querySelector('input,select');(first||box.querySelector('button')).focus();if(first&&first.select)first.select();return close;}
"#;

/// CSS for the dialogs made by `modal()`, in the start page's colours.
pub(crate) const MODAL_CSS: &str = r#"
.modal-back{position:fixed;inset:0;background:rgba(12,6,2,.55);display:flex;align-items:center;justify-content:center;z-index:50}
.modal{width:min(420px,90vw);background:#0b2236;color:#FBEDE3;border:1px solid rgba(255,160,90,.25);border-radius:14px;
padding:18px 20px;box-shadow:0 20px 60px rgba(0,0,0,.5);font:14px "Segoe UI",sans-serif}
.modal h2{margin:0 0 12px;font-size:17px;font-weight:600}.modal-text{color:#CDB7A8;margin:0 0 12px}
.modal label{display:block;margin:0 0 10px}.modal label span{display:block;font-size:12px;color:#CDB7A8;margin-bottom:4px}
.modal input,.modal select{width:100%;box-sizing:border-box;padding:8px 10px;border-radius:8px;border:1px solid rgba(255,160,90,.25);
background:rgba(26,12,5,.9);color:#fff;font:inherit;outline:none}.modal input:focus,.modal select:focus{border-color:#FFA45C}
.modal-row{display:flex;gap:8px;justify-content:flex-end;margin-top:14px;flex-wrap:wrap}
.modal button,.btn{padding:7px 14px;border-radius:8px;border:1px solid rgba(255,160,90,.25);background:rgba(40,20,10,.85);
color:#FBEDE3;font:13px "Segoe UI",sans-serif;cursor:pointer}.modal button:hover,.btn:hover{border-color:#FFA45C}
.modal button.primary,.btn.primary{background:#C25A16;border-color:#F0782A;color:#fff}
.modal button.danger,.btn.danger{color:#ffb4a9;border-color:rgba(255,140,120,.35)}
"#;

/// Which library page is current, for the header's switcher.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Library {
    History,
    Bookmarks,
    Downloads,
    Reading,
    /// A page that isn't one of the four (Delete browsing data, Token usage): none is marked as the current one.
    Other,
}

/// The shell of a library page (history, bookmarks, downloads): dark ocean background, header with the mark,
/// the page title and a switcher. `body` is trusted markup; `script` runs with the shared JS available.
pub(crate) fn library_shell(which: Library, title: &str, extra_css: &str, body: &str, script: &str) -> String {
    let n = nonce();
    let nav = [
        (Library::History, "History", "pelagic://history"),
        (Library::Bookmarks, "Bookmarks", "pelagic://bookmarks"),
        (Library::Downloads, "Downloads", "pelagic://downloads"),
        (Library::Reading, "Reading list", "pelagic://reading-list"),
    ]
    .iter()
    .map(|(k, label, url)| {
        format!(
            "<a href=\"#\" data-nav=\"{url}\"{}>{label}</a>",
            if *k == which { " class=\"on\" aria-current=\"page\"" } else { "" }
        )
    })
    .collect::<String>();
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">{csp}
<meta name="viewport" content="width=device-width,initial-scale=1"><title>{title}</title>{icon}
<style>
html,body{{margin:0;min-height:100vh}}
body{{color:#FBEDE3;font:14px "Segoe UI",sans-serif;background:#1F0E06}}
.bg{{position:fixed;inset:0;background:radial-gradient(circle at 50% 0%,#6B2E0B,#1F0E06 65%);z-index:-1}}
header{{display:flex;align-items:center;gap:14px;max-width:900px;margin:0 auto;padding:26px 22px 8px}}
header .mk svg{{width:40px;height:40px;filter:drop-shadow(0 8px 16px rgba(0,0,0,.35))}}
header h1{{font-size:28px;font-weight:600;margin:0;letter-spacing:-.3px;flex:1;text-shadow:0 2px 12px rgba(0,0,0,.25)}}
nav{{display:flex;gap:4px;background:rgba(40,20,10,.6);border:1px solid rgba(255,160,90,.18);border-radius:20px;padding:3px}}
nav a{{color:#CDB7A8;text-decoration:none;padding:6px 14px;border-radius:16px;font-size:13px}}
nav a:hover{{color:#FBEDE3}}nav a.on{{background:rgba(255,160,90,.16);color:#FBEDE3}}
main{{max-width:900px;margin:0 auto;padding:8px 22px 60px}}
.toolbar{{display:flex;gap:8px;align-items:center;margin:10px 0 16px;flex-wrap:wrap}}
.search{{flex:1;min-width:220px;box-sizing:border-box;padding:11px 18px;border-radius:24px;border:1px solid rgba(255,160,90,.25);
background:rgba(40,20,10,.82);color:#fff;font-size:15px;outline:none}}
.search:focus{{border-color:#FFA45C;box-shadow:0 0 0 3px #FFA45C44}}
.btn:disabled{{opacity:.45;cursor:default;border-color:rgba(255,160,90,.25)}}
.card{{background:rgba(40,20,10,.72);border:1px solid rgba(255,160,90,.14);border-radius:12px;overflow:hidden;margin-bottom:14px}}
.card h3{{margin:0;padding:10px 14px;font-size:13px;font-weight:600;color:#FFB074;border-bottom:1px solid rgba(255,160,90,.12);
display:flex;align-items:center;gap:8px}}
.row{{display:flex;align-items:center;gap:10px;padding:8px 14px;border-bottom:1px solid rgba(255,160,90,.07)}}
.row:last-child{{border-bottom:0}}.row:hover{{background:rgba(255,255,255,.05)}}
.ic{{width:28px;height:28px;flex:none;border-radius:50%;background:rgba(26,12,5,.9);display:flex;align-items:center;justify-content:center;
border:1px solid rgba(255,160,90,.18);font-weight:700;font-size:13px;color:#FFB074}}.ic img{{width:16px;height:16px}}
.txt{{flex:1;min-width:0}}.t{{color:#FBEDE3;text-decoration:none;display:block;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}
a.t:hover{{text-decoration:underline}}
.u{{color:#CDB7A8;font-size:12px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}
.muted{{color:#CDB7A8}}.time{{color:#CDB7A8;font-size:12px;width:70px;flex:none}}
.x{{background:none;border:0;color:#CDB7A8;font-size:15px;cursor:pointer;width:28px;height:28px;border-radius:50%;flex:none}}
.x:hover{{background:rgba(255,255,255,.12);color:#fff}}
.empty{{text-align:center;color:#CDB7A8;padding:60px 0}}
input[type=checkbox]{{accent-color:#F0782A}}
{modal_css}{extra_css}
</style></head><body><div class="bg"></div>
<header><span class="mk">{logo}</span><h1>{title}</h1><nav>{nav}</nav></header>
<main>{body}</main>
<script nonce="{n}">{common}
document.querySelectorAll('[data-nav]').forEach(function(a){{a.addEventListener('click',function(ev){{ev.preventDefault();
 if(!a.classList.contains('on'))pelagicIpc({{cmd:'open',url:a.getAttribute('data-nav'),new_tab:false}});}});}});
function icon(item){{var s=el('span','ic'),L=((item.title||hostOf(item.url)||'?').charAt(0)||'?').toUpperCase();
 if(item.icon){{var i=el('img');i.alt='';i.addEventListener('error',function(){{i.remove();s.textContent=L;}});i.src=item.icon;s.appendChild(i);}}
 else s.textContent=L;return s;}}
{script}</script></body></html>"#,
        csp = csp(&n),
        title = escape(title),
        icon = favicon_link(),
        modal_css = MODAL_CSS,
        logo = LOGO_SVG,
        common = COMMON_JS,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_html() {
        assert_eq!(escape(r#"<a href="x">'&'</a>"#), "&lt;a href=&quot;x&quot;&gt;&#x27;&amp;&#x27;&lt;/a&gt;");
    }

    #[test]
    fn js_data_cannot_close_script() {
        let s = js_data(&serde_json::json!({"t": "</script><!-- \u{2028}&"}));
        assert!(!s.contains('<') && !s.contains('>') && !s.contains('&'));
        assert!(s.contains("\\u003c/script\\u003e") && s.contains("\\u2028"));
        let back: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(back["t"], "</script><!-- \u{2028}&");
    }

    #[test]
    fn splits_urls() {
        assert_eq!(
            split_url("HTTPS://user:pw@WWW.Example.com:8080/a/b?q#f"),
            ("https".into(), "www.example.com".into(), "/a/b".into())
        );
        assert_eq!(split_url("http://[::1]:80/"), ("http".into(), "::1".into(), "/".into()));
        assert_eq!(split_url("about:blank"), ("about".into(), "".into(), "blank".into()));
        assert_eq!(split_url("example.com/x").0, "");
    }

    #[test]
    fn safe_hrefs() {
        assert!(safe_href("https://a.b/").is_some());
        assert!(safe_href("javascript:alert(1)").is_none());
        assert!(safe_href(" JavaScript:alert(1)").is_none());
        assert!(safe_href("data:text/html,x").is_none());
    }

    #[test]
    fn css_url_escapes_quotes() {
        assert_eq!(css_url("a'b)"), "a\\27 b\\29 ");
    }

    #[test]
    fn assets_and_nonce() {
        let (svg, mime) = asset("pelagic.svg").unwrap();
        assert_eq!(mime, "image/svg+xml");
        assert!(svg.starts_with(b"<svg"));
        assert_eq!(asset("/pelagic.png").unwrap().1, "image/png");
        assert!(asset("../secret").is_none());
        assert_ne!(nonce(), nonce());
        assert_eq!(nonce().len(), 32);
    }
}

/// `PAGES_DUMP=<dir> cargo test -- --ignored dump_pages` writes a sample of every page to `<dir>` for a look in
/// a browser (IPC calls then just log a warning).
#[cfg(test)]
mod dump {
    use super::*;

    #[test]
    #[ignore]
    fn dump_pages() {
        let Ok(dir) = std::env::var("PAGES_DUMP") else { return };
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        let sc = |t: &str, u: &str| Shortcut { title: t.into(), url: u.into(), icon: None };
        let settings = HomeSettings {
            home_shortcuts: vec![sc("GitHub", "https://github.com/"), sc("Wikipedia", "https://www.wikipedia.org/"), sc("<b>Mail</b>", "https://mail.example.com/")],
            home_show_clock: true,
            ..Default::default()
        };
        let env = StartEnv { engine_name: "DuckDuckGo".into(), background_url: None };
        std::fs::write(dir.join("start.html"), start_page(&settings, &settings.home_shortcuts, &env)).unwrap();
        let h = |u: &str, t: &str, ago: f64| HistoryEntry { url: u.into(), title: t.into(), visits: 1, last: now - ago, icon: None };
        let hist = vec![h("https://github.com/", "GitHub", 60.0), h("https://news.example/a", "<i>News</i>", 3600.0), h("https://x.com/", "", 90000.0), h("https://old.example/", "Old page", 900000.0)];
        std::fs::write(dir.join("history.html"), history_page(&hist)).unwrap();
        let bm = vec![
            Bookmark { url: "https://github.com/".into(), title: "GitHub".into(), folder: None, icon: None },
            Bookmark { url: "https://docs.rs/".into(), title: "Docs.rs".into(), folder: Some("Rust".into()), icon: None },
        ];
        std::fs::write(dir.join("bookmarks.html"), bookmarks_page(&bm, &["Rust".into(), "Empty".into()])).unwrap();
        let dl = vec![
            Download { id: 1, file: "ubuntu.iso".into(), url: "https://x/ubuntu.iso".into(), received: 400 << 20, total: 1 << 30, speed: 8e6, state: DownloadState::Running, ..Default::default() },
            Download { id: 2, file: "report.pdf".into(), url: "https://x/report.pdf".into(), host: "x".into(), total: 123456, state: DownloadState::Done, ..Default::default() },
            Download { id: 3, file: "setup.exe".into(), url: "https://x/setup.exe".into(), state: DownloadState::Failed, error: "Network error".into(), ..Default::default() },
        ];
        std::fs::write(dir.join("downloads.html"), downloads_page(&dl, true, true)).unwrap();
        std::fs::write(dir.join("unsafe.html"), unsafe_site_page("https://evil.example/login", UnsafeKind::Phishing)).unwrap();
        let art = ReaderArticle { ok: true, title: "Tides".into(), site: "Ocean News".into(), byline: "Ann".into(), url: "https://news.example/tides".into(),
            html: "<p>The tide rises.</p><blockquote>Quote</blockquote><pre>code</pre>".into(), words: 600 };
        std::fs::write(dir.join("reader.html"), reader_page(&art, &ReaderPrefs::default())).unwrap();
    }
}

#[cfg(test)]
mod global_name_tests {
    /// wry defines a non-configurable `window.ipc`; a page script declaring its own global `ipc` fails to load.
    #[test]
    fn no_page_redeclares_window_ipc() {
        let s = crate::start::StartEnv::default();
        let pages = [
            crate::start_page(&Default::default(), &[], &s),
            crate::history_page(&[]),
            crate::bookmarks_page(&[], &[]),
            crate::downloads_page(&[], false, true),
            crate::unsafe_site_page("https://x.test/", crate::UnsafeKind::Phishing),
        ];
        for p in pages {
            for bad in ["function ipc(", "var ipc", "let ipc", "const ipc"] {
                assert!(!p.contains(bad), "a page declares a global named ipc ({bad})");
            }
        }
    }
}
