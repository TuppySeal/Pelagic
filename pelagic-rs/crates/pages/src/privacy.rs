//! Two small pages from the Python Pelagic's menu and settings: Delete browsing data (`pelagic://clear`, after the
//! privacy tab of `SettingsDialog`) and Token usage (`pelagic://usage`, after `UsageDialog`).
//!
//! ## IPC commands
//! - `{cmd:"clear_browsing_data", range:"hour"|"day"|"week"|"month"|"all", kinds:["history"|"cookies"|"cache"|"downloads"]}`
//!   — the Delete button, after the page's own confirmation. The app answers with `window.pelagicCleared({ok,text})`.
//! - `{cmd:"open", url:"pelagic://history"|..., new_tab:false}` — the page switcher.

use serde::{Deserialize, Serialize};

use crate::{Library, js_data, library_shell};

/// What the Delete browsing data page shows about what there is to delete.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClearInfo {
    /// Pages in the history.
    pub history: usize,
}

const CLEAR_CSS: &str = ".opts{padding:6px 16px 14px}.opt{display:flex;align-items:flex-start;gap:10px;padding:9px 0;border-bottom:1px solid rgba(255,160,90,.07)}\
.opt:last-of-type{border-bottom:0}.opt input{margin-top:3px}.opt b{font-weight:600}.opt small{display:block;color:#CDB7A8;margin-top:2px}\
.range{display:flex;align-items:center;gap:10px;padding:14px 16px 4px}.range select{padding:7px 10px;border-radius:8px;border:1px solid rgba(255,160,90,.25);\
background:rgba(26,12,5,.9);color:#fff;font:inherit}.acts{display:flex;align-items:center;gap:12px;padding:6px 16px 16px}\
#status.ok{color:#9be3a8}#status.bad{color:#ffb4a9}";

/// The Delete browsing data page.
pub fn clear_data_page(info: &ClearInfo) -> String {
    let pages = if info.history == 1 { "1 page".to_string() } else { format!("{} pages", info.history) };
    let body = format!(
        r#"<div class="card"><h3>Delete browsing data</h3>
<div class="range"><label for="range">Time range</label><select id="range"><option value="hour">Last hour</option><option value="day">Last 24 hours</option>
<option value="week">Last 7 days</option><option value="month">Last 4 weeks</option><option value="all" selected>All time</option></select></div>
<div class="opts">
<label class="opt"><input type="checkbox" id="k-history" checked><span><b>Browsing history</b><small>{pages} in the history. The addresses you type are suggested from it.</small></span></label>
<label class="opt"><input type="checkbox" id="k-cookies" checked><span><b>Cookies and other site data</b><small>Signs you out of most sites, and clears what sites keep on this computer.</small></span></label>
<label class="opt"><input type="checkbox" id="k-cache" checked><span><b>Cached images and files</b><small>Pages may load a little slower the first time afterwards.</small></span></label>
<label class="opt"><input type="checkbox" id="k-downloads"><span><b>Download list</b><small>Clears the list on the Downloads page. The files stay on your computer.</small></span></label>
</div>
<div class="acts"><button class="btn danger" id="go">Delete data</button><span id="status" role="status"></span></div></div>
<p class="muted">Bookmarks, saved passwords, your settings and the reading list are not touched. Saved passwords are managed on their own page.</p>"#
    );
    let script = r#"var NAMES={history:'browsing history',cookies:'cookies and site data',cache:'cached files',downloads:'the download list'};
function kinds(){return ['history','cookies','cache','downloads'].filter(function(k){return $('#k-'+k).checked;});}
function sync(){$('#go').disabled=!kinds().length;}
document.querySelectorAll('.opt input').forEach(function(i){i.addEventListener('change',sync);});
$('#go').addEventListener('click',function(){var ks=kinds();if(!ks.length)return;
 var when=$('#range').options[$('#range').selectedIndex].text.toLowerCase();
 modal({title:'Delete browsing data',text:'Delete '+ks.map(function(k){return NAMES[k];}).join(', ')+' ('+when+')? This cannot be undone.',
  buttons:[{label:'Delete',value:'go',cls:'danger'}]},function(v){if(v!=='go')return;
  $('#go').disabled=true;$('#status').className='';$('#status').textContent='Deleting…';
  pelagicIpc({cmd:'clear_browsing_data',range:$('#range').value,kinds:ks});});});
window.pelagicCleared=function(r){if(typeof r==='string')r=JSON.parse(r);$('#status').textContent=r.text||(r.ok?'Done.':'Something could not be deleted.');
 $('#status').className=r.ok?'ok':'bad';sync();};
sync();"#;
    library_shell(Library::Other, "Delete browsing data", CLEAR_CSS, &body, script)
}

/// One provider's share of the session.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageProvider {
    pub id: String,
    pub calls: u64,
    pub input: u64,
    pub output: u64,
}

/// One logged task.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageEntry {
    pub time: String,
    pub mode: String,
    pub status: String,
    pub task: String,
    pub model: String,
    pub calls: u64,
    pub input: u64,
    pub output: u64,
    /// The tokens are counted by Pelagic, not reported by the provider.
    pub estimated: bool,
    pub cost: String,
}

/// What the Token usage page shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageInfo {
    /// The session's totals as one line (calls, tokens, cost).
    pub session: String,
    pub providers: Vec<UsageProvider>,
    /// The saved total of every logged task.
    pub saved: String,
    /// Newest first.
    pub entries: Vec<UsageEntry>,
    pub log_path: String,
}

const USAGE_CSS: &str = ".sum{padding:12px 16px}.sum p{margin:0 0 6px}.row .tok{flex:none;text-align:right;color:#CDB7A8;font-size:12px;white-space:nowrap}\
.row .cost{flex:none;width:150px;text-align:right;color:#FFB074;font-size:12px}.mode{display:inline-block;margin-right:8px;padding:1px 8px;border-radius:9px;\
background:rgba(255,160,90,.14);color:#FFB074;font-size:11px}code{color:#CDB7A8;word-break:break-all}";

/// The Token usage page.
pub fn usage_page(info: &UsageInfo) -> String {
    let body = r#"<div class="card"><h3>This session</h3><div class="sum" id="session"></div></div>
<div class="card"><h3>Recent tasks <span class="muted" style="font-weight:400">(newest first; ~ means estimated because the provider reported no usage)</span></h3><div id="list"></div></div>
<p class="muted">Log file: <code id="path"></code></p>"#;
    let script = r#"var U=__DATA__;
function n(v){return Number(v||0).toLocaleString('en-US');}
var s=$('#session');s.appendChild(el('p',null,U.session||'No AI requests yet in this session.'));
U.providers.forEach(function(p){s.appendChild(el('p','muted',p.id+': '+n(p.calls)+' calls, '+n(p.input)+' in / '+n(p.output)+' out'));});
s.appendChild(el('p',null,'Saved total so far: '+(U.saved||'nothing logged yet')));
var list=$('#list');
if(!U.entries.length)list.appendChild(el('div','empty','No tasks logged yet.'));
U.entries.forEach(function(e){var row=el('div','row'),txt=el('div','txt');
 var t=el('div','t');t.appendChild(el('span','mode',e.mode+(e.status&&e.status!=='done'?' · '+e.status:'')));t.appendChild(document.createTextNode(e.task||'(no description)'));t.title=e.task||'';
 txt.appendChild(t);txt.appendChild(el('div','u',e.time+' · '+(e.model||'')+' · '+n(e.calls)+(e.calls===1?' call':' calls')));row.appendChild(txt);
 row.appendChild(el('div','tok',(e.estimated?'~':'')+n(e.input+e.output)+' tokens\n'+n(e.input)+' in / '+n(e.output)+' out'));
 row.appendChild(el('div','cost',e.cost||''));list.appendChild(row);});
$('#path').textContent=U.log_path||'';"#
        .replace("__DATA__", &js_data(info));
    library_shell(Library::Other, "Token usage", USAGE_CSS, body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clear_page_has_its_options_and_command() {
        let html = clear_data_page(&ClearInfo { history: 1234 });
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<title>Delete browsing data</title>"));
        for id in ["k-history", "k-cookies", "k-cache", "k-downloads", "range", "go", "status"] {
            assert!(html.contains(&format!("id=\"{id}\"")), "{id}");
        }
        assert!(html.contains("cmd:'clear_browsing_data'"));
        assert!(html.contains("1234 pages"));
        assert!(clear_data_page(&ClearInfo { history: 1 }).contains("1 page "));
        assert!(html.contains("Content-Security-Policy"));
        assert!(html.contains("window.pelagicCleared"));
        // no entry of the page switcher is marked as the current one
        assert!(!html.contains("aria-current=\"page\""));
    }

    #[test]
    fn the_usage_page_carries_the_numbers_and_escapes_them() {
        let info = UsageInfo {
            session: "3 calls · 1,200 in + 300 out = 1,500 tokens · $0.0100 USD".into(),
            providers: vec![UsageProvider { id: "gemini".into(), calls: 3, input: 1200, output: 300 }],
            saved: "$1.2000 USD".into(),
            entries: vec![UsageEntry { time: "2026-12-09 10:00:00".into(), mode: "chat".into(), status: "done".into(),
                                       task: "</script><script>alert(1)</script>".into(), model: "m".into(), calls: 1, input: 10, output: 5,
                                       estimated: true, cost: "~$0.0001 USD".into() }],
            log_path: "C:\\Pelagic\\usage.log".into(),
        };
        let html = usage_page(&info);
        assert!(html.contains("<title>Token usage</title>"));
        assert!(html.contains("\"id\":\"gemini\""));
        assert!(html.contains("usage.log"));
        assert!(!html.contains("</script><script>alert"), "a task text can't close the script");
        assert!(!html.contains("__DATA__"));
    }
}
