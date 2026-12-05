import { Session, Msg, Codec, CodecCap, u32, mouse, key, ping, pongRTT, viewerScreen,
  parseScreenInfo, parseVideo, parseFrame, parseCursor, parseCodecInfo, text, utf8, avcCodecString, streamSettings } from './session.js';
import { enhance, refresh } from './dropdown.js';
import { RemoteAudio } from './audio.js';
import { lookup } from './keymap.js';

const $ = id => document.getElementById(id);
const store = {
  get(k, d) { try { const v = localStorage.getItem('mxpyrd.' + k); return v === null ? d : v; } catch { return d; } },
  set(k, v) { try { localStorage.setItem('mxpyrd.' + k, v); } catch {} },
};

let cfg = { hasToken: false, allowLAN: false, userServer: false, hasServer: true, version: '' };

// Gateway: the page may be hosted anywhere (gateway.js names the gateway),
// or served by the gateway itself (empty: same address as the page).
const GW = String(window.MXPYRD_GATEWAY || '').trim().replace(/\/+$/, '');
const httpBase = GW ? GW + '/' : '';
function wsURL() {
  if (GW) return GW.replace(/^http/i, 'ws') + '/ws';
  const proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  return proto + '//' + location.host + location.pathname.replace(/[^/]*$/, '') + 'ws';
}

// ---------- recent connections (this browser only, no passwords) ----------

function recentList() {
  try { const v = JSON.parse(store.get('recent', '[]')); return Array.isArray(v) ? v : []; } catch { return []; }
}
function saveRecent(list) { store.set('recent', JSON.stringify(list.slice(0, 12))); }
function sameRecent(r, peer, server) { return r.peer === peer && (r.server || '') === (server || ''); }
function addRecent(peer, pw, token, server, skey) {
  const list = recentList().filter(r => !sameRecent(r, peer, server));
  const e = { peer, t: Date.now() };
  if (pw) e.pw = pw;
  if (token) e.token = token;
  if (server) { e.server = server; if (skey) e.skey = skey; }
  list.unshift(e);
  saveRecent(list);
}
function ago(t) {
  const d = (Date.now() - t) / 1000;
  if (d < 60) return '刚刚';
  if (d < 3600) return Math.floor(d / 60) + ' 分钟前';
  if (d < 86400) return Math.floor(d / 3600) + ' 小时前';
  if (d < 86400 * 30) return Math.floor(d / 86400) + ' 天前';
  const x = new Date(t); return `${x.getFullYear()}-${String(x.getMonth() + 1).padStart(2, '0')}-${String(x.getDate()).padStart(2, '0')}`;
}
function renderRecent() {
  const list = recentList();
  $('recent').hidden = list.length === 0;
  const box = $('recentList');
  box.innerHTML = '';
  for (const r of list) {
    const row = document.createElement('div');
    row.className = 'rc';
    row.title = '填入 ' + r.peer + (r.server ? '（' + r.server + '）' : '');
    const b = document.createElement('b'); b.textContent = r.peer;
    const sm = document.createElement('small'); sm.textContent = ago(r.t || 0);
    const x = document.createElement('button'); x.type = 'button'; x.textContent = '×'; x.title = '删除';
    x.addEventListener('click', ev => {
      ev.stopPropagation();
      saveRecent(recentList().filter(i => !sameRecent(i, r.peer, r.server)));
      renderRecent();
    });
    if (r.server && cfg.userServer) { const k = document.createElement('small'); k.textContent = r.server; k.className = 'rk'; row.append(k); }
    if (r.pw) { const k = document.createElement('small'); k.textContent = '已存密码'; k.className = 'rk'; row.append(k); }
    row.addEventListener('click', () => {
      $('peer').value = r.peer;
      $('pw').value = r.pw || '';
      if (r.token) $('token').value = r.token;
      if (cfg.userServer) { $('server').value = r.server || ''; $('skey').value = r.skey || ''; }
      if (r.pw) connect(); else $('pw').focus();
    });
    row.prepend(b);
    row.append(sm, x);
    box.appendChild(row);
  }
}

function streamNow(s) {
  s.send(Msg.Quality, new Uint8Array([+$('quality').value]));
  s.send(Msg.StreamSettings, streamSettings(+$('quality').value, +$('fps').value, +$('kbps').value));
}
let sess = null;

// ---------- connect form ----------

function isIP(s) { return /^\d{1,3}(\.\d{1,3}){3}(:\d+)?$/.test(s) || (s.includes(':') && /^\[?[0-9a-fA-F:.]+\]?(:\d+)?$/.test(s)); }

function showForm(msg, isErr) {
  $('view').hidden = true;
  $('connect').hidden = false;
  document.body.classList.remove('live');
  setMsg(msg || '', isErr);
  $('go').disabled = false;
}

function setMsg(t, isErr) {
  $('msg').textContent = t;
  $('msg').className = isErr ? 'msg err' : 'msg';
}

function eye(btn, input) {
  btn.addEventListener('click', () => {
    const show = input.type === 'password';
    input.type = show ? 'text' : 'password';
    btn.classList.toggle('on', show);
    btn.title = show ? '隐藏' : '显示';
  });
}

async function init() {
  try { cfg = await (await fetch(httpBase + 'config.json', { cache: 'no-store' })).json(); } catch {
    if (GW) setMsg('连不上网关 ' + GW + '（地址、证书或 allow_origins）', true);
  }
  $('certLink').href = httpBase + 'cert.pem';
  $('ver').textContent = cfg.version ? 'v' + cfg.version : '';
  $('peer').placeholder = cfg.allowLAN ? '对方 ID 或局域网 IP' : '对方 ID';
  $('tokenRow').hidden = cfg.hasToken && !store.get('token', '');
  $('tokenHint').textContent = cfg.hasToken ? '留空则用服务器默认配对凭据' : '与被控端「设置 → 网络」一致';
  $('advToggle').hidden = !cfg.hasToken;
  $('serverRow').hidden = !cfg.userServer;
  $('server').placeholder = cfg.hasServer ? '留空用本网关默认的服务器' : '例如 rd.example.com:9528';
  $('server').value = store.get('server', '');
  $('skey').value = store.get('skey', '');
  $('peer').value = store.get('peer', '');
  $('token').value = store.get('token', '');
  $('remember').checked = store.get('remember', '1') === '1';
  $('quality').value = store.get('quality', '1');
  $('fps').value = store.get('fps', '60');
  $('kbps').value = store.get('kbps', '0');
  for (const id of ['quality', 'fps', 'kbps']) {
    $(id).addEventListener('change', () => store.set(id, $(id).value));
  }
  document.querySelectorAll('select').forEach(enhance);
  renderRecent();
  eye($('pwEye'), $('pw'));
  eye($('tokenEye'), $('token'));
  eye($('skeyEye'), $('skey'));
  $('advToggle').addEventListener('click', () => { $('tokenRow').hidden = !$('tokenRow').hidden; });
  $('form').addEventListener('submit', ev => { ev.preventDefault(); connect(); });
  if (!window.isSecureContext) {
    setMsg('当前不是 HTTPS 页面，浏览器不允许加密和硬件解码，请用 https:// 打开。', true);
  }
  // #id=…&pw=…&token=…&auto=1 (testing and shortcuts)
  const h = new URLSearchParams(location.hash.slice(1));
  if (h.get('id') || h.get('addr')) $('peer').value = h.get('id') || h.get('addr');
  if (h.get('pw')) $('pw').value = h.get('pw');
  if (h.get('token')) $('token').value = h.get('token');
  if (h.get('server')) $('server').value = h.get('server');
  if (h.get('auto')) { history.replaceState(null, '', location.pathname); connect(); }
}

async function connect() {
  const peer = $('peer').value.trim();
  const pw = $('pw').value;
  const token = $('token').value.trim();
  if (!peer) { setMsg('请填写对方 ID', true); return; }
  if (!pw) { setMsg('请填写对方密码', true); return; }
  const server = cfg.userServer ? $('server').value.trim() : '';
  const skey = cfg.userServer ? $('skey').value.trim() : '';
  if (cfg.userServer && !cfg.hasServer && !server && !isIP(peer)) { setMsg('请填写中继服务器', true); return; }
  store.set('peer', peer);
  store.set('token', token);
  if (server && !token && !isIP(peer)) { $('tokenRow').hidden = false; setMsg('用自己的中继服务器时，请填写配对凭据', true); return; }
  if (cfg.userServer) { store.set('server', server); store.set('skey', $('remember').checked ? skey : ''); }
  $('go').disabled = true;
  setMsg('正在连接…');
  const audio = new RemoteAudio(); // inside the click, so it may play
  const s = new Session(wsURL());
  s.onStage = t => setMsg(t);
  const target = isIP(peer) ? { addr: peer } : { id: peer.replace(/\s+/g, ''), token };
  if (server && !target.addr) { target.server = server; target.key = skey; }
  try {
    const via = await s.open(target);
    setMsg('已找到对方，正在验证密码…');
    await s.handshake(pw, { name: '浏览器' }, () => setMsg('等待对方接受连接…（30 秒内）'));
    $('pw').value = '';
    store.set('remember', $('remember').checked ? '1' : '0');
    addRecent(peer, $('remember').checked ? pw : '', token, target.server || '', $('remember').checked ? skey : '');
    renderRecent();
    startView(s, via, audio);
  } catch (e) {
    audio.close();
    s.close();
    showForm(e.message || String(e), true);
  }
}

// ---------- remote view ----------

const SHAPES = ['default', 'wait', 'pointer', 'crosshair', 'text', 'none'];

function startView(s, via, audio) {
  sess = s;
  $('connect').hidden = true;
  $('view').hidden = false;
  document.body.classList.add('live');
  const canvas = $('screen');
  const ctx = canvas.getContext('2d', { alpha: false, desynchronized: true });
  let cw = 0, ch = 0;
  let screenInfo = null;
  let lastRecv = Date.now();
  let rtt = -1, frames = 0, bytes = 0, fps = 0, kbps = 0;
  let codecLabel = '…';
  let framesRecv = 0, acked = 0;
  let decoder = null, decCodec = '', waitKey = true, ts = 0, lastKeyReq = 0;
  let vw = 0, vh = 0;
  let lastRemoteClip = '', lastSentClip = '';
  const pressed = new Map();

  // ---- sound ----
  let soundOn = store.get('sound', '1') === '1' && audio.supported();
  let audioState = -1, audioHint = false;
  // Browsers only start sound after a click or key on the page: resume on
  // any input in the view.
  const wake = () => { if (audio.resume()) { audioHint = false; sndLabel(); } };
  window.addEventListener('pointerdown', wake, true);
  window.addEventListener('keydown', wake, true);
  const sndBtn = $('snd');
  const sndLabel = () => {
    if (!audio.supported()) { sndBtn.textContent = '声音：不支持'; sndBtn.disabled = true; return; }
    sndBtn.disabled = false;
    let t = soundOn ? '声音：开' : '声音：关';
    if (soundOn && audioState === 5) t = '声音：正在打开';
    if (soundOn && audio.blocked()) t = '声音：点画面开启';
    if (soundOn && audioState === 2) t = '声音：对方禁止';
    if (soundOn && audioState === 3) t = '声音：对方无设备';
    if (soundOn && audioState === 4) t = '声音：对方不支持';
    sndBtn.textContent = t;
  };
  const sendSound = () => s.send(Msg.AudioReq, new Uint8Array([1, soundOn ? 1 : 0]));
  const onAudioState = st => {
    const was = audioState;
    audioState = st;
    sndLabel();
    if (st !== was && soundOn) {
      if (st === 2) toast('对方不允许传输声音');
      else if (st === 3) toast('对方电脑没有播放设备，或 Windows 音频服务没开');
      else if (st === 4) toast('对方版本不支持声音');
    }
  };
  sndBtn.onclick = () => {
    if (!audio.supported()) return;
    soundOn = !soundOn;
    store.set('sound', soundOn ? '1' : '0');
    audio.setMuted(!soundOn);
    sendSound();
    sndLabel();
  };
  sndLabel();

  let lockNote = null;
  const STATE_TEXT = {
    1: '对方已锁屏（或正在显示 UAC 安全桌面）：被控端没有以系统服务运行，看不到锁屏界面。请在被控端开启临时系统服务或安装系统服务；解锁后画面自动恢复',
    2: '对方显示器已关闭，正在尝试唤醒…',
    3: '对方抓屏失败，正在重试…',
  };
  const showScreenState = st => {
    if (!STATE_TEXT[st]) { if (lockNote) { lockNote.remove(); lockNote = null; } return; }
    if (!lockNote) {
      lockNote = document.createElement('div');
      lockNote.id = 'stateNote';
      canvas.parentNode.appendChild(lockNote);
    }
    lockNote.textContent = STATE_TEXT[st];
  };

  const resize = (w, h) => {
    if (w !== cw || h !== ch) { canvas.width = cw = w; canvas.height = ch = h; }
  };
  const ack = () => {
    const n = framesRecv - (decoder && decoder.state === 'configured' ? decoder.decodeQueueSize : 0);
    if (n > acked) { acked = n; s.send(Msg.FrameAck, u32(n)); }
  };
  const requestKey = () => {
    const now = Date.now();
    if (now - lastKeyReq < 500) return;
    lastKeyReq = now;
    s.send(Msg.RequestKey);
  };
  const newDecoder = () => new VideoDecoder({
    output: f => {
      resize(vw, vh);
      ctx.drawImage(f, 0, 0, vw, vh, 0, 0, vw, vh);
      f.close();
      frames++;
      ack();
    },
    error: e => {
      console.warn('decoder', e);
      decoder = null; decCodec = ''; waitKey = true;
      requestKey();
    },
  });

  async function onVideo(p) {
    framesRecv++;
    bytes += p.length;
    const v = parseVideo(p);
    if (v.codec !== Codec.H264) { ack(); return; }
    if (v.key) {
      const c = avcCodecString(v.data);
      if (!decoder || decCodec !== c || v.width !== vw || v.height !== vh) {
        try {
          if (!decoder) decoder = newDecoder(); else decoder.reset();
          decoder.configure({ codec: c, optimizeForLatency: true, codedWidth: v.width, codedHeight: v.height });
          decCodec = c;
        } catch (e) {
          console.warn('configure', e);
          decoder = null;
          ack();
          return;
        }
      }
      vw = v.width; vh = v.height;
      waitKey = false;
    }
    if (waitKey || !decoder) { requestKey(); ack(); return; }
    try {
      decoder.decode(new EncodedVideoChunk({ type: v.key ? 'key' : 'delta', timestamp: (ts++) * 1000, data: v.data }));
    } catch (e) {
      waitKey = true; requestKey();
    }
    ack();
  }

  async function onFrame(p) {
    if (codecLabel === '…') codecLabel = 'JPEG';
    framesRecv++;
    bytes += p.length;
    const f = parseFrame(p);
    resize(f.width, f.height);
    try {
      if (f.mode === 1) {
        const bmp = await createImageBitmap(new Blob([f.jpeg], { type: 'image/jpeg' }));
        ctx.drawImage(bmp, 0, 0); bmp.close();
      } else {
        const bmps = await Promise.all(f.tiles.map(t => createImageBitmap(new Blob([t.jpeg], { type: 'image/jpeg' }))));
        f.tiles.forEach((t, i) => { ctx.drawImage(bmps[i], t.x, t.y); bmps[i].close(); });
      }
      frames++;
    } catch (e) { requestKey(); }
    ack();
  }

  s.onMessage = async (type, p) => {
    lastRecv = Date.now();
    switch (type) {
      case Msg.Video: await onVideo(p); break;
      case Msg.Frame: await onFrame(p); break;
      case Msg.ScreenInfo: screenInfo = parseScreenInfo(p); buildMonitors(screenInfo); break;
      case Msg.Pong: rtt = pongRTT(p); break;
      case Msg.Notice: toast(text(p)); break;
      case Msg.ScreenState: showScreenState(p[0] || 0); break;
      case Msg.Audio: if (soundOn) { audio.push(p); if (audio.blocked() && !audioHint) { audioHint = true; sndLabel(); toast('浏览器暂停了声音，点一下画面即可播放'); } } break;
      case Msg.AudioState: onAudioState(p[0] || 0); break;
      case Msg.CodecInfo: {
        const ci = parseCodecInfo(p);
        codecLabel = ci.codec === Codec.JPEG ? 'JPEG' : (['', 'H.264', 'H.265', 'AV1'][ci.codec] || '?') + (ci.hw ? '（硬编）' : '');
        if (ci.codec === Codec.JPEG && decoder) { try { decoder.close(); } catch {} decoder = null; }
        break;
      }
      case Msg.Clipboard: {
        const t = text(p);
        lastRemoteClip = t;
        if (navigator.clipboard && document.hasFocus()) navigator.clipboard.writeText(t).catch(() => {});
        break;
      }
      case Msg.Cursor: {
        const c = parseCursor(p);
        canvas.style.cursor = SHAPES[c.shape] || 'default';
        break;
      }
    }
  };

  // Announce what this browser can decode, our screen size and quality.
  (async () => {
    let caps = 0;
    if ('VideoDecoder' in window) {
      try {
        const r = await VideoDecoder.isConfigSupported({ codec: 'avc1.640033', codedWidth: 1920, codedHeight: 1080 });
        if (r.supported) caps |= CodecCap.H264;
      } catch {}
    }
    if (caps) s.send(Msg.CodecCaps, new Uint8Array([caps, Codec.H264]));
    else codecLabel = 'JPEG（浏览器不支持 H.264 硬解）';
    s.send(Msg.ViewerScreen, viewerScreen(Math.round(screen.width * devicePixelRatio), Math.round(screen.height * devicePixelRatio)));
    streamNow(s);
    if (audio.supported()) s.send(Msg.AudioReq, new Uint8Array([1, soundOn ? 1 : 0]));
    s.send(Msg.Ping, ping());
  })();
  s.run();

  // ---- input ----
  const norm = ev => {
    const r = canvas.getBoundingClientRect();
    if (!cw || !ch) return [0, 0];
    const sc = Math.min(r.width / cw, r.height / ch);
    const dw = cw * sc, dh = ch * sc;
    const x = (ev.clientX - r.left - (r.width - dw) / 2) / dw;
    const y = (ev.clientY - r.top - (r.height - dh) / 2) / dh;
    const cl = v => Math.max(0, Math.min(65535, Math.round(v * 65535)));
    return [cl(x), cl(y)];
  };
  const BTN = { 0: 0, 1: 2, 2: 1 };
  let lastMove = 0, moveTimer = 0, pendingMove = null;
  const flushMove = () => { moveTimer = 0; if (pendingMove) { s.send(Msg.Mouse, mouse(0, 0, ...pendingMove)); pendingMove = null; lastMove = performance.now(); } };
  const onMove = ev => {
    pendingMove = norm(ev);
    const wait = 8 - (performance.now() - lastMove);
    if (wait <= 0) flushMove(); else if (!moveTimer) moveTimer = setTimeout(flushMove, wait);
  };
  const onDown = ev => {
    if (!(ev.button in BTN)) return;
    ev.preventDefault();
    canvas.focus();
    try { canvas.setPointerCapture(ev.pointerId); } catch {}
    flushMove();
    s.send(Msg.Mouse, mouse(1, BTN[ev.button], ...norm(ev)));
  };
  const onUp = ev => {
    if (!(ev.button in BTN)) return;
    ev.preventDefault();
    flushMove();
    s.send(Msg.Mouse, mouse(2, BTN[ev.button], ...norm(ev)));
  };
  let wheelAcc = 0;
  const onWheel = ev => {
    ev.preventDefault();
    const px = ev.deltaMode === 1 ? ev.deltaY * 40 : ev.deltaMode === 2 ? ev.deltaY * 800 : ev.deltaY;
    wheelAcc += -px * 1.2;
    const steps = Math.trunc(wheelAcc / 120);
    if (steps) { wheelAcc -= steps * 120; s.send(Msg.Mouse, mouse(3, 0, 0, 0, steps * 120)); }
  };
  canvas.addEventListener('pointermove', onMove);
  canvas.addEventListener('pointerdown', onDown);
  canvas.addEventListener('pointerup', onUp);
  canvas.addEventListener('wheel', onWheel, { passive: false });
  canvas.addEventListener('contextmenu', ev => ev.preventDefault());

  const inUI = ev => ev.target && ev.target.closest && ev.target.closest('#bar');
  const onKey = down => ev => {
    if (inUI(ev) || ev.isComposing) return;
    const k = lookup(ev.code);
    if (!k) return;
    ev.preventDefault();
    if (down) pressed.set(ev.code, k); else pressed.delete(ev.code);
    s.send(Msg.Key, key(down, k[2], k[0], k[1]));
  };
  const kd = onKey(true), ku = onKey(false);
  const releaseAll = () => {
    for (const k of pressed.values()) s.send(Msg.Key, key(false, k[2], k[0], k[1]));
    pressed.clear();
  };
  const sendClip = async force => {
    if (!navigator.clipboard || !navigator.clipboard.readText) { if (force) toast('浏览器不允许读取剪贴板'); return; }
    try {
      const t = await navigator.clipboard.readText();
      if (t && (force || (t !== lastSentClip && t !== lastRemoteClip))) {
        lastSentClip = t;
        s.send(Msg.Clipboard, utf8(t));
        if (force) toast('已发送剪贴板到对方');
      }
    } catch { if (force) toast('浏览器没有允许读取剪贴板'); }
  };
  const onFocus = () => sendClip(false);
  window.addEventListener('keydown', kd, true);
  window.addEventListener('keyup', ku, true);
  window.addEventListener('blur', releaseAll);
  window.addEventListener('focus', onFocus);

  // ---- toolbar ----
  for (const [bar, form] of [['quality2', 'quality'], ['fps2', 'fps'], ['kbps2', 'kbps']]) {
    $(bar).value = $(form).value;
    refresh($(bar));
    $(bar).onchange = () => {
      $(form).value = $(bar).value;
      refresh($(form));
      store.set(form, $(bar).value);
      streamNow(s);
    };
  }
  $('cad').onclick = () => s.send(Msg.SAS);
  $('clip').onclick = () => sendClip(true);
  $('full').onclick = async () => {
    if (document.fullscreenElement) { await document.exitFullscreen(); return; }
    try {
      await document.documentElement.requestFullscreen();
      if (navigator.keyboard && navigator.keyboard.lock) await navigator.keyboard.lock();
    } catch {}
  };
  $('bye').onclick = () => s.close('已断开');
  function buildMonitors(info) {
    const sel = $('mon');
    sel.innerHTML = '';
    sel.hidden = info.monitors.length < 2;
    const all = document.createElement('option'); all.value = '-1'; all.textContent = '全部屏幕'; sel.appendChild(all);
    info.monitors.forEach((m, i) => {
      const o = document.createElement('option'); o.value = String(i);
      o.textContent = `屏幕 ${i + 1}${m.primary ? '（主）' : ''} ${m.width}×${m.height}`;
      sel.appendChild(o);
    });
  }
  $('mon').onchange = () => s.send(Msg.SelectMonitor, new Uint8Array([(+$('mon').value) & 0xff]));

  const tick = setInterval(() => {
    fps = frames; frames = 0;
    kbps = Math.round(bytes * 8 / 1000); bytes = 0;
    $('stat').textContent = `${codecLabel} · ${cw}×${ch} · ${fps} 帧/秒 · ${kbps} kbps · 延迟 ${rtt < 0 ? '…' : rtt + ' ms'} · ${via}`;
    if (audio.stats) {
      const a = audio.stats;
      const ctxState = audio.ctx ? audio.ctx.state : '无';
      $('stat').title = `声音：对方状态 ${audioState}，收到 ${a.pkts} 包，解码 ${a.frames} 帧，错误 ${a.errs}${a.last ? '（' + a.last + '）' : ''}，播放 ${a.played} 段，丢 ${a.dropped}，播放错误 ${a.perrs}${a.plast ? '（' + a.plast + '）' : ''}，音量峰值 ${a.peak.toFixed(3)}，静音 ${audio.gain && audio.gain.gain.value === 0 ? '是' : '否'}，播放器 ${ctxState}`;
    }
    if (Date.now() - lastRecv > 15000) s.close('连接超时');
  }, 1000);
  // Keepalive: the host drops a viewer it has not heard from for 30 s. A
  // page timer is throttled to once a minute when the tab is in the
  // background or the window is minimised, so the 2 s beat runs in a worker,
  // whose timers the browser does not throttle that way.
  const beat = () => { s.send(Msg.Ping, ping()); ack(); };
  let pinger = 0, worker = null;
  try {
    const src = 'setInterval(function(){postMessage(0)},2000)';
    worker = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
    worker.onmessage = beat;
  } catch {
    worker = null;
    pinger = setInterval(beat, 2000);
  }

  s.onClose = reason => {
    clearInterval(tick); clearInterval(pinger);
    if (worker) { worker.terminate(); worker = null; }
    audio.close();
    window.removeEventListener('pointerdown', wake, true);
    window.removeEventListener('keydown', wake, true);
    if (lockNote) { lockNote.remove(); lockNote = null; }
    window.removeEventListener('keydown', kd, true);
    window.removeEventListener('keyup', ku, true);
    window.removeEventListener('blur', releaseAll);
    window.removeEventListener('focus', onFocus);
    if (decoder) { try { decoder.close(); } catch {} }
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    sess = null;
    const fresh = canvas.cloneNode(false); canvas.replaceWith(fresh);
    showForm(reason === '已断开' ? '' : '连接已断开' + (reason ? '：' + reason : ''), reason !== '已断开');
  };
  canvas.focus();
  toast('已连接 · ' + via);
}

let toastTimer = 0;
function toast(t) {
  const el = $('toast');
  el.textContent = t;
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.hidden = true; }, 3500);
}

// Closing or reloading the tab: tell the host right away (pre-sealed
// MsgDisconnect), otherwise it keeps the session until its timeout.
const leave = () => { if (sess) sess.closeNow(); };
window.addEventListener('pagehide', leave);
window.addEventListener('beforeunload', leave);
init();
