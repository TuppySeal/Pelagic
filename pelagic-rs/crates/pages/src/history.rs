//! The history page (`pelagic://history`), after `HistoryDialog` in `atlasbrowser/library.py`: a searchable list
//! grouped under a heading per day (Today, Yesterday, "Monday, March 3, 2026"), newest first, in local time.
//! Select rows and "Delete selected", ✕ one row, or "Clear all history". (The Python dialog's read-only
//! Google Chrome tab is not ported.)
//!
//! ## IPC commands
//! - `{cmd:"open", url, new_tab}` — a row was clicked (`new_tab` on Ctrl/middle click).
//! - `{cmd:"history_delete", urls:[...]}` — delete these URLs from history (one ✕, or the selection).
//! - `{cmd:"history_clear"}` — after the user confirmed "Delete all of Pelagic's browsing history?".
//! - `{cmd:"open", url:"pelagic://bookmarks"|..., new_tab:false}` — the page switcher.
//!
//! The page removes deleted rows itself; search filters the loaded rows on the page.
//!
//! ## `window.pelagicUpdate(json)`
//! `{entries:[HistoryEntry...]}` replaces the list (e.g. after a visit while the page is open).

use serde::{Deserialize, Serialize};

use crate::{Library, js_data, library_shell};

/// One history row (`url, title, visits, last` from the store; `last` is a Unix time in seconds).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub visits: i64,
    #[serde(default)]
    pub last: f64,
    /// Optional site icon (a `data:` URI or other loadable URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// The history page. `entries` newest first (Python showed up to 3000).
pub fn history_page(entries: &[HistoryEntry]) -> String {
    let body = r#"<div class="toolbar"><input class="search" id="q" type="search" placeholder="Search history" autofocus autocomplete="off">
<button class="btn" id="del" disabled>Delete selected</button><button class="btn danger" id="clear">Clear all history</button></div>
<div id="list"></div>"#;
    let script = format!(
        r#"var E={data};
function dayLabel(d){{var t=new Date();t.setHours(0,0,0,0);var x=new Date(d);x.setHours(0,0,0,0);var diff=Math.round((t-x)/864e5);
 if(diff===0)return 'Today';if(diff===1)return 'Yesterday';return d.toLocaleDateString([],{{weekday:'long',month:'long',day:'numeric',year:'numeric'}});}}
var selected={{}};
function render(){{var q=$('#q').value.trim().toLowerCase(),list=$('#list');list.textContent='';var card=null,cur=null,shown=0;
 E.forEach(function(e){{if(q&&(e.title||'').toLowerCase().indexOf(q)<0&&e.url.toLowerCase().indexOf(q)<0)return;
  var d=new Date((e.last||0)*1000),key=d.toDateString();
  if(key!==cur){{cur=key;card=el('section','card');card.appendChild(el('h3',null,dayLabel(d)));list.appendChild(card);}}
  var row=el('div','row'),cb=el('input');cb.type='checkbox';cb.checked=!!selected[e.url];cb.setAttribute('aria-label','Select');
  cb.addEventListener('change',function(){{if(cb.checked)selected[e.url]=1;else delete selected[e.url];upd();}});
  row.appendChild(cb);row.appendChild(el('span','time',d.toLocaleTimeString([],{{hour:'numeric',minute:'2-digit'}})));row.appendChild(icon(e));
  var txt=el('div','txt'),a=el('a','t',e.title||e.url);a.title=e.title||e.url;linkTo(a,e.url);txt.appendChild(a);
  var u=el('div','u',e.url);u.title=e.url;txt.appendChild(u);row.appendChild(txt);
  var x=el('button','x','✕');x.title='Delete from history';x.addEventListener('click',function(){{del([e.url]);}});row.appendChild(x);
  card.appendChild(row);shown++;}});
 if(!shown)list.appendChild(el('div','empty',q?'No history matches your search.':'Nothing here yet.'));upd();}}
function upd(){{$('#del').disabled=!Object.keys(selected).length;}}
function del(urls){{if(!urls.length)return;pelagicIpc({{cmd:'history_delete',urls:urls}});var gone={{}};urls.forEach(function(u){{gone[u]=1;delete selected[u];}});
 E=E.filter(function(e){{return !gone[e.url];}});render();}}
$('#q').addEventListener('input',render);
$('#del').addEventListener('click',function(){{del(Object.keys(selected));}});
$('#clear').addEventListener('click',function(){{modal({{title:'Clear history',text:"Delete all of Pelagic's browsing history?",
 buttons:[{{label:'Clear all history',value:'yes',cls:'danger'}}]}},function(){{pelagicIpc({{cmd:'history_clear'}});E=[];selected={{}};render();}});}});
window.pelagicUpdate=function(u){{if(typeof u==='string')u=JSON.parse(u);if(u&&u.entries){{E=u.entries;render();}}}};
render();"#,
        data = js_data(entries)
    );
    library_shell(Library::History, "History", "", body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_history() {
        let e = vec![
            HistoryEntry { url: "https://a.com/".into(), title: "A site".into(), visits: 3, last: 1_700_000_000.0, icon: None },
            HistoryEntry { url: "https://b.com/".into(), title: "".into(), visits: 1, last: 1_600_000_000.0, icon: None },
        ];
        let html = history_page(&e);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<title>History</title>"));
        assert!(html.contains("\"url\":\"https://a.com/\""));
        assert!(html.contains("cmd:'history_delete'") && html.contains("cmd:'history_clear'"));
        assert!(html.contains("data-nav=\"pelagic://bookmarks\""));
        assert!(html.contains("class=\"on\" aria-current=\"page\">History"));
        assert!(html.contains("Content-Security-Policy"));
    }

    #[test]
    fn escapes_entries() {
        let e = vec![HistoryEntry {
            url: "https://x.com/</script><script>alert(1)</script>".into(),
            title: "<img src=x onerror=alert(1)>".into(),
            ..Default::default()
        }];
        let html = history_page(&e);
        assert!(!html.contains("</script><script>alert"));
        assert!(!html.contains("<img src=x"));
        assert!(html.contains("\\u003cimg src=x onerror=alert(1)\\u003e"));
    }

    #[test]
    fn entries_deserialize() {
        let e: HistoryEntry = serde_json::from_str(r#"{"url":"https://a/","last":5}"#).unwrap();
        assert_eq!(e.visits, 0);
        assert_eq!(e.last, 5.0);
    }
}
