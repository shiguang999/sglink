// v2.0 main window. State comes from the Go side (internal/ui, hidden walk
// window) every 700 ms; actions call the same code as the old buttons.
const SVC='mxpyrd/internal/wailsui.Svc.';
let rt=null,st=null,shown=false,remember=false,peerShown=false,filter='all',menuPeer='',nameFor='';
const $=id=>document.getElementById(id);
const EYE='<svg viewBox="0 0 24 24"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>';
const EYEOFF='<svg viewBox="0 0 24 24"><path d="M3 3l18 18M10.6 5.1A10 10 0 0 1 12 5c6.5 0 10 7 10 7a17 17 0 0 1-3.2 4.1M6.6 6.6C3.7 8.4 2 12 2 12s3.5 7 10 7c1.8 0 3.4-.5 4.7-1.3M9.9 9.9a3 3 0 0 0 4.2 4.2"/></svg>';
function C(m,...a){if(!rt)return Promise.resolve(null);return rt.Call.ByName(SVC+m,...a).catch(e=>{console.log(m,e);return null})}
let tt;function toast(t){const e=$('toast');e.textContent=t;e.classList.add('on');clearTimeout(tt);tt=setTimeout(()=>e.classList.remove('on'),1800)}
function esc(s){return String(s??'').replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]))}
function hue(s){let h=0;for(const c of s)h=(h*31+c.charCodeAt(0))%360;return h}
function drawRemember(){$('rbox').classList.toggle('off',!remember)}
function togglePeerPw(){peerShown=!peerShown;$('ppw').type=peerShown?'text':'password';$('eyeP').innerHTML=peerShown?EYEOFF:EYE}
function render(){
 if(!st)return;
 $('ver').textContent='v'+st.version;
 $('cliCard').style.display=st.hostOnly?'none':'';
 $('recWrap').style.display=st.hostOnly?'none':'';
 $('row').style.gridTemplateColumns=st.hostOnly?'1fr':'';
 $('idcap').textContent=st.idCaption;
 const idv=$('idv');idv.classList.toggle('lan',st.isLan);idv.textContent=st.id;
 $('pwcap').textContent=st.pwdFixed?'固定密码':'一次性密码';
 $('pw').textContent=(shown||!st.password)?(st.password||'—'):'••••••••';
 $('eyeH').innerHTML=shown?EYEOFF:EYE;
 $('newpw').style.display=st.canNewPwd?'':'none';
 $('lan').textContent=st.lanInfo;
 $('hbtn').textContent=st.hostButton;
 const hs=$('hstat');hs.className='pill '+st.hostTone;hs.title=st.hostTip||st.hostStatus;$('hstatT').textContent=st.hostStatus;
 const cs=$('cstat');cs.className='cstat '+st.clientTone;cs.title=st.clientTip||st.clientStatus;$('cstatT').textContent=st.clientStatus;
 $('sdot').className=st.live>0?'live':(st.hostTone==='ok'?'ok':(st.hostTone==='busy'?'warn':(st.hostTone==='err'?'err':'')));
 $('sleft').textContent=st.live>0?('正在控制 '+st.live+' 台'):(st.hostTone==='ok'?'本机可被连接':st.hostStatus);
 drawRecents();
}
let lastRec='';
function drawRecents(){
 const list=(st.recents||[]).filter(r=>filter==='all'||(filter==='lan')===r.isLan);
 const key=filter+JSON.stringify(list);if(key===lastRec)return;lastRec=key;
 $('rc').textContent=(st.recents||[]).length?((st.recents||[]).length+' 台'):'';
 const g=$('grid');
 if(!list.length){g.style.display='block';g.innerHTML='<div class="empty">'+((st.recents||[]).length?'这一类还没有记录':'连接过的电脑会出现在这里，单击填入，双击直接连接')+'</div>';return}
 g.style.display='';
 g.innerHTML=list.map(r=>{const h=hue(r.peer);const title=r.name||r.display;const ini=r.name?esc(r.name.replace(/\s/g,'').slice(0,2)):'<svg viewBox="0 0 24 24" style="width:34px;height:34px;stroke:#fff;stroke-width:1.6;fill:none;stroke-linecap:round;stroke-linejoin:round;opacity:.9"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>';
  return `<div class="dev" data-p="${esc(r.peer)}" title="单击填入，双击连接，右键更多"><div class="av" style="background:linear-gradient(135deg,hsl(${h},62%,42%),hsl(${(h+40)%360},70%,62%))">${ini}${r.live?'<span class="live">连接中</span>':''}<span class="tag">${r.isLan?'局域网':'公网'}${r.hasPwd?' · 存了密码':''}</span></div><div class="di"><div class="n"><i class="${r.live?'on':''}"></i>${esc(title)}</div><div class="s"><span>${esc(r.name?r.display:'')}</span><em>${esc(r.ago)}</em></div></div></div>`}).join('');
 g.querySelectorAll('.dev').forEach(d=>{const p=d.dataset.p;
  d.onclick=()=>fill(p);
  d.ondblclick=()=>fill(p).then(()=>connect(false));
  d.oncontextmenu=e=>{e.preventDefault();openMenu(p,e.clientX,e.clientY)}});
}
async function fill(p){const f=await C('Fill',p);if(!f)return;$('peer').value=f.peer;$('ppw').value=f.password;remember=f.remember;drawRemember();kind();poll()}
function kind(){const v=$('peer').value.trim();$('kind').textContent=!v?'':(/^[\d\s]+$/.test(v)?'公网 ID':'局域网');$('kind').style.display=v?'':'none'}
function connect(files){
 C('Connect',$('peer').value,$('ppw').value,remember,files);
 if(!files){const b=$('go');b.classList.add('busy');setTimeout(()=>b.classList.remove('busy'),1200)}
 setTimeout(poll,300);
}
function openMenu(p,x,y){menuPeer=p;const r=(st.recents||[]).find(r=>r.peer===p)||{};const m=$('menu');
 m.innerHTML='<a data-a="go">连接</a><a data-a="file">文件传输</a><a data-a="rename">改备注…</a>'+(r.hasPwd?'<a data-a="forget">忘记密码</a>':'')+'<a data-a="remove" class="red">删除</a>';
 m.style.display='block';m.style.left=Math.min(x,innerWidth-170)+'px';m.style.top=Math.min(y,innerHeight-m.offsetHeight-8)+'px';
 m.querySelectorAll('a').forEach(a=>a.onclick=()=>menuAct(a.dataset.a,r))}
async function menuAct(a,r){$('menu').style.display='none';const p=menuPeer;
 if(a==='go'||a==='file'){await fill(p);connect(a==='file')}
 else if(a==='rename'){nameFor=p;$('mname').value=r.name||'';$('modal').style.display='grid';$('mname').focus()}
 else{C('Recent',p,a,'');setTimeout(poll,200)}}
function closeModal(){$('modal').style.display='none'}
function saveName(){C('Recent',nameFor,'rename',$('mname').value.trim());closeModal();setTimeout(poll,200)}
$('mname').addEventListener('keydown',e=>{if(e.key==='Enter')saveName();if(e.key==='Escape')closeModal()});
document.addEventListener('click',e=>{if(!e.target.closest('.menu'))$('menu').style.display='none'});
document.addEventListener('contextmenu',e=>{if(!e.target.closest('input'))e.preventDefault()});
['peer','ppw'].forEach(id=>$(id).addEventListener('keydown',e=>{if(e.key==='Enter')connect(false)}));
$('peer').addEventListener('input',kind);
document.querySelectorAll('.seg button').forEach(b=>b.onclick=()=>{document.querySelectorAll('.seg button').forEach(x=>x.classList.remove('on'));b.classList.add('on');filter=b.dataset.f;drawRecents()});
let polling=false;
async function poll(){if(polling||!rt)return;polling=true;try{const s=await C('State');if(s){st=s;render();notice(s.notice)}}finally{polling=false}}
$('eyeP').innerHTML=EYE;$('eyeH').innerHTML=EYE;drawRemember();kind();
import('/wails/runtime.js').then(m=>{rt=m;m.WML.Reload();poll();setInterval(poll,700)}).catch(()=>{
 // Preview outside the app (browser): sample data.
 st={version:'2.0.0-test1',idCaption:'本机 ID',id:'482 913 657',password:'k7m2qx9p4a',canNewPwd:true,lanInfo:'局域网也可直接输入 IP：192.168.1.23',hostStatus:'已就绪，可被连接',hostTone:'ok',hostButton:'停止',clientStatus:'未连接',clientTone:'idle',live:0,
  recents:[{peer:'715204388',display:'715 204 388',name:'办公室主机',ago:'3 分钟前',hasPwd:true,live:true},{peer:'192.168.1.40',display:'192.168.1.40',name:'家里台式机',ago:'昨天',isLan:true},{peer:'603117942',display:'603 117 942',name:'',ago:'3 天前',hasPwd:true},{peer:'880451026',display:'880 451 026',name:'财务笔记本',ago:'2 周前'}]};render()});

let ntcSeen=-1;
function notice(n){if(!n)return;if(ntcSeen<0){ntcSeen=n.seq;return}if(n.seq<=ntcSeen)return;ntcSeen=n.seq;
 let e=document.getElementById('ntc');if(!e){e=document.createElement('div');e.id='ntc';e.className='ntc';e.innerHTML='<div class="bx"><h4><i></i><span></span></h4><p></p><div class="foot"><button class="btn pri">确定</button></div></div>';document.body.appendChild(e);
  const shut=()=>{e.classList.remove('on');if(e.dataset.pw){const p=$('ppw');if(p){p.focus();p.select()}}};e.querySelector('button').onclick=shut;document.addEventListener('keydown',k=>{if(e.classList.contains('on')&&(k.key==='Enter'||k.key==='Escape')){shut();k.preventDefault();k.stopPropagation()}},true)}
 e.classList.toggle('warn',!!n.warn);e.dataset.pw=n.title==='密码错误'?'1':'';e.querySelector('h4 span').textContent=n.title||'';e.querySelector('p').textContent=n.text||'';e.classList.add('on');e.querySelector('button').focus()}

// Double-click on a title bar maximises / restores (frameless windows).
document.addEventListener('dblclick',e=>{if(!rt||!rt.Window||!document.querySelector('[data-wml-window="ToggleMaximise"]'))return;const t=e.target;
 if(!t.closest('.tb,.rt')||t.closest('button,input,textarea,select,a,.tab,.wc,.seg'))return;rt.Window.ToggleMaximise()});
