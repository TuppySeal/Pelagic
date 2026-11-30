//! The bookmark manager (`pelagic://bookmarks`), after `BookmarksDialog`/`BookmarksBar` in
//! `atlasbrowser/bookmarks_ui.py` and the folder rules in `store.py`: folders (in the order they were made, plus
//! any folder only named on a bookmark) and then the bookmarks bar itself. Search filters by title and URL (a
//! folder whose name matches stays listed). Click opens, ✎ edits name / URL / folder (or removes), drag a
//! bookmark onto another section to move it; folders can be opened all at once, renamed and deleted.
//!
//! ## IPC commands (folder `""` means the bookmarks bar itself)
//! - `{cmd:"open", url, new_tab}` — a bookmark was clicked.
//! - `{cmd:"bookmark_open_all", folder}` — "Open all (n)" on a folder: open each in a background tab.
//! - `{cmd:"bookmark_edit", url, title, new_url, folder}` — the edit dialog saved (`url` is the bookmark's
//!   current address; `new_url` is normalized and only applied if no other bookmark has it; an empty title
//!   becomes the URL), like `store.edit_bookmark`.
//! - `{cmd:"bookmark_move", url, folder}` — dragged to another section.
//! - `{cmd:"bookmark_remove", url}` — ✕ on a row, or Remove in the edit dialog.
//! - `{cmd:"folder_add", name}` — "New folder" (name trimmed, at most 40 characters, not a duplicate). Sent
//!   before the `bookmark_edit`/`bookmark_move` that puts a bookmark into a new folder.
//! - `{cmd:"folder_rename", old, new}` — ignored by the store when `new` is empty, unchanged or taken.
//! - `{cmd:"folder_delete", name, keep_bookmarks}` — `keep_bookmarks: true` moves its bookmarks to the bar,
//!   `false` deletes them too (asked only when the folder isn't empty).
//!
//! The page applies each change to its own copy at once, mirroring the store's rules.
//!
//! ## `window.pelagicUpdate(json)`
//! `{bookmarks:[Bookmark...], folders:[name...]}` replaces the page's data (either key may be left out).

use serde::{Deserialize, Serialize};

use crate::{Library, js_data, library_shell};

/// One bookmark, as stored in bookmarks.json (`folder` absent = on the bookmarks bar itself).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Bookmark {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Optional site icon for rendering (a `data:` URI or other loadable URL); not stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

const CSS: &str = r#"
.card h3 .fn{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.card h3 .fi{width:16px;height:12px;border-radius:2px 3px 3px 3px;background:#7FE3DA;opacity:.8;position:relative;flex:none}
.card h3 .fi:before{content:"";position:absolute;left:0;top:-3px;width:7px;height:4px;background:#7FE3DA;border-radius:2px 2px 0 0}
.card h3 .bar{width:14px;text-align:center;flex:none}
.card h3 .cnt{color:#a9c4ca;font-weight:400}
.hb{background:none;border:1px solid transparent;color:#a9c4ca;font:12px "Segoe UI",sans-serif;padding:3px 8px;border-radius:6px;cursor:pointer}
.hb:hover{border-color:rgba(127,227,218,.3);color:#fff}
.card.drop{border-color:#5FE0CF;box-shadow:0 0 0 2px #5FE0CF55}
.row[draggable=true]{cursor:grab}
.none{color:#a9c4ca;padding:10px 14px;font-size:13px}
"#;

/// The bookmark manager. `folders` is the store's folder list in order (`bookmark_folders.json`); folders only
/// named on a bookmark are added after them.
pub fn bookmarks_page(bookmarks: &[Bookmark], folders: &[String]) -> String {
    let body = r#"<div class="toolbar"><input class="search" id="q" type="search" placeholder="Search bookmarks…" autofocus autocomplete="off">
<button class="btn" id="newf">New folder</button></div>
<div id="list"></div>"#;
    let script = format!(
        r#"var B={bm},F={folders};
var NEW='\u0000new';
function folderOf(b){{return b.folder||'';}}
function allFolders(){{var n=F.slice();B.forEach(function(b){{if(b.folder&&n.indexOf(b.folder)<0)n.push(b.folder);}});return n;}}
function inFolder(f){{return B.filter(function(b){{return folderOf(b)===f;}});}}
function find(url){{for(var i=0;i<B.length;i++)if(B[i].url===url)return B[i];return null;}}
function askName(title,text,cb){{modal({{title:title,fields:[{{name:'n',label:'Folder name',value:text||''}}],buttons:[{{label:'OK',value:'ok',cls:'primary'}}]}},
 function(v,f){{var n=f.n.trim().slice(0,40);if(n)cb(n);}});}}
function addFolder(n){{if(n&&allFolders().indexOf(n)<0){{F=allFolders();F.push(n);pelagicIpc({{cmd:'folder_add',name:n}});}}return n;}}
function move(url,f){{var b=find(url);if(!b||folderOf(b)===f)return;pelagicIpc({{cmd:'bookmark_move',url:url,folder:f}});if(f)b.folder=f;else delete b.folder;render();}}
function remove(url){{pelagicIpc({{cmd:'bookmark_remove',url:url}});B=B.filter(function(b){{return b.url!==url;}});render();}}
function edit(url){{var b=find(url);if(!b)return;var opts=[['','Bookmarks bar']].concat(allFolders().map(function(f){{return [f,f];}}),[[NEW,'New folder…']]);
 modal({{title:'Edit bookmark',fields:[{{name:'title',label:'Name',value:b.title}},{{name:'url',label:'URL',value:b.url}},
  {{name:'folder',label:'Folder',type:'select',options:opts,value:folderOf(b)}}],
  buttons:[{{label:'Save',value:'save',cls:'primary'}},{{label:'Remove',value:'remove',cls:'danger'}}]}},
 function(v,f){{if(v==='remove'){{remove(url);return;}}
  function save(folder){{var nu=f.url.trim();if(nu&&nu.indexOf('://')<0&&!/^(about|data):/i.test(nu))nu=normalizeUrl(nu);
   pelagicIpc({{cmd:'bookmark_edit',url:url,title:f.title,new_url:nu,folder:folder}});
   b.title=f.title.trim()||b.url;if(nu&&nu!==url&&!find(nu))b.url=nu;if(folder)b.folder=folder;else delete b.folder;render();}}
  if(f.folder===NEW)setTimeout(function(){{askName('New folder','',function(n){{save(addFolder(n));}});}},0);else save(f.folder);}});}}
function renameFolder(old){{askName('Rename folder',old,function(n){{if(n===old||allFolders().indexOf(n)>=0)return;
 pelagicIpc({{cmd:'folder_rename',old:old,new:n}});F=allFolders().map(function(f){{return f===old?n:f;}});
 B.forEach(function(b){{if(b.folder===old)b.folder=n;}});render();}});}}
function deleteFolder(name){{var n=inFolder(name).length;
 function go(keep){{pelagicIpc({{cmd:'folder_delete',name:name,keep_bookmarks:keep}});F=allFolders().filter(function(f){{return f!==name;}});
  if(keep)B.forEach(function(b){{if(b.folder===name)delete b.folder;}});else B=B.filter(function(b){{return b.folder!==name;}});render();}}
 if(!n){{go(true);return;}}
 modal({{title:'Delete folder',text:'Delete the folder “'+name+'”? It has '+n+' bookmark'+(n!==1?'s':'')+'.',
  buttons:[{{label:'Keep them on the bar',value:'keep',cls:'primary'}},{{label:'Delete them too',value:'drop',cls:'danger'}}]}},function(v){{go(v==='keep');}});}}
function section(name,label,items,isFolder){{var card=el('section','card'),h=el('h3');
 if(isFolder)h.appendChild(el('span','fi'));else h.appendChild(el('span','bar','★'));
 var fn=el('span','fn',label);fn.title=label;h.appendChild(fn);h.appendChild(el('span','cnt',String(inFolder(name).length)));
 if(isFolder){{[['Open all',function(){{pelagicIpc({{cmd:'bookmark_open_all',folder:name}});}}],['Rename…',function(){{renameFolder(name);}}],['Delete',function(){{deleteFolder(name);}}]]
  .forEach(function(p){{var b=el('button','hb',p[0]);b.addEventListener('click',p[1]);h.appendChild(b);}});}}
 card.appendChild(h);
 card.addEventListener('dragover',function(ev){{if(ev.dataTransfer.types.indexOf('text/x-pelagic-bookmark')>=0){{ev.preventDefault();card.classList.add('drop');}}}});
 card.addEventListener('dragleave',function(ev){{if(!card.contains(ev.relatedTarget))card.classList.remove('drop');}});
 card.addEventListener('drop',function(ev){{ev.preventDefault();card.classList.remove('drop');var u=ev.dataTransfer.getData('text/x-pelagic-bookmark');if(u)move(u,name);}});
 items.forEach(function(b){{var row=el('div','row');row.draggable=true;
  row.addEventListener('dragstart',function(ev){{ev.dataTransfer.setData('text/x-pelagic-bookmark',b.url);ev.dataTransfer.setData('text/uri-list',b.url);}});
  row.appendChild(icon(b));var txt=el('div','txt'),a=el('a','t',b.title||b.url);a.title=b.title+'\n'+b.url;linkTo(a,b.url);a.draggable=false;
  txt.appendChild(a);var u=el('div','u',b.url);u.title=b.url;txt.appendChild(u);row.appendChild(txt);
  var e=el('button','x','✎');e.title='Edit…';e.addEventListener('click',function(){{edit(b.url);}});row.appendChild(e);
  var x=el('button','x','✕');x.title='Delete';x.addEventListener('click',function(){{remove(b.url);}});row.appendChild(x);card.appendChild(row);}});
 if(!items.length)card.appendChild(el('div','none',isFolder?'(empty)':'No bookmarks on the bar.'));return card;}}
function render(){{var q=$('#q').value.trim().toLowerCase(),list=$('#list');list.textContent='';
 function match(b){{return (b.title||'').toLowerCase().indexOf(q)>=0||b.url.toLowerCase().indexOf(q)>=0;}}
 allFolders().forEach(function(f){{var items=inFolder(f).filter(match);if(q&&!items.length&&f.toLowerCase().indexOf(q)<0)return;list.appendChild(section(f,f,items,true));}});
 var bar=inFolder('').filter(match);if(!q||bar.length)list.appendChild(section('','Bookmarks bar',bar,false));
 if(!B.length&&!allFolders().length){{list.textContent='';list.appendChild(el('div','empty','No bookmarks yet. Press Ctrl+D on a page to bookmark it.'));}}
 else if(!list.firstChild)list.appendChild(el('div','empty','No bookmarks match your search.'));}}
$('#q').addEventListener('input',render);
$('#newf').addEventListener('click',function(){{askName('New folder','',function(n){{addFolder(n);render();}});}});
window.pelagicUpdate=function(u){{if(typeof u==='string')u=JSON.parse(u);if(!u)return;if(u.bookmarks)B=u.bookmarks;if(u.folders)F=u.folders;render();}};
render();"#,
        bm = js_data(bookmarks),
        folders = js_data(folders),
    );
    library_shell(Library::Bookmarks, "Bookmarks", CSS, body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_bookmarks() {
        let b = vec![
            Bookmark { url: "https://a.com/".into(), title: "A".into(), folder: None, icon: None },
            Bookmark { url: "https://b.com/".into(), title: "B".into(), folder: Some("Work".into()), icon: None },
        ];
        let html = bookmarks_page(&b, &["Work".into(), "Empty".into()]);
        assert!(html.contains("<title>Bookmarks</title>"));
        assert!(html.contains("\"folder\":\"Work\""));
        assert!(html.contains("[\"Work\",\"Empty\"]"));
        for cmd in ["bookmark_edit", "bookmark_move", "bookmark_remove", "bookmark_open_all", "folder_add", "folder_rename", "folder_delete"] {
            assert!(html.contains(&format!("cmd:'{cmd}'")), "{cmd}");
        }
    }

    #[test]
    fn escapes_bookmarks() {
        let b = vec![Bookmark { url: "https://x/".into(), title: "</script><b>".into(), folder: Some("<i>".into()), icon: None }];
        let html = bookmarks_page(&b, &["</script>".into()]);
        assert!(!html.contains("</script><b>") && !html.contains("<i>"));
        assert_eq!(html.matches("</script>").count(), 1);
    }

    #[test]
    fn deserializes_store_format() {
        let b: Vec<Bookmark> = serde_json::from_str(
            r#"[{"url":"https://a/","title":"A"},{"url":"https://b/","title":"B","folder":"News"}]"#,
        )
        .unwrap();
        assert_eq!(b[0].folder, None);
        assert_eq!(b[1].folder.as_deref(), Some("News"));
        assert_eq!(serde_json::to_string(&b[0]).unwrap(), r#"{"url":"https://a/","title":"A"}"#);
    }
}
