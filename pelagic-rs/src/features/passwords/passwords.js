var MASK='••••••••', shown={}, hideTimers={};
$('#offer').checked=!!D.offer;
$('#offer').addEventListener('change',function(){pelagicIpc({cmd:'pw_setting',key:'save_passwords',value:$('#offer').checked});});
if(D.unreadable){var u=$('#unreadable');u.style.display='block';u.textContent='The saved passwords could not be read: '+D.unreadable;}
$('#where').textContent='Saved on this computer, encrypted with '+D.protectedBy+'. The AI never sees saved passwords.';
function byId(id){for(var i=0;i<D.logins.length;i++)if(D.logins[i].id===id)return D.logins[i];return null;}
function hide(id){delete shown[id];clearTimeout(hideTimers[id]);var c=document.querySelector('[data-pw="'+id+'"]');if(c){c.textContent=MASK;}
 var b=document.querySelector('[data-show="'+id+'"]');if(b)b.textContent='Show';}
/* the app answers pw_reveal with this; the password is hidden again after 30 s or when the page is hidden */
window.pelagicReveal=function(o){if(!o||!byId(o.id))return;shown[o.id]=1;var c=document.querySelector('[data-pw="'+o.id+'"]');if(c)c.textContent=o.password;
 var b=document.querySelector('[data-show="'+o.id+'"]');if(b)b.textContent='Hide';clearTimeout(hideTimers[o.id]);hideTimers[o.id]=setTimeout(function(){hide(o.id);},30000);};
document.addEventListener('visibilitychange',function(){if(document.hidden)Object.keys(shown).forEach(hide);});
function editLogin(x){
 modal({title:x?'Edit password':'Add password',fields:[
   {name:'origin',label:'Site',value:x?x.origin:'',placeholder:'https://example.com'},
   {name:'username',label:'Username',value:x?x.username:''},
   {name:'password',label:'Password',type:'password',placeholder:x?'Leave empty to keep the saved password':''},
   {name:'note',label:'Note',value:x?x.note:''}],
  buttons:[{label:'Save',value:'save',cls:'primary'}]},
 function(_v,f){if(!f.origin.trim()){pelagicToast('Enter a web address such as https://example.com.');return false;}
  if(!x&&!f.password){pelagicToast("The password can't be empty.");return false;}
  pelagicIpc({cmd:'pw_save',id:x?x.id:'',origin:f.origin,username:f.username,password:f.password,note:f.note});});}
function del(x){modal({title:'Delete password',text:'Delete the saved password for '+(x.username||'this login')+' on '+x.site+'?',
 buttons:[{label:'Delete',value:'del',cls:'danger'}]},function(){pelagicIpc({cmd:'pw_delete',id:x.id});});}
function render(){var q=$('#q').value.trim().toLowerCase(),list=$('#list');list.textContent='';var card=null,cur=null,n=0;
 D.logins.forEach(function(x){if(q&&x.origin.toLowerCase().indexOf(q)<0&&x.username.toLowerCase().indexOf(q)<0&&(x.note||'').toLowerCase().indexOf(q)<0)return;
  if(x.site!==cur){cur=x.site;card=el('section','card');var h=el('h3');h.appendChild(el('span','ic',(x.site.charAt(0)||'?').toUpperCase()));
   h.appendChild(el('span',null,x.site));card.appendChild(h);list.appendChild(card);}
  var row=el('div','row'),txt=el('div','txt');txt.appendChild(el('span','t',x.username||'(no username)'));
  var sub=el('div','u',x.origin+(x.note?'  ·  '+x.note:''));sub.title=x.origin;txt.appendChild(sub);row.appendChild(txt);
  var pw=el('span','pw',MASK);pw.setAttribute('data-pw',x.id);row.appendChild(pw);
  var sb=btn('Show','',function(){if(shown[x.id])hide(x.id);else pelagicIpc({cmd:'pw_reveal',id:x.id});});sb.setAttribute('data-show',x.id);row.appendChild(sb);
  row.appendChild(btn('Copy','',function(){pelagicIpc({cmd:'pw_copy',id:x.id});}));
  row.appendChild(btn('Edit…','',function(){editLogin(x);}));
  var d=el('button','x','✕');d.title='Delete';d.addEventListener('click',function(){del(x);});row.appendChild(d);
  card.appendChild(row);n++;});
 if(!n)list.appendChild(el('div','empty',q?'No passwords match your search.':'No saved passwords yet. Pelagic offers to save them when you sign in to a site.'));}
$('#q').addEventListener('input',render);
$('#add').addEventListener('click',function(){editLogin(null);});
render();
/* never saved */
(function(){var box=$('#neverList');if(!D.never.length){box.appendChild(el('div','empty','No sites yet.'));return;}
 var card=el('section','card');D.never.forEach(function(o){var row=el('div','row');row.appendChild(el('span','txt',o));
  row.appendChild(btn('Remove','',function(){pelagicIpc({cmd:'pw_never_remove',origin:o});}));card.appendChild(row);});box.appendChild(card);})();
/* checkup */
$('#check').addEventListener('click',function(){$('#check').disabled=true;$('#checkStatus').textContent='Checking '+D.logins.length+' passwords…';
 pelagicIpc({cmd:'pw_checkup'});});
window.pelagicCheckup=function(r){$('#check').disabled=false;$('#checkStatus').textContent=r.status;var box=$('#issues');box.textContent='';
 if(!r.items.length)return;var card=el('section','card');
 r.items.forEach(function(it){var row=el('div','row'),txt=el('div','txt');txt.appendChild(el('span','t',it.site+'  ·  '+(it.username||'(no username)')));
  txt.appendChild(el('div','u'+(it.leaked?' leak':''),it.why));row.appendChild(txt);
  row.appendChild(btn('Change on the site','',function(){pelagicIpc({cmd:'pw_open_site',id:it.id});}));
  row.appendChild(btn('Edit…','',function(){var x=byId(it.id);if(x)editLogin(x);}));card.appendChild(row);});
 box.appendChild(card);};
/* import / export */
$('#importBtn').addEventListener('click',function(){$('#file').value='';$('#file').click();});
$('#googleBtn').addEventListener('click',function(){pelagicIpc({cmd:'pw_google_import'});});
$('#file').addEventListener('change',function(){var f=$('#file').files[0];if(!f)return;var r=new FileReader();
 r.onload=function(){pelagicIpc({cmd:'pw_import',text:String(r.result)});};r.onerror=function(){pelagicToast("Couldn't read that file.");};r.readAsText(f);});
$('#exportBtn').addEventListener('click',function(){modal({title:'Export passwords',
 text:'This saves all '+D.logins.length+' passwords, unencrypted, to a CSV file in your Downloads folder. Anyone who can open that file can read them.',
 buttons:[{label:'Export',value:'x',cls:'primary'}]},function(){pelagicIpc({cmd:'pw_export'});});});
