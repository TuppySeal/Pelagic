$('#offer').checked=!!D.offer;
$('#offer').addEventListener('change',function(){pelagicIpc({cmd:'pw_setting',key:'autofill',value:$('#offer').checked});});
if(D.unreadable){var u=$('#unreadable');u.style.display='block';u.textContent='The saved addresses and cards could not be read: '+D.unreadable;}
$('#where').textContent='Saved on this computer, encrypted with '+D.protectedBy+'. The AI never sees card details and never fills these in. Security codes (CVC) are never saved.';
var ADDRESS_FORM=[['name','Name'],['organization','Company'],['street','Street address'],['street2','Apartment, suite, etc.'],['city','City'],
 ['state','State / province'],['postal','ZIP / postal code'],['country','Country'],['tel','Phone'],['email','Email']];
function editAddress(it){var f=it?it.fields:{};
 modal({title:it?'Edit address':'Add address',fields:ADDRESS_FORM.map(function(p){return {name:p[0],label:p[1],value:f[p[0]]||''};}),
  buttons:[{label:'Save',value:'save',cls:'primary'}]},
 function(_v,vals){var any=false;for(var k in vals)if(vals[k].trim())any=true;if(!any){pelagicToast('Fill in at least one field.');return false;}
  pelagicIpc({cmd:'af_save',kind:'addresses',id:it?it.id:'',fields:vals});});}
function editCard(it){var f=it?it.fields:{},now=new Date().getFullYear(),months=[],years=[];
 for(var m=1;m<=12;m++)months.push([String(m),(m<10?'0':'')+m]);
 for(var y=now-1;y<=now+15;y++)years.push([String(y),String(y)]);
 if(f.cc_year&&+f.cc_year<now-1)years.unshift([f.cc_year,f.cc_year]);
 modal({title:it?'Edit card':'Add card',text:'The security code (CVC) is never saved. You type it each time.',fields:[
   {name:'cc_number',label:'Card number',placeholder:it?'•••• '+it.last4+' (leave empty to keep)':''},
   {name:'cc_name',label:'Name on card',value:f.cc_name||''},
   {name:'cc_month',label:'Expiry month',type:'select',options:months,value:f.cc_month||'1'},
   {name:'cc_year',label:'Expiry year',type:'select',options:years,value:f.cc_year||String(now+3)},
   {name:'nickname',label:'Nickname',value:f.nickname||'',placeholder:'Optional, e.g. Work card'}],
  buttons:[{label:'Save',value:'save',cls:'primary'}]},
 function(_v,vals){if(!it&&!vals.cc_number.replace(/\D/g,'')){pelagicToast("That doesn't look like a valid card number.");return false;}
  pelagicIpc({cmd:'af_save',kind:'cards',id:it?it.id:'',fields:vals});});}
function del(kind,it){modal({title:'Delete',text:'Delete this saved item?',buttons:[{label:'Delete',value:'d',cls:'danger'}]},
 function(){pelagicIpc({cmd:'af_delete',kind:kind,id:it.id});});}
function list(box,items,kind,edit,sub){if(!items.length){box.appendChild(el('div','empty','Nothing saved yet.'));return;}
 items.forEach(function(it){var row=el('div','row'),txt=el('div','txt');txt.appendChild(el('span','t',it.label));var s=sub(it);if(s)txt.appendChild(el('div','u',s));
  row.appendChild(txt);row.appendChild(btn('Edit…','',function(){edit(it);}));
  var d=el('button','x','✕');d.title='Delete';d.addEventListener('click',function(){del(kind,it);});row.appendChild(d);box.appendChild(row);});}
list($('#addrList'),D.addresses,'addresses',editAddress,function(it){var f=it.fields;return [f.postal,f.country,f.tel,f.email].filter(Boolean).join('  ·  ');});
list($('#cardList'),D.cards,'cards',editCard,function(it){var f=it.fields;var m=+f.cc_month;
 return [f.cc_name,m?('Expires '+(m<10?'0':'')+m+'/'+String(f.cc_year||'').slice(-2)):''].filter(Boolean).join('  ·  ');});
$('#addAddr').addEventListener('click',function(){editAddress(null);});
$('#addCard').addEventListener('click',function(){editCard(null);});
