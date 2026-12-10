//! The reading list page (`pelagic://reading-list`), after `ReadingListDialog` in `atlasbrowser/library.py`: pages
//! saved to read later, unread ones first, then the read ones. Opening a page marks it read.
//!
//! ## IPC commands
//! - `{cmd:"reading_open", url, new_tab}` — a row was clicked (`new_tab` on Ctrl/middle click): the app marks it
//!   read and opens it.
//! - `{cmd:"reading_toggle", url}` — mark it read or unread.
//! - `{cmd:"reading_remove", url}` — take it off the list.
//! - `{cmd:"reading_clear_read"}` — remove every read item.
//! - `{cmd:"open", url:"pelagic://history"|..., new_tab:false}` — the page switcher.
//!
//! The page changes its own rows (the app only keeps the list). `window.pelagicUpdate({items:[...]})` replaces them.

use serde::{Deserialize, Serialize};

use crate::{Library, js_data, library_shell};

/// One saved page (the store's `reading_list` entries: `url, title, added, read`; `added` is a Unix time in seconds).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadingItem {
    pub url: String,
    pub title: String,
    pub added: f64,
    pub read: bool,
    /// Optional site icon (a `data:` URI or other loadable URL).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

const EXTRA_CSS: &str = ".row.done .t{opacity:.6}.row .x{font-size:14px}#tip{font-size:12px;margin-top:18px}";

/// The reading list page. `items`: the list as saved (newest first).
pub fn reading_list_page(items: &[ReadingItem]) -> String {
    let body = r#"<div class="toolbar"><input class="search" id="q" type="search" placeholder="Search your reading list" autofocus autocomplete="off">
<button class="btn" id="clearRead">Remove read items</button></div>
<div id="list"></div>
<p class="muted" id="tip">Add the page you're on from the menu: More tools &rarr; Add page to reading list (Alt+Shift+R). Reader mode (F9) shows an article without the clutter.</p>"#;
    let script = format!(
        r#"var E={data};
function when(t){{return new Date((t||0)*1000).toLocaleDateString([],{{month:'short',day:'numeric',year:'numeric'}});}}
function render(){{var q=$('#q').value.trim().toLowerCase(),list=$('#list');list.textContent='';var shown=0;
 [['Unread',false],['Read',true]].forEach(function(g){{
  var rows=E.filter(function(e){{return !!e.read===g[1]&&(!q||(e.title||'').toLowerCase().indexOf(q)>=0||e.url.toLowerCase().indexOf(q)>=0);}});
  if(!rows.length)return;
  var card=el('section','card');card.appendChild(el('h3',null,g[0]+' ('+rows.length+')'));
  rows.forEach(function(e){{
   var row=el('div','row'+(e.read?' done':''));row.appendChild(icon(e));
   var txt=el('div','txt'),a=el('a','t',e.title||e.url);a.title=e.title||e.url;a.href=safeHref(e.url)?e.url:'#';
   a.addEventListener('click',function(ev){{ev.preventDefault();openItem(e,ev);}});
   a.addEventListener('auxclick',function(ev){{if(ev.button===1){{ev.preventDefault();openItem(e,ev);}}}});
   txt.appendChild(a);var u=el('div','u',hostOf(e.url)+' · added '+when(e.added));u.title=e.url;txt.appendChild(u);row.appendChild(txt);
   var m=el('button','x',e.read?'↺':'✓');m.title=e.read?'Mark as unread':'Mark as read';m.setAttribute('aria-label',m.title);
   m.addEventListener('click',function(){{toggleItem(e);}});row.appendChild(m);
   var x=el('button','x','✕');x.title='Remove from the reading list';x.setAttribute('aria-label',x.title);
   x.addEventListener('click',function(){{removeItem(e);}});row.appendChild(x);
   card.appendChild(row);shown++;}});
  list.appendChild(card);}});
 if(!shown)list.appendChild(el('div','empty',q?'No saved page matches your search.':'Your reading list is empty.'));
 $('#clearRead').disabled=!E.some(function(e){{return e.read;}});}}
function openItem(e,ev){{e.read=true;pelagicIpc({{cmd:'reading_open',url:e.url,new_tab:!!(ev&&(ev.ctrlKey||ev.metaKey||ev.button===1))}});render();}}
function toggleItem(e){{e.read=!e.read;pelagicIpc({{cmd:'reading_toggle',url:e.url}});render();}}
function removeItem(e){{E=E.filter(function(x){{return x!==e;}});pelagicIpc({{cmd:'reading_remove',url:e.url}});render();}}
$('#q').addEventListener('input',render);
$('#clearRead').addEventListener('click',function(){{E=E.filter(function(e){{return !e.read;}});pelagicIpc({{cmd:'reading_clear_read'}});render();}});
window.pelagicUpdate=function(u){{if(typeof u==='string')u=JSON.parse(u);if(u&&u.items){{E=u.items;render();}}}};
render();"#,
        data = js_data(items)
    );
    library_shell(Library::Reading, "Reading list", EXTRA_CSS, body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_the_list() {
        let items = vec![
            ReadingItem { url: "https://a.example/post".into(), title: "A post".into(), added: 1_700_000_000.0, read: false, icon: None },
            ReadingItem { url: "https://b.example/".into(), title: "".into(), added: 1_600_000_000.0, read: true, icon: None },
        ];
        let html = reading_list_page(&items);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<title>Reading list</title>"));
        assert!(html.contains("\"url\":\"https://a.example/post\""));
        for cmd in ["reading_open", "reading_toggle", "reading_remove", "reading_clear_read"] {
            assert!(html.contains(&format!("cmd:'{cmd}'")), "{cmd}");
        }
        assert!(html.contains("class=\"on\" aria-current=\"page\">Reading list"));
        assert!(html.contains("data-nav=\"pelagic://history\""));
        assert!(html.contains("Content-Security-Policy"));
    }

    #[test]
    fn escapes_entries() {
        let items = vec![ReadingItem {
            url: "https://x.example/</script><script>alert(1)</script>".into(),
            title: "<img src=x onerror=alert(1)>".into(),
            ..Default::default()
        }];
        let html = reading_list_page(&items);
        assert!(!html.contains("</script><script>alert"));
        assert!(!html.contains("<img src=x"));
    }

    #[test]
    fn the_python_pelagics_entries_load() {
        let item: ReadingItem = serde_json::from_str(r#"{"url":"https://a/","title":"T","added":5.5,"read":true,"extra":1}"#).unwrap();
        assert_eq!((item.title.as_str(), item.added, item.read), ("T", 5.5, true));
        let bare: ReadingItem = serde_json::from_str(r#"{"url":"https://a/"}"#).unwrap();
        assert!(!bare.read);
    }
}
