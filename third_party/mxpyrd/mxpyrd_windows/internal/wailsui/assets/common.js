// Shared by the small pages (log, about, files, approve, panel).
const SVC='mxpyrd/internal/wailsui.Svc.';
let rt=null;
const $=id=>document.getElementById(id);
function C(m,...a){if(!rt)return Promise.resolve(null);return rt.Call.ByName(SVC+m,...a).catch(e=>{console.log(m,e);return null})}
function esc(s){return String(s??'').replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]))}
let _tt;function toast(t){const e=$('toast');if(!e)return;e.textContent=t;e.classList.add('on');clearTimeout(_tt);_tt=setTimeout(()=>e.classList.remove('on'),1800)}
document.addEventListener('contextmenu',e=>{if(!e.target.closest('input,textarea,.txtsel'))e.preventDefault()});
function boot(onReady,onPreview){import('/wails/runtime.js').then(m=>{rt=m;m.WML.Reload();onReady()}).catch(()=>onPreview&&onPreview())}
function TB(title,closeJs,extra){return `<div class="tb"><img src="icon.png" alt=""><span class="name">${esc(title)}</span>${extra||''}<span class="sp"></span><div class="wc"><button data-wml-window="Minimise" title="最小化"><svg viewBox="0 0 10 10"><path d="M0 5h10"/></svg></button><button data-wml-window="ToggleMaximise" title="最大化"><svg viewBox="0 0 10 10"><rect x=".5" y=".5" width="9" height="9"/></svg></button><button class="x" onclick="${closeJs}" title="关闭"><svg viewBox="0 0 10 10"><path d="M0 0l10 10M10 0L0 10"/></svg></button></div></div>`}

// Double-click on a title bar maximises / restores (frameless windows).
document.addEventListener('dblclick',e=>{if(!rt||!rt.Window||!document.querySelector('[data-wml-window="ToggleMaximise"]'))return;const t=e.target;
 if(!t.closest('.tb,.rt')||t.closest('button,input,textarea,select,a,.tab,.wc,.seg'))return;rt.Window.ToggleMaximise()});
