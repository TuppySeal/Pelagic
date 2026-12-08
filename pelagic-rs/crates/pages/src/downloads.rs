//! The downloads page (`pelagic://downloads`, Ctrl+J), after `atlasbrowser/downloads.py`: each download with
//! its progress, speed and time left; Pause / Resume / Cancel while it runs, Open / Show in folder when done,
//! Retry when it failed, was cancelled or the file is gone, and ✕ to forget it (the file stays). Search filters
//! by name and URL; the footer has "Ask where to save each file", "Open Downloads folder" and "Clear list".
//! Pause / Resume / Cancel and "Ask where to save" only show where the web engine can do them.
//!
//! ## IPC commands (`id` is [`Download::id`])
//! - `{cmd:"download_pause", id}`, `{cmd:"download_resume", id}`, `{cmd:"download_cancel", id}`
//! - `{cmd:"download_keep", id}`, `{cmd:"download_discard", id}` — the answer for a program ([`DownloadState::Confirm`])
//! - `{cmd:"download_open", id}` — open the finished file.
//! - `{cmd:"download_open_with", id}` — choose which app opens it.
//! - `{cmd:"download_show", id}` — show it in its folder (Explorer `/select,`).
//! - `{cmd:"download_retry", id}` — download `url` again (the page drops the old row; the new download
//!   arrives through `pelagicUpdate`).
//! - `{cmd:"download_remove", id}` — forget one finished row (the file stays).
//! - `{cmd:"downloads_clear"}` — forget every row that isn't running or paused.
//! - `{cmd:"downloads_open_folder"}` — open the Downloads folder.
//! - `{cmd:"download_ask", value: bool}` — the "Ask where to save each file" setting (`download_ask`).
//! - `{cmd:"open", url, new_tab}` — the page switcher / the source link.
//!
//! ## `window.pelagicUpdate(json)`
//! - `{download: Download}` — add (at the top) or update the row with that `id`; send it as progress changes
//!   (e.g. every second while running, with `speed` in bytes per second).
//! - `{downloads: [Download...]}` — replace the whole list.
//! - `{ask: bool}` — update the checkbox.

use serde::{Deserialize, Serialize};

use crate::{Library, js_data, library_shell};

/// Where a download is at (downloads.py `DownloadRow.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Running,
    Paused,
    #[default]
    Done,
    Cancelled,
    Failed,
    /// Finished, but the file has since been removed from the computer.
    Missing,
    /// A program, waiting for Keep or Delete.
    Confirm,
    /// Waiting for the user to choose where to save it.
    Asking,
}

/// One row of the downloads page. Deserializes from the Python `downloads_history` entries (`name`, `size`,
/// `host`, `time`, `state`, `error`, `path`, `url`); `id` must be unique per row (assign one when loading).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Download {
    pub id: u64,
    pub url: String,
    /// File name shown (defaults to the last part of `path`).
    #[serde(alias = "name")]
    pub file: String,
    /// Full path of the file on disk.
    pub path: String,
    /// Host the file came from.
    pub host: String,
    /// Bytes received so far.
    pub received: u64,
    /// Size in bytes, 0 when unknown.
    #[serde(alias = "size")]
    pub total: u64,
    /// Current speed in bytes per second (0 = unknown).
    pub speed: f64,
    pub state: DownloadState,
    /// Why it failed, if it did.
    pub error: String,
    /// When it started (Unix seconds).
    pub time: f64,
}

/// "512 B", "1.5 KB", "3.2 MB", "1.0 GB" (downloads.py `human_size`).
pub fn human_size(n: f64) -> String {
    let mut n = n;
    for unit in ["B", "KB", "MB", "GB"] {
        if n < 1024.0 || unit == "GB" {
            return if unit == "B" { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") };
        }
        n /= 1024.0;
    }
    unreachable!()
}

/// "45 s", "3 min", "2 h 5 min" (downloads.py `human_time`).
pub fn human_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", s / 60)
    } else {
        format!("{} h {} min", s / 3600, s % 3600 / 60)
    }
}

const CSS: &str = r#"
.dl{display:flex;gap:12px;align-items:flex-start;padding:12px 14px;border-bottom:1px solid rgba(255,160,90,.08)}
.dl:last-child{border-bottom:0}
.fic{width:36px;height:42px;flex:none;border-radius:4px 10px 4px 4px;background:rgba(26,12,5,.9);border:1px solid rgba(255,160,90,.25);
display:flex;align-items:flex-end;justify-content:center;padding-bottom:5px;box-sizing:border-box;font-size:9.5px;font-weight:700;color:#FFB074;
letter-spacing:.3px;overflow:hidden}
.dl .name{font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.dl .name.gone{text-decoration:line-through;color:#8b93a7}
.dl .st{color:#CDB7A8;font-size:12.5px;margin-top:2px}.dl .src{color:#CDB7A8;font-size:12px;text-decoration:none}.dl .src:hover{text-decoration:underline}
.prog{height:6px;border-radius:3px;background:rgba(255,160,90,.12);margin-top:7px;overflow:hidden}
.prog i{display:block;height:100%;background:linear-gradient(90deg,#F0782A,#FFB074);border-radius:3px;transition:width .4s}
.prog.ind i{width:30%!important;animation:ind 1.2s infinite linear}@keyframes ind{from{margin-left:-30%}to{margin-left:100%}}
.acts{display:flex;gap:6px;flex:none;align-items:center}
.foot{display:flex;gap:8px;align-items:center;flex-wrap:wrap;margin-top:8px}.foot label{display:flex;gap:8px;align-items:center;flex:1;color:#CDB7A8}
"#;

/// The downloads page: `downloads` newest first; `ask` is the "Ask where to save each file" setting; `controls`:
/// the web engine can pause, resume, cancel and be told where to save.
pub fn downloads_page(downloads: &[Download], ask: bool, controls: bool) -> String {
    let body = r#"<div class="toolbar"><input class="search" id="q" type="search" placeholder="Search downloads" autocomplete="off"></div>
<div id="list"></div>
<div class="foot"><label id="asklabel"><input type="checkbox" id="ask"> Ask where to save each file</label><span style="flex:1"></span>
<button class="btn" id="folder">Open Downloads folder</button>
<button class="btn" id="clear" title="Remove finished downloads from this list (the files stay)">Clear list</button></div>"#;
    let script = format!(
        r#"var L={data},C={controls};$('#ask').checked={ask};if(!C)$('#asklabel').style.display='none';
function hs(n){{var u=['B','KB','MB','GB'];for(var i=0;i<4;i++){{if(n<1024||i===3)return i?n.toFixed(1)+' '+u[i]:Math.round(n)+' '+u[i];n/=1024;}}}}
function ht(s){{s=Math.max(0,Math.floor(s));if(s<60)return s+' s';if(s<3600)return Math.floor(s/60)+' min';return Math.floor(s/3600)+' h '+Math.floor(s%3600/60)+' min';}}
function nameOf(d){{return d.file||(d.path||'').split(/[\\/]/).pop()||'download';}}
function ext(d){{var m=/\.([a-z0-9]{{1,4}})$/i.exec(nameOf(d));return m?m[1].toUpperCase():'FILE';}}
function status(d){{var got=d.received||0,total=d.total||0;
 switch(d.state){{case 'running':var p=[total>0?hs(got)+' of '+hs(total):hs(got)];
   if(d.speed>0){{p.push(hs(d.speed)+'/s');if(total>0)p.push(ht((total-got)/d.speed)+' left');}}return p.join(' · ');
  case 'paused':return (d.error?'Interrupted · '+d.error:'Paused')+' · '+hs(got)+(total>0?' of '+hs(total):'');
  case 'asking':return 'Waiting for you to choose where to save it';
  case 'done':return ['Done',hs(total||got),d.host].filter(Boolean).join(' · ');
  case 'missing':return 'Removed from your computer';case 'cancelled':return 'Cancelled';
  case 'confirm':return 'Keep this file? Programs can harm your computer. Keep it only if you trust where it came from.';
  default:return 'Failed'+(d.error?': '+d.error:'');}}}}
function act(cmd,d){{pelagicIpc({{cmd:cmd,id:d.id}});}}
function going(st){{return st==='running'||st==='paused'||st==='asking'||st==='confirm';}}
function width(d){{return Math.min(100,(d.received||0)*100/d.total)+'%';}}
function row(d){{var r=el('div','dl'),st=d.state,active=going(st);r.setAttribute('data-id',d.id);r.appendChild(el('div','fic',ext(d)));
 var t=el('div','txt'),n=el('div','name'+(st==='missing'||st==='cancelled'?' gone':''),nameOf(d));n.title=d.path||'';t.appendChild(n);
 t.appendChild(el('div','st',status(d)));
 if(st==='running'||st==='paused'){{var pr=el('div','prog'),i=el('i');if(d.total>0)i.style.width=width(d);else pr.className+=' ind';pr.appendChild(i);t.appendChild(pr);}}
 else if(d.url){{var a=el('a','src',d.url);a.title=d.url;linkTo(a,d.url);t.appendChild(a);}}r.appendChild(t);
 var acts=el('div','acts');function b(label,cmd,tip,cls,after){{var x=el('button','btn'+(cls?' '+cls:''),label);if(tip)x.title=tip;
  x.addEventListener('click',function(){{act(cmd,d);if(after)after();}});acts.appendChild(x);}}
 if(st==='running'){{if(C){{b('Pause','download_pause');b('Cancel','download_cancel');}}}}
 else if(st==='paused'){{b('Resume','download_resume','','primary');b('Cancel','download_cancel');}}
 else if(st==='asking')b('Cancel','download_cancel');
 else if(st==='confirm'){{b('Keep','download_keep');b('Delete','download_discard','Delete the file','primary',function(){{drop(d.id);}});}}
 else if(st==='done'){{b('Open','download_open');b('Open with…','download_open_with','Choose which app opens it');b('Show in folder','download_show');}}
 else if(d.url)b('Retry','download_retry','Download it again','',function(){{drop(d.id);}});
 if(!active){{var x=el('button','x','✕');x.title='Remove from this list (the file stays)';x.addEventListener('click',function(){{act('download_remove',d);drop(d.id);}});acts.appendChild(x);}}
 r.appendChild(acts);return r;}}
function drop(id){{L=L.filter(function(d){{return d.id!==id;}});render();}}
function render(){{var q=$('#q').value.trim().toLowerCase(),list=$('#list');list.textContent='';
 var shown=L.filter(function(d){{return !q||nameOf(d).toLowerCase().indexOf(q)>=0||(d.url||'').toLowerCase().indexOf(q)>=0;}});
 if(!shown.length){{list.appendChild(el('div','empty',L.length?'No downloads match your search.':'Files you download appear here.'));return;}}
 var card=el('section','card');shown.forEach(function(d){{card.appendChild(row(d));}});list.appendChild(card);}}
$('#q').addEventListener('input',render);
$('#ask').addEventListener('change',function(){{pelagicIpc({{cmd:'download_ask',value:this.checked}});}});
$('#folder').addEventListener('click',function(){{pelagicIpc({{cmd:'downloads_open_folder'}});}});
$('#clear').addEventListener('click',function(){{pelagicIpc({{cmd:'downloads_clear'}});L=L.filter(function(d){{return going(d.state);}});render();}});
// a row that is only further along is brought up to date in place, so its buttons stay put under the pointer
function moved(d,before){{var r=$('#list [data-id="'+d.id+'"]');if(!r||before.state!==d.state||(before.total>0)!==(d.total>0))return false;
 r.querySelector('.st').textContent=status(d);var i=r.querySelector('.prog i');if(i&&d.total>0)i.style.width=width(d);return true;}}
window.pelagicUpdate=function(u){{if(typeof u==='string')u=JSON.parse(u);if(!u)return;if(u.ask!==undefined)$('#ask').checked=!!u.ask;
 if(u.downloads){{L=u.downloads;render();}}
 if(u.download){{var i=-1;L.forEach(function(d,j){{if(d.id===u.download.id)i=j;}});if(i<0){{L.unshift(u.download);render();return;}}
  var before=L[i];L[i]=u.download;if(!moved(u.download,before))render();}}}};
render();"#,
        data = js_data(downloads),
        ask = ask,
        controls = controls,
    );
    library_shell(Library::Downloads, "Downloads", CSS, body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_times() {
        assert_eq!(human_size(512.0), "512 B");
        assert_eq!(human_size(1536.0), "1.5 KB");
        assert_eq!(human_size(5.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0), "5120.0 GB");
        assert_eq!(human_time(45.0), "45 s");
        assert_eq!(human_time(185.0), "3 min");
        assert_eq!(human_time(7500.0), "2 h 5 min");
    }

    #[test]
    fn deserializes_python_history_entry() {
        let d: Download = serde_json::from_str(
            r#"{"path":"C:\\Users\\me\\Downloads\\a.zip","url":"https://x.com/a.zip","host":"x.com",
                "time":1700000000.5,"size":2048,"state":"failed","name":"a.zip","error":"Network error"}"#,
        )
        .unwrap();
        assert_eq!(d.file, "a.zip");
        assert_eq!(d.total, 2048);
        assert_eq!(d.state, DownloadState::Failed);
        assert_eq!(d.id, 0);
        let d: Download = serde_json::from_str(r#"{"path":"x","state":"missing"}"#).unwrap();
        assert_eq!(d.state, DownloadState::Missing);
    }

    #[test]
    fn renders_downloads() {
        let d = vec![
            Download { id: 1, file: "big.iso".into(), state: DownloadState::Running, received: 10, total: 100, speed: 5.0, ..Default::default() },
            Download { id: 2, file: "<script>x.exe".into(), state: DownloadState::Done, ..Default::default() },
        ];
        let html = downloads_page(&d, false, true);
        assert!(html.contains("<title>Downloads</title>"));
        assert!(html.contains("$('#ask').checked=false"));
        assert!(html.contains(",C=true;"));
        assert!(downloads_page(&d, false, false).contains(",C=false;"));
        assert!(html.contains("\"state\":\"running\""));
        assert!(!html.contains("<script>x.exe"));
        for cmd in ["download_pause", "download_resume", "download_cancel", "download_keep", "download_discard", "download_open", "download_open_with", "download_show", "download_retry", "download_remove", "downloads_clear", "downloads_open_folder", "download_ask"] {
            assert!(html.contains(cmd), "{cmd}");
        }
    }
}
