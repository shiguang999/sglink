// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink Web client (9589): pure static, no build step, no external resources.
//
// What this page does
// -------------------
// 1. Registers the browser as a device on the 9585 signaling WebSocket
//    (`{"type":"register","device_id":...}`; no account needed).
// 2. Optionally logs in against the 9585 account/device API (Bearer token, kept
//    only in memory) to list the user's devices.
// 3. Connects to a peer by device id using the same protocol as sglink-flow:
//      * offerer = the side whose device_id sorts first (plain string order);
//      * non-trickle SDP (candidates are embedded in the SDP; no trickle);
//      * `rtc_offer` / `rtc_answer` are carried inside
//        `signal.data` via `{"type":"signal","to":...,"data":{...}}`;
//      * L2 (P2P) payloads are exactly `{type, sdp}` (no `level`);
//      * L4 (TURN relay) payloads add `"level":"turn"` and use
//        `iceTransportPolicy: "relay"` + temporary credentials from
//        `POST /api/turn-credentials`;
//      * the DataChannel label is `sglink`.
// 4. Shows text / binary DataChannel frames and sends text (and an 8-byte
//    binary sample) over the open DataChannel.
//
// Browser WebRTC has no L1 (9587) or L3 (self-hosted TCP relay). The page
// therefore only runs the shared ICE attempt (host + srflx candidates = L1/L2)
// and then, if that fails and the server enabled TURN, the L4 relay attempt.

(() => {
  'use strict';

  // -------------------------------------------------------------------------
  // Constants
  // -------------------------------------------------------------------------

  const API_PORT = 9585;
  const STUN_PORT = 9585;
  // 32 characters, no I, O, 0, 1 -> 9 chars = 32^9 possibilities; `& 31` is unbiased.
  const ID_ALPHABET = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';
  const ID_LENGTH = 9;
  const STORAGE_KEY = 'sglink.web-v7.device-id';

  const REQUEST_TIMEOUT_MS = 8000;
  const SIGNAL_WAIT_TIMEOUT_MS = 15000;
  const GATHER_TIMEOUT_MS = 3000;
  const DC_OPEN_TIMEOUT_MS = 15000;
  const TURN_CREDS_TIMEOUT_MS = 8000;
  const PENDING_OFFER_TTL_MS = 60000;
  const PENDING_OFFER_LIMIT = 8;
  const LOG_LIMIT = 300;
  const BINARY_SAMPLE = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];

  const LOG_LABELS = {
    system: '系统',
    out: '发出',
    in: '收到',
    'out-binary': '发出 · 二进制',
    'in-binary': '收到 · 二进制',
    error: '错误',
    warn: '提示',
  };

  // -------------------------------------------------------------------------
  // DOM handles (the script is deferred, so the DOM is parsed before this runs)
  // -------------------------------------------------------------------------

  const $ = (id) => document.getElementById(id);

  const els = {
    sideSignalDot: $('side-signal-dot'),
    sideSignalText: $('side-signal-text'),
    sideDeviceId: $('side-device-id'),
    endpointApi: $('endpoint-api'),
    endpointWs: $('endpoint-ws'),
    sigEndpoint: $('sig-endpoint'),

    pillSignal: $('pill-signal'),
    pillSignalText: $('pill-signal-text'),
    pillConn: $('pill-conn'),
    pillConnText: $('pill-conn-text'),
    pillDc: $('pill-dc'),
    pillDcText: $('pill-dc-text'),

    deviceId: $('device-id'),
    btnApplyId: $('btn-apply-id'),
    btnNewId: $('btn-new-id'),
    identityStatus: $('identity-status'),

    authGuest: $('auth-guest'),
    authUser: $('auth-user'),
    tabLogin: $('tab-login'),
    tabRegister: $('tab-register'),
    loginForm: $('login-form'),
    registerForm: $('register-form'),
    loginIdentifier: $('login-identifier'),
    loginPassword: $('login-password'),
    btnLogin: $('btn-login'),
    registerEmail: $('register-email'),
    registerUsername: $('register-username'),
    registerPassword: $('register-password'),
    btnRegister: $('btn-register'),
    authStatus: $('auth-status'),
    accountNote: $('account-note'),
    accountAvatar: $('account-avatar'),
    accountName: $('account-name'),
    accountEmail: $('account-email'),
    btnRegisterDevice: $('btn-register-device'),
    btnRefreshDevices: $('btn-refresh-devices'),
    btnLogout: $('btn-logout'),
    devicesStatus: $('devices-status'),
    deviceList: $('device-list'),

    peerId: $('peer-id'),
    btnConnect: $('btn-connect'),
    btnDisconnect: $('btn-disconnect'),
    roleHint: $('role-hint'),
    connPanel: $('conn-panel'),
    connStatus: $('conn-status'),
    connSub: $('conn-sub'),
    factRole: $('fact-role'),
    factLevel: $('fact-level'),
    factIce: $('fact-ice'),
    factDc: $('fact-dc'),

    btnClearLog: $('btn-clear-log'),
    messageLog: $('message-log'),
    messageInput: $('message-input'),
    btnSend: $('btn-send'),
    btnSendBinary: $('btn-send-binary'),
    composerHint: $('composer-hint'),
  };

  // -------------------------------------------------------------------------
  // State
  // -------------------------------------------------------------------------

  const state = {
    ownId: '',
    apiBase: '',
    wsUrl: '',
    stunUrl: '',
    apiHost: '',

    // Signaling socket + in-flight request FIFO + bridge to the RTC engine.
    ws: null,
    wsReady: null,
    wsRegisteredId: null,
    wsBusy: false,
    wsManualClose: false,
    pendingReplies: [],
    rtcInbox: [],
    rtcWaiters: [],

    // Connection UI / engine.
    connecting: false,
    connectingTarget: null,
    activeAttempt: null,
    runToken: 0,
    phase: '',
    connError: '',
    connNote: '',
    identityError: '',

    // Account (token stays in memory only) + device list.
    auth: {
      token: null,
      user: null,
      devices: [],
      busy: false,
    },
  };

  // Offers received while completely idle are held briefly so the user can
  // answer them by clicking "连接 <from>". They are never auto-accepted.
  // Map<from, {from, kind, level, sdp, receivedAt}>
  const pendingOffers = new Map();

  // -------------------------------------------------------------------------
  // Small utilities
  // -------------------------------------------------------------------------

  function describeError(error) {
    if (!error) return '未知错误';
    if (typeof error === 'string') return error;
    if (error.message) return String(error.message);
    return String(error);
  }

  function cancelledError(message) {
    const error = new Error(message || '已取消');
    error.name = 'SgLinkCancelled';
    return error;
  }

  function isCancelled(error) {
    return Boolean(error && error.name === 'SgLinkCancelled');
  }

  function clearChildren(node) {
    while (node.firstChild) node.removeChild(node.firstChild);
  }

  function hostForUrl(host) {
    if (!host) return '127.0.0.1';
    if (host.startsWith('[')) return host;
    if (host.includes(':')) return '[' + host + ']';
    return host;
  }

  function normalizeDeviceId(raw) {
    return String(raw == null ? '' : raw).trim();
  }

  function validateDeviceId(id) {
    if (!id) return '设备 ID 不能为空。';
    if (new TextEncoder().encode(id).length > 128) return '设备 ID 最多 128 字节。';
    if (/[\s\u0000-\u001f\u007f-\u009f]/u.test(id)) return '设备 ID 不能包含空白或控制字符。';
    return '';
  }

  function generateDeviceId() {
    const bytes = new Uint8Array(ID_LENGTH);
    crypto.getRandomValues(bytes);
    let id = '';
    for (let i = 0; i < ID_LENGTH; i += 1) id += ID_ALPHABET[bytes[i] & 31];
    return id;
  }

  function persistDeviceId(id) {
    try {
      localStorage.setItem(STORAGE_KEY, id);
    } catch (_) {
      // localStorage can be unavailable (private mode / file://): memory only.
    }
  }

  function loadOrCreateDeviceId() {
    try {
      const stored = localStorage.getItem(STORAGE_KEY);
      if (stored && !validateDeviceId(stored)) return stored;
    } catch (_) {
      // ignore
    }
    const fresh = generateDeviceId();
    persistDeviceId(fresh);
    return fresh;
  }

  function levelLabel(level) {
    return level === 'turn' ? 'L4 TURN 中继' : 'L2 P2P 直连';
  }

  function formatClock() {
    const now = new Date();
    const pad = (value) => String(value).padStart(2, '0');
    return `${pad(now.getHours())}:${pad(now.getMinutes())}:${pad(now.getSeconds())}`;
  }

  function formatTimestamp(seconds) {
    if (!seconds) return '—';
    const date = new Date(seconds * 1000);
    if (Number.isNaN(date.getTime())) return '—';
    try {
      return date.toLocaleString('zh-CN', { hour12: false });
    } catch (_) {
      return date.toLocaleString();
    }
  }

  function hexPreview(bytes, maxBytes) {
    const limit = maxBytes || 64;
    const shown = bytes.length > limit ? bytes.subarray(0, limit) : bytes;
    let out = '';
    for (let i = 0; i < shown.length; i += 1) {
      out += (i ? ' ' : '') + shown[i].toString(16).padStart(2, '0');
    }
    if (bytes.length > limit) out += ` …（共 ${bytes.length} 字节）`;
    return out;
  }

  function bytesSummary(bytes) {
    return `[${bytes.length} 字节] ${hexPreview(bytes)}`;
  }

  function withTimeout(promise, ms, message) {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(message)), ms);
      promise.then(
        (value) => {
          clearTimeout(timer);
          resolve(value);
        },
        (error) => {
          clearTimeout(timer);
          reject(error);
        },
      );
    });
  }

  // -------------------------------------------------------------------------
  // Endpoint derivation: same host, 9585 by default; `?server=host:port` override
  // -------------------------------------------------------------------------

  function detectEndpoints() {
    const params = new URLSearchParams(window.location.search);
    const override = (params.get('server') || '').trim();
    let host = window.location.hostname || '127.0.0.1';
    let port = API_PORT;
    let secure = window.location.protocol === 'https:';

    if (override) {
      try {
        const candidate = /^[a-z][a-z0-9+.-]*:\/\//i.test(override) ? override : `http://${override}`;
        const parsed = new URL(candidate);
        if (parsed.hostname) host = parsed.hostname;
        if (parsed.port) {
          port = Number(parsed.port);
        } else if (parsed.protocol === 'https:' || parsed.protocol === 'wss:') {
          port = 443;
        } else if (parsed.protocol === 'http:' || parsed.protocol === 'ws:') {
          port = 80;
        }
        secure = parsed.protocol === 'https:' || parsed.protocol === 'wss:';
      } catch (_) {
        // Malformed override: ignore it and fall back to the default derivation.
      }
    }

    const hostPart = hostForUrl(host);
    state.apiHost = hostPart;
    state.apiBase = `${secure ? 'https' : 'http'}://${hostPart}:${port}`;
    state.wsUrl = `${secure ? 'wss' : 'ws'}://${hostPart}:${port}/ws`;
    state.stunUrl = `stun:${hostPart}:${STUN_PORT}`;
  }

  /** Turn URLs from the server may omit the host (default `turn:9585?...`, the TURN control port). */
  function resolveTurnUrl(raw, host) {
    const value = String(raw == null ? '' : raw).trim();
    if (!value) return '';
    const match = /^(turns?):(\/\/)?(.*)$/i.exec(value);
    if (!match) return value;
    const scheme = match[1].toLowerCase();
    const rest = match[3];
    const queryIndex = rest.indexOf('?');
    const authority = queryIndex >= 0 ? rest.slice(0, queryIndex) : rest;
    const query = queryIndex >= 0 ? rest.slice(queryIndex) : '';
    if (!authority) return `${scheme}:${hostForUrl(host)}:9585${query}`;
    if (/^:?\d+$/.test(authority)) {
      const port = authority.replace(/^:/, '');
      return `${scheme}:${hostForUrl(host)}:${port}${query}`;
    }
    return value;
  }

  // -------------------------------------------------------------------------
  // Message log
  // -------------------------------------------------------------------------

  function addLog(kind, text) {
    const log = els.messageLog;
    if (!log) return;
    const entry = document.createElement('div');
    entry.className = `log-entry log-${kind}`;

    const meta = document.createElement('div');
    meta.className = 'log-meta';
    const tag = document.createElement('span');
    tag.className = 'log-tag';
    tag.textContent = LOG_LABELS[kind] || String(kind);
    const time = document.createElement('time');
    time.className = 'log-time';
    time.textContent = formatClock();
    meta.appendChild(tag);
    meta.appendChild(time);

    const body = document.createElement('div');
    body.className = 'log-body';
    body.textContent = text == null ? '' : String(text);

    entry.appendChild(meta);
    entry.appendChild(body);
    log.appendChild(entry);
    while (log.children.length > LOG_LIMIT) log.removeChild(log.firstElementChild);
    log.scrollTop = log.scrollHeight;
  }

  function clearLog() {
    clearChildren(els.messageLog);
  }

  // -------------------------------------------------------------------------
  // Identity / signaling UI
  // -------------------------------------------------------------------------

  function setAuthStatus(text, kind) {
    els.authStatus.textContent = text;
    els.authStatus.dataset.kind = kind || '';
  }

  function setDevicesStatus(text, kind) {
    els.devicesStatus.textContent = text;
    els.devicesStatus.dataset.kind = kind || '';
  }

  function renderIdentity() {
    els.sideDeviceId.textContent = state.ownId || '—';
    els.sigEndpoint.textContent = state.wsUrl || '—';
    els.endpointApi.textContent = state.apiBase || '—';
    els.endpointWs.textContent = state.wsUrl || '—';

    const socket = state.ws;
    const open = Boolean(socket && socket.readyState === WebSocket.OPEN);
    const connecting = Boolean(socket && socket.readyState === WebSocket.CONNECTING);
    let text;
    let kind = '';
    let sideText;
    let pillText;
    let pillClass = 'pill';
    let dotClass = 'dot';

    if (open && state.wsRegisteredId === state.ownId) {
      text = `已上线：信令已注册为 ${state.ownId}（同一个 ID 的并发连接都会收到信令）。`;
      kind = 'ok';
      sideText = `信令已连接 · ${state.ownId}`;
      pillText = '信令已连接';
      pillClass = 'pill on';
      dotClass = 'dot on';
      if (state.identityError) {
        text = `身份设置失败：${state.identityError}（信令仍注册为 ${state.wsRegisteredId}）`;
        kind = 'error';
        pillClass = 'pill err';
        dotClass = 'dot err';
      }
    } else if (open && state.wsBusy) {
      text = `信令已连接，正在注册设备 ID ${state.ownId}…`;
      kind = 'warn';
      sideText = '信令已连接 · 正在注册…';
      pillText = '信令注册中…';
      pillClass = 'pill busy';
      dotClass = 'dot busy';
    } else if (open) {
      text = state.identityError
        ? `信令已连接，但注册失败：${state.identityError}`
        : `信令已连接，但尚未注册为 ${state.ownId}；请点击「应用并上线」。`;
      kind = state.identityError ? 'error' : 'warn';
      sideText = '信令已连接 · 未注册';
      pillText = '信令未注册';
      pillClass = state.identityError ? 'pill err' : 'pill busy';
      dotClass = state.identityError ? 'dot err' : 'dot busy';
    } else if (connecting) {
      text = `正在连接信令服务器 ${state.wsUrl}…`;
      kind = 'warn';
      sideText = '正在连接信令…';
      pillText = '信令连接中…';
      pillClass = 'pill busy';
      dotClass = 'dot busy';
    } else {
      text = '信令未连接：无法发起或接收连接。请确认 sglink-server 已启动，然后点击「应用并上线」重试。';
      if (state.identityError) {
        text = `信令未连接：${state.identityError}。请确认 sglink-server 已启动后点击「应用并上线」重试。`;
      }
      kind = 'error';
      sideText = '信令未连接';
      pillText = '信令未连接';
      pillClass = 'pill err';
      dotClass = 'dot err';
    }

    els.identityStatus.textContent = text;
    els.identityStatus.dataset.kind = kind;
    els.sideSignalText.textContent = sideText;
    els.sideSignalDot.className = dotClass;
    els.pillSignal.className = pillClass;
    els.pillSignalText.textContent = pillText;
  }

  // -------------------------------------------------------------------------
  // Signaling WebSocket client
  // -------------------------------------------------------------------------

  let registerChain = Promise.resolve();

  function openSignaling() {
    const existing = state.ws;
    if (existing && existing.readyState === WebSocket.OPEN) return Promise.resolve();
    if (existing && existing.readyState === WebSocket.CONNECTING && state.wsReady) {
      return state.wsReady;
    }

    state.wsManualClose = false;
    const socket = new WebSocket(state.wsUrl);
    state.ws = socket;
    state.wsRegisteredId = null;
    state.wsReady = new Promise((resolve, reject) => {
      let settled = false;
      socket.addEventListener(
        'open',
        () => {
          if (settled) return;
          settled = true;
          state.identityError = '';
          renderIdentity();
          resolve();
        },
        { once: true },
      );
      socket.addEventListener(
        'error',
        () => {
          if (settled) return;
          settled = true;
          renderIdentity();
          reject(new Error(`无法连接信令服务器 ${state.wsUrl}`));
        },
        { once: true },
      );
    });
    // The rejection is consumed by callers; this guard only prevents an
    // unhandled-rejection console error if nobody awaits the ready promise.
    state.wsReady.catch(() => {});

    socket.addEventListener('message', (event) => onWsMessage(event));
    socket.addEventListener('close', (event) => onWsClose(event));
    renderIdentity();
    return state.wsReady;
  }

  function onWsClose(event) {
    const socket = event.currentTarget;
    if (socket !== state.ws) return;
    state.ws = null;
    state.wsReady = null;
    state.wsRegisteredId = null;
    state.wsBusy = false;

    const pending = state.pendingReplies.splice(0);
    for (const entry of pending) {
      clearTimeout(entry.timer);
      if (!entry.timedOut) entry.reject(new Error('信令连接已断开'));
    }

    const manual = state.wsManualClose;
    if (!manual) {
      state.identityError = '信令连接已断开';
      addLog('system', '信令连接已断开');
      if (state.connecting) {
        // In-flight negotiation cannot continue without signaling: abort it.
        state.runToken += 1;
        state.connecting = false;
        state.connectingTarget = null;
        const ctx = state.activeAttempt;
        state.activeAttempt = null;
        if (ctx) {
          abortAttempt(ctx, new Error('信令连接已断开'));
          closePeer(ctx);
        }
        clearRtcState();
        state.phase = '';
        state.connError = '信令连接已断开，无法继续协商。请确认 sglink-server 已启动后重试。';
        addLog('error', '连接尝试中止：信令连接已断开');
        renderConn();
      } else if (state.activeAttempt) {
        addLog('system', '信令断开不影响已建立的 DataChannel 会话；重连信令后可继续新建连接。');
      }
    }
    renderIdentity();
    renderConn();
  }

  /** Serialize register requests on the single socket (server replies are FIFO). */
  function ensureSignaling(deviceId) {
    const task = registerChain.then(
      () => doEnsureSignaling(deviceId),
      () => doEnsureSignaling(deviceId),
    );
    registerChain = task.catch(() => {});
    return task;
  }

  async function doEnsureSignaling(deviceId) {
    if (state.ws && state.ws.readyState === WebSocket.OPEN && state.wsRegisteredId === deviceId) return;
    try {
      await openSignaling();
    } catch (error) {
      const message = describeError(error);
      state.identityError = message;
      renderIdentity();
      throw new Error(message);
    }
    if (state.wsRegisteredId === deviceId) return;

    state.wsBusy = true;
    state.identityError = '';
    renderIdentity();
    try {
      const ack = await wsRequest({ type: 'register', device_id: deviceId });
      if (!ack || ack.type !== 'ack' || ack.device_id !== deviceId) {
        throw new Error('注册信令的响应异常');
      }
      state.wsRegisteredId = ack.device_id;
      addLog('system', `信令已注册：${ack.device_id}（该 ID 的在线信令连接数：${ack.connections}）`);
    } catch (error) {
      state.identityError = describeError(error);
      throw error;
    } finally {
      state.wsBusy = false;
      renderIdentity();
    }
  }

  /**
   * Send one request frame and resolve with the server's single reply.
   * sglink-server sends exactly one reply per client frame, in order; incoming
   * `signal` frames are asynchronous and never consume a reply slot.
   */
  function wsRequest(payload, timeoutMs) {
    const limit = timeoutMs || REQUEST_TIMEOUT_MS;
    return new Promise((resolve, reject) => {
      if (!state.ws || state.ws.readyState !== WebSocket.OPEN) {
        reject(new Error('信令连接未打开'));
        return;
      }
      const entry = {
        resolve,
        reject,
        timedOut: false,
        timer: null,
        op: payload && payload.type ? String(payload.type) : 'request',
      };
      entry.timer = setTimeout(() => {
        entry.timedOut = true;
        reject(new Error(`信令请求超时（${entry.op}）`));
      }, limit);
      state.pendingReplies.push(entry);
      try {
        state.ws.send(JSON.stringify(payload));
      } catch (error) {
        const index = state.pendingReplies.indexOf(entry);
        if (index >= 0) state.pendingReplies.splice(index, 1);
        clearTimeout(entry.timer);
        reject(new Error('发送信令失败：' + describeError(error)));
      }
    });
  }

  function onWsMessage(event) {
    let message;
    try {
      message = JSON.parse(event.data);
    } catch (_) {
      addLog('warn', '忽略无法解析的信令文本帧。');
      return;
    }
    if (!message || typeof message !== 'object') return;

    switch (message.type) {
      case 'signal':
        handleInboundSignal(message);
        break;
      case 'ack':
      case 'lookup_result':
      case 'error':
        handleReply(message);
        break;
      default:
        addLog('system', `收到未知类型的信令消息：${String(message.type)}`);
        break;
    }
  }

  function handleReply(message) {
    // Strict FIFO: every client frame gets exactly one reply in order. A reply
    // arriving for an already-timed-out request is dropped (its timer already
    // rejected the caller) and must not be matched to a later request.
    const entry = state.pendingReplies.shift();
    if (!entry) {
      addLog('system', `收到没有对应请求的信令回复（type=${String(message.type)}）。`);
      return;
    }
    clearTimeout(entry.timer);
    if (entry.timedOut) return;
    if (message.type === 'error') {
      const error = new Error(message.message || message.code || '信令请求失败');
      error.code = message.code || '';
      error.op = message.op || '';
      entry.reject(error);
    } else {
      entry.resolve(message);
    }
  }

  // -------------------------------------------------------------------------
  // RTC signal routing (only the target peer may drive the current attempt)
  // -------------------------------------------------------------------------

  function prunePendingOffers() {
    const now = Date.now();
    for (const [from, offer] of pendingOffers) {
      if (now - offer.receivedAt > PENDING_OFFER_TTL_MS) pendingOffers.delete(from);
    }
    while (pendingOffers.size > PENDING_OFFER_LIMIT) {
      let oldestKey = null;
      let oldestAt = Infinity;
      for (const [key, value] of pendingOffers) {
        if (value.receivedAt < oldestAt) {
          oldestAt = value.receivedAt;
          oldestKey = key;
        }
      }
      if (oldestKey === null) break;
      pendingOffers.delete(oldestKey);
    }
  }

  function handleInboundSignal(message) {
    const from = typeof message.from === 'string' ? message.from : '';
    const to = typeof message.to === 'string' ? message.to : '';
    if (!from || !to) {
      addLog('warn', '忽略字段不完整的 signal 消息。');
      return;
    }
    if (to !== state.ownId) {
      addLog('system', `忽略发给 ${to} 的 signal 消息（本机为 ${state.ownId}）。`);
      return;
    }

    const data = message.data;
    if (!data || typeof data !== 'object' || Array.isArray(data)) {
      addLog('warn', `忽略来自 ${from} 的无效信令数据。`);
      return;
    }
    const kind = data.type;
    if (kind !== 'rtc_offer' && kind !== 'rtc_answer') {
      addLog('system', `忽略来自 ${from} 的非 SDP 信令（type=${String(kind)}）。`);
      return;
    }
    let level = null;
    if (data.level !== undefined) {
      if (data.level !== 'turn') {
        addLog('system', `忽略来自 ${from} 的未知层级信令（level=${String(data.level)}）。`);
        return;
      }
      level = 'turn';
    }
    if (typeof data.sdp !== 'string' || data.sdp.length === 0) {
      addLog('system', `忽略来自 ${from} 的缺少 SDP 的信令。`);
      return;
    }
    const signal = { from, kind, level, sdp: data.sdp };

    const ctx = state.activeAttempt;
    const target = ctx ? ctx.peerId : state.connectingTarget;

    if (state.connecting && from === target) {
      // The current attempt's target: hand to the waiter (or queue for it).
      deliverRtcSignal(signal);
      return;
    }

    if (!ctx && !state.connecting && kind === 'rtc_offer') {
      // Idle: remember a solicited offer so clicking "连接 <from>" can answer it.
      // Never auto-accept; expires after 60 s; only used when ownId > from.
      pendingOffers.set(from, { ...signal, receivedAt: Date.now() });
      prunePendingOffers();
      addLog(
        'system',
        `收到来自 ${from} 的 rtc_offer（已暂存 ${Math.round(PENDING_OFFER_TTL_MS / 1000)} 秒）；把 ${from} 填入对方设备 ID 并点击「连接」即可应答。`,
      );
      renderRoleHint();
      return;
    }

    addLog(
      'system',
      `忽略来自 ${from} 的信令（${ctx ? `当前目标为 ${ctx.peerId}` : '当前没有进行中的连接'}）。`,
    );
  }

  function deliverRtcSignal(signal) {
    const waiterIndex = state.rtcWaiters.findIndex(
      (waiter) =>
        waiter.ctx === state.activeAttempt &&
        waiter.from === signal.from &&
        waiter.kind === signal.kind &&
        waiter.level === signal.level,
    );
    if (waiterIndex >= 0) {
      const waiter = state.rtcWaiters.splice(waiterIndex, 1)[0];
      clearTimeout(waiter.timer);
      waiter.resolve(signal);
      return;
    }
    state.rtcInbox.push(signal);
    while (state.rtcInbox.length > 32) state.rtcInbox.shift();
  }

  function waitForRtcSignal(ctx, kind, level, timeoutMs) {
    // L2 has no `level` key (null here); callers historically passed `undefined`
    // for that case. Normalise so `null` from the wire matches `undefined` here.
    const wantedLevel = level == null ? null : level;
    const inboxIndex = state.rtcInbox.findIndex(
      (signal) =>
        signal.from === ctx.peerId && signal.kind === kind && signal.level === wantedLevel,
    );
    if (inboxIndex >= 0) {
      return Promise.resolve(state.rtcInbox.splice(inboxIndex, 1)[0]);
    }
    return new Promise((resolve, reject) => {
      const waiter = { ctx, from: ctx.peerId, kind, level: wantedLevel, resolve, reject, timer: null };
      waiter.timer = setTimeout(() => {
        const index = state.rtcWaiters.indexOf(waiter);
        if (index >= 0) state.rtcWaiters.splice(index, 1);
        const seconds = Math.round(timeoutMs / 1000);
        reject(
          new Error(
            kind === 'rtc_answer'
              ? `等待对方 rtc_answer 超时（${seconds} 秒）`
              : `等待对方 rtc_offer 超时（${seconds} 秒；对方可能未使用 sglink-flow 协议或尚未点击「连接」）`,
          ),
        );
      }, timeoutMs);
      state.rtcWaiters.push(waiter);
    });
  }

  function clearRtcState() {
    for (const waiter of state.rtcWaiters.splice(0)) clearTimeout(waiter.timer);
    state.rtcInbox.length = 0;
  }

  function abortAttempt(ctx, error) {
    if (!ctx || ctx.aborted) return;
    ctx.aborted = true;
    for (let index = state.rtcWaiters.length - 1; index >= 0; index -= 1) {
      const waiter = state.rtcWaiters[index];
      if (waiter.ctx === ctx) {
        clearTimeout(waiter.timer);
        state.rtcWaiters.splice(index, 1);
      }
    }
    try {
      ctx.rejectAbort(error instanceof Error ? error : new Error(String(error)));
    } catch (_) {
      // rejectAbort never throws in practice; keep cleanup safe.
    }
  }

  // -------------------------------------------------------------------------
  // WebRTC attempt (shared by L2 P2P and L4 TURN)
  // -------------------------------------------------------------------------

  function attachPcEvents(ctx, pc) {
    pc.onicecandidate = () => {
      // Non-trickle on purpose: candidates are embedded in localDescription and
      // sent with the offer/answer, matching sglink-flow / sglink-rtc.
    };
    pc.onicegatheringstatechange = () => {
      if (!ctx.closing) renderConn();
    };
    pc.oniceconnectionstatechange = () => {
      if (ctx.closing || state.activeAttempt !== ctx) return;
      const ice = pc.iceConnectionState;
      if (ice === 'failed') {
        if (ctx.state === 'connected') endSession(ctx, 'ICE 连接失败');
        else ctx.abort(new Error('ICE 连接失败（候选不可达或 UDP 被拦截）'));
        return;
      }
      renderConn();
    };
    pc.onconnectionstatechange = () => {
      if (ctx.closing || state.activeAttempt !== ctx) return;
      const connection = pc.connectionState;
      if (connection === 'failed') {
        if (ctx.state === 'connected') endSession(ctx, 'WebRTC 连接失败');
        else ctx.abort(new Error('WebRTC 连接失败（ICE/DTLS 未连通）'));
        return;
      }
      if (connection === 'closed' && ctx.state === 'connected') {
        endSession(ctx, 'WebRTC 连接已关闭');
        return;
      }
      renderConn();
    };
  }

  function attachDataChannel(ctx, dc) {
    ctx.dc = dc;
    try {
      dc.binaryType = 'arraybuffer';
    } catch (_) {
      // ignore: default Blob is handled in handleIncomingData too.
    }
    dc.onopen = () => {
      if (ctx.closing || state.activeAttempt !== ctx) return;
      ctx.channelOpen = true;
      const resolveOpen = ctx.dcOpenResolve;
      ctx.dcOpenResolve = null;
      if (resolveOpen) resolveOpen();
      addLog('system', `DataChannel「${dc.label || 'sglink'}」已打开（${ctx.peerId}）`);
      updateComposer();
      renderConn();
    };
    dc.onmessage = (event) => {
      if (ctx.closing) return;
      handleIncomingData(ctx, event);
    };
    dc.onclose = () => {
      if (ctx.closing || state.activeAttempt !== ctx) return;
      if (ctx.state !== 'connected') {
        ctx.abort(new Error('DataChannel 在打开前已关闭'));
        return;
      }
      endSession(ctx, 'DataChannel 已关闭');
    };
    dc.onerror = (event) => {
      if (ctx.closing) return;
      const detail = event && event.error && event.error.message ? `：${event.error.message}` : '';
      addLog('warn', 'DataChannel 报告错误' + detail);
    };
  }

  function waitDcOpen(ctx) {
    if (ctx.channelOpen || (ctx.dc && ctx.dc.readyState === 'open')) return Promise.resolve();
    return new Promise((resolve) => {
      ctx.dcOpenResolve = resolve;
    });
  }

  function localSdp(pc) {
    const description = pc.localDescription || pc.pendingLocalDescription;
    return description && typeof description.sdp === 'string' ? description.sdp : '';
  }

  function waitIceGathering(pc, timeoutMs) {
    if (pc.iceGatheringState === 'complete') return Promise.resolve('complete');
    return new Promise((resolve) => {
      let done = false;
      const finish = (reason) => {
        if (done) return;
        done = true;
        pc.removeEventListener('icegatheringstatechange', onChange);
        clearTimeout(timer);
        resolve(reason);
      };
      const onChange = () => {
        if (pc.iceGatheringState === 'complete') finish('complete');
      };
      const timer = setTimeout(() => finish('timeout'), timeoutMs);
      pc.addEventListener('icegatheringstatechange', onChange);
    });
  }

  function closePeer(ctx) {
    ctx.closing = true;
    const dc = ctx.dc;
    ctx.dc = null;
    if (dc) {
      dc.onopen = null;
      dc.onmessage = null;
      dc.onclose = null;
      dc.onerror = null;
      try {
        dc.close();
      } catch (_) {
        // ignore
      }
    }
    const pc = ctx.pc;
    ctx.pc = null;
    if (pc) {
      pc.onicecandidate = null;
      pc.onicegatheringstatechange = null;
      pc.oniceconnectionstatechange = null;
      pc.onconnectionstatechange = null;
      pc.ondatachannel = null;
      try {
        pc.close();
      } catch (_) {
        // ignore
      }
    }
  }

  /** One ICE attempt (L2 or L4) from SDP exchange through DataChannel open. */
  async function performRtcAttempt(target, level, rtcConfiguration) {
    const role = state.ownId < target ? 'offerer' : 'answerer';
    const signalLevel = level === 'turn' ? 'turn' : undefined;
    const roleText = role === 'offerer' ? 'offerer（本机发 offer）' : 'answerer（本机回 answer）';
    const levelText = levelLabel(level);

    const ctx = {
      peerId: target,
      level,
      role,
      state: 'connecting',
      pc: null,
      dc: null,
      channelOpen: false,
      dcOpenResolve: null,
      aborted: false,
      closing: false,
      abortPromise: null,
      rejectAbort: null,
      abort: null,
    };
    ctx.abortPromise = new Promise((_, reject) => {
      ctx.rejectAbort = reject;
    });
    ctx.abortPromise.catch(() => {});
    ctx.abort = (error) => abortAttempt(ctx, error);

    state.activeAttempt = ctx;
    renderConn();

    let pc;
    try {
      pc = new RTCPeerConnection(rtcConfiguration);
    } catch (error) {
      state.activeAttempt = null;
      throw new Error('创建 RTCPeerConnection 失败：' + describeError(error));
    }
    ctx.pc = pc;
    attachPcEvents(ctx, pc);

    if (role === 'offerer') {
      attachDataChannel(ctx, pc.createDataChannel('sglink', { ordered: true }));
    } else {
      pc.ondatachannel = (event) => {
        const channel = event.channel;
        if (!channel) return;
        if (channel.label !== 'sglink') {
          addLog('system', `忽略未知 DataChannel 标签：${channel.label}`);
          return;
        }
        attachDataChannel(ctx, channel);
      };
    }

    const race = (promise) => Promise.race([promise, ctx.abortPromise]);
    const phase = (text) => {
      state.phase = `${levelText} · ${roleText} · ${text}`;
      renderConn();
    };

    try {
      if (role === 'offerer') {
        phase('正在创建 offer 并收集 ICE 候选…');
        const offer = await race(pc.createOffer());
        await race(pc.setLocalDescription(offer));
        await race(waitIceGathering(pc, GATHER_TIMEOUT_MS));
        const sdp = localSdp(pc);
        if (!sdp) throw new Error('未能生成本地 SDP offer');
        if (!/\r?\na=candidate:/.test(sdp)) {
          addLog('warn', '本地 SDP 暂无 ICE candidate（STUN 不可达时可能只有 host 候选或无法直连）。');
        }
        const data = { type: 'rtc_offer', sdp };
        if (signalLevel) data.level = signalLevel;
        phase('已发送 rtc_offer，等待对方 rtc_answer…');
        await race(wsRequest({ type: 'signal', to: target, data }));
        addLog('system', `已发送 rtc_offer${signalLevel ? '（level="turn"）' : ''} → ${target}（${sdp.length} 字节 SDP）`);
        const answer = await race(waitForRtcSignal(ctx, 'rtc_answer', signalLevel, SIGNAL_WAIT_TIMEOUT_MS));
        addLog('system', `收到来自 ${target} 的 rtc_answer；应用远端 SDP…`);
        await race(pc.setRemoteDescription({ type: 'answer', sdp: answer.sdp }));
      } else {
        phase('等待对方 rtc_offer…');
        const offer = await race(waitForRtcSignal(ctx, 'rtc_offer', signalLevel, SIGNAL_WAIT_TIMEOUT_MS));
        addLog('system', `收到来自 ${target} 的 rtc_offer；应用远端 SDP…`);
        await race(pc.setRemoteDescription({ type: 'offer', sdp: offer.sdp }));
        phase('正在创建 answer 并收集 ICE 候选…');
        const answer = await race(pc.createAnswer());
        await race(pc.setLocalDescription(answer));
        await race(waitIceGathering(pc, GATHER_TIMEOUT_MS));
        const sdp = localSdp(pc);
        if (!sdp) throw new Error('未能生成本地 SDP answer');
        if (!/\r?\na=candidate:/.test(sdp)) {
          addLog('warn', '本地 SDP 暂无 ICE candidate（STUN 不可达时可能只有 host 候选或无法直连）。');
        }
        const data = { type: 'rtc_answer', sdp };
        if (signalLevel) data.level = signalLevel;
        await race(wsRequest({ type: 'signal', to: target, data }));
        addLog('system', `已发送 rtc_answer${signalLevel ? '（level="turn"）' : ''} → ${target}（${sdp.length} 字节 SDP）`);
      }

      phase('SDP 已交换，等待 ICE/DTLS 与 DataChannel 打开…');
      await race(
        withTimeout(
          waitDcOpen(ctx),
          DC_OPEN_TIMEOUT_MS,
          `等待 DataChannel 打开超时（${Math.round(DC_OPEN_TIMEOUT_MS / 1000)} 秒；ICE/DTLS 未连通）`,
        ),
      );

      ctx.state = 'connected';
      state.phase = '';
      state.connError = '';
      state.connNote = '';
      addLog('system', `已连接 ${target} · ${levelText} · 角色 ${roleText}`);
      renderConn();
      return ctx;
    } catch (error) {
      if (state.activeAttempt === ctx) state.activeAttempt = null;
      closePeer(ctx);
      throw error;
    }
  }

  function endSession(ctx, reason) {
    if (state.activeAttempt !== ctx) return;
    state.runToken += 1;
    state.activeAttempt = null;
    state.connecting = false;
    state.connectingTarget = null;
    state.connError = '';
    state.phase = '';
    abortAttempt(ctx, cancelledError(reason));
    closePeer(ctx);
    state.connNote = reason;
    addLog('system', `会话结束：${reason}`);
    renderConn();
  }

  function disconnect(reason) {
    const message = reason || '用户断开连接';
    const hadSession = Boolean(state.activeAttempt) || state.connecting;
    state.runToken += 1;
    const ctx = state.activeAttempt;
    state.activeAttempt = null;
    state.connecting = false;
    state.connectingTarget = null;
    state.connError = '';
    state.phase = '';
    clearRtcState();

    if (!hadSession) {
      renderConn();
      return;
    }

    if (ctx) {
      abortAttempt(ctx, cancelledError(message));
      closePeer(ctx);
    }
    state.connNote = message;
    addLog('system', ctx ? `已断开：${message}` : `已取消连接：${message}`);
    renderConn();
  }

  async function fetchTurnCredentials() {
    try {
      const payload = await apiFetch('/api/turn-credentials', {
        method: 'POST',
        body: { device_id: state.ownId },
        auth: false,
        timeoutMs: TURN_CREDS_TIMEOUT_MS,
      });
      return payload;
    } catch (error) {
      if (error && error.code === 'turn_disabled') {
        throw new Error('服务端未启用 TURN（需要 SGLINK_TURN_SECRET）');
      }
      if (error && error.code === 'rate_limited') {
        throw new Error('TURN 凭据请求过于频繁，请稍后重试');
      }
      throw error;
    }
  }

  /** Connect to `rawTarget`: L2 P2P first, then L4 TURN if credentials exist. */
  async function connectPeer(rawTarget) {
    const target = normalizeDeviceId(rawTarget);
    const validation = validateDeviceId(target);
    if (validation) {
      showConnError(validation);
      return;
    }
    if (target === state.ownId) {
      showConnError('不能连接本机设备 ID，请填写对方的设备 ID。');
      return;
    }
    if (state.connecting || state.activeAttempt) {
      disconnect('重新连接');
    }

    const runId = ++state.runToken;
    state.connecting = true;
    state.connectingTarget = target;
    state.connError = '';
    state.connNote = '';
    state.phase = '正在准备连接…';
    state.rtcInbox.length = 0;
    for (const waiter of state.rtcWaiters.splice(0)) clearTimeout(waiter.timer);

    // A held offer from the target can be answered immediately when this side
    // is the answerer (ownId > target). An offer from a smaller id would mean
    // the peer violated the role election, so it is discarded.
    const held = pendingOffers.get(target);
    if (held) {
      pendingOffers.delete(target);
      const fresh = Date.now() - held.receivedAt <= PENDING_OFFER_TTL_MS;
      if (fresh && state.ownId > target) {
        state.rtcInbox.push({ from: held.from, kind: held.kind, level: held.level, sdp: held.sdp });
        addLog(
          'system',
          `使用暂存的来自 ${target} 的 rtc_offer（${held.level === 'turn' ? 'L4 TURN' : 'L2 P2P'}）；本机作为 answerer 应答。`,
        );
      } else if (fresh) {
        addLog('system', `丢弃来自 ${target} 的暂存 offer：本机 device_id 字典序较小，应由本机发起 offer。`);
      }
    }

    addLog(
      'system',
      `开始连接 ${target}（本机 ${state.ownId}；${state.ownId < target ? '本机字典序较小 → offerer' : '对方字典序较小 → 本机 answerer'}）`,
    );
    renderConn();

    try {
      // 1. Make sure this page is registered on /ws with its own device id.
      await ensureSignaling(state.ownId);
      if (runId !== state.runToken) return;

      // 2. Lookup preflight: fail fast with a clear message if the peer is offline.
      state.phase = `查询 ${target} 是否在线…`;
      renderConn();
      let lookup;
      try {
        lookup = await wsRequest({ type: 'lookup', device_id: target });
      } catch (error) {
        if (error && error.code === 'device_not_found') {
          throw new Error(`对方设备 ${target} 不在线（请确认对方已上线、ID 大小写与拼写一致）`);
        }
        throw new Error('查询对方在线状态失败：' + describeError(error));
      }
      if (runId !== state.runToken) return;
      if (!lookup.online) throw new Error(`对方设备 ${target} 不在线`);
      addLog('system', `对方 ${target} 在线（${lookup.connections} 个信令连接）`);

      // 3. L2 P2P: STUN 9585 + host candidates, plain rtc_offer/rtc_answer.
      state.phase = 'L2 P2P：正在建立 WebRTC 连接…';
      renderConn();
      let l2Error = null;
      try {
        await performRtcAttempt(target, 'p2p', {
          iceServers: [{ urls: [state.stunUrl] }],
        });
        return;
      } catch (error) {
        if (isCancelled(error) || runId !== state.runToken) return;
        l2Error = error;
        addLog('error', `L2 P2P 失败：${describeError(error)}`);
      }
      if (runId !== state.runToken) return;

      // 4. L4 TURN: temporary credentials, relay-only ICE, "level":"turn" tags.
      state.phase = 'L4 TURN：正在获取临时凭据…';
      renderConn();
      let credentials;
      try {
        credentials = await fetchTurnCredentials();
      } catch (error) {
        if (isCancelled(error) || runId !== state.runToken) return;
        throw new Error(
          `L2 P2P 未连通（${describeError(l2Error)}）；L4 TURN 不可用（${describeError(error)}）`,
        );
      }
      if (runId !== state.runToken) return;
      addLog(
        'system',
        `已取得 TURN 临时凭据（有效期 ${credentials.ttl} 秒，URL：${(credentials.urls || []).join(', ')}）`,
      );
      const turnUrls = (credentials.urls || [])
        .map((url) => resolveTurnUrl(url, state.apiHost))
        .filter((url) => Boolean(url));
      if (!turnUrls.length) throw new Error('TURN 凭据未包含可用的 URL');
      state.phase = 'L4 TURN：正在通过 TURN 中继建立 WebRTC 连接…';
      renderConn();
      try {
        await performRtcAttempt(target, 'turn', {
          iceServers: [
            { urls: turnUrls, username: credentials.username, credential: credentials.password },
          ],
          iceTransportPolicy: 'relay',
        });
        return;
      } catch (error) {
        if (isCancelled(error) || runId !== state.runToken) return;
        throw new Error(
          `L2 P2P 未连通（${describeError(l2Error)}）；L4 TURN 未连通（${describeError(error)}）`,
        );
      }
    } catch (error) {
      if (isCancelled(error) || runId !== state.runToken) return;
      const message = describeError(error);
      state.connError = message;
      state.connNote = '';
      state.phase = '';
      addLog('error', `连接失败：${message}`);
      renderConn();
    } finally {
      if (runId === state.runToken && state.connecting) {
        state.connecting = false;
        state.connectingTarget = null;
        renderConn();
      }
    }
  }

  function showConnError(message) {
    state.connError = message;
    state.connNote = '';
    state.phase = '';
    addLog('error', `连接失败：${message}`);
    renderConn();
  }

  // -------------------------------------------------------------------------
  // Session UI (state, facts, composer)
  // -------------------------------------------------------------------------

  function updateComposer() {
    const ctx = state.activeAttempt;
    const ready = Boolean(
      ctx && ctx.state === 'connected' && ctx.dc && ctx.dc.readyState === 'open',
    );
    els.messageInput.disabled = !ready;
    els.btnSend.disabled = !ready || els.messageInput.value.length === 0;
    els.btnSendBinary.disabled = !ready;
    els.pillDc.className = 'pill' + (ready ? ' on' : '');
    els.pillDcText.textContent = ready
      ? 'DataChannel 已打开'
      : ctx && ctx.dc
        ? `DataChannel ${ctx.dc.readyState}`
        : 'DataChannel 未打开';
    els.composerHint.textContent = ready
      ? 'Enter 发送 · Shift+Enter 换行 · 也可发送 8 字节二进制示例帧'
      : '连接建立并打开 DataChannel 后才能收发消息。';
  }

  function updateDeviceButtons() {
    const busy = state.connecting || Boolean(state.activeAttempt);
    for (const button of els.deviceList.querySelectorAll('button[data-connect-id]')) {
      const id = button.getAttribute('data-connect-id');
      if (id === state.ownId) {
        button.disabled = true;
        button.title = '这是本机设备 ID';
      } else {
        button.disabled = busy;
        button.title = `连接 ${id}`;
      }
    }
  }

  function renderRoleHint() {
    const raw = normalizeDeviceId(els.peerId.value);
    const hint = els.roleHint;
    if (state.activeAttempt) {
      hint.textContent = `当前会话：${state.activeAttempt.role === 'offerer' ? '本机为 offerer（发 rtc_offer）' : '本机为 answerer（回 rtc_answer）'} · 对方 ${state.activeAttempt.peerId}`;
      hint.dataset.kind = 'active';
      return;
    }
    if (!raw) {
      prunePendingOffers();
      const offers = Array.from(pendingOffers.values());
      if (offers.length) {
        hint.textContent = `待应答的 offer：${offers.map((offer) => offer.from).join('、')}（已暂存 60 秒）；填入对方设备 ID 后点击「连接」即可应答。`;
        hint.dataset.kind = 'info';
      } else {
        hint.textContent = '填写对方设备 ID 后，这里会显示本机将担任 offerer 还是 answerer。';
        hint.dataset.kind = '';
      }
      return;
    }
    const validation = validateDeviceId(raw);
    if (validation) {
      hint.textContent = validation;
      hint.dataset.kind = 'error';
      return;
    }
    if (raw === state.ownId) {
      hint.textContent = '不能连接本机设备 ID。';
      hint.dataset.kind = 'error';
      return;
    }
    const isOfferer = state.ownId < raw;
    hint.textContent = `按字典序：${state.ownId} ${isOfferer ? '<' : '>'} ${raw} → 本机作为 ${isOfferer ? 'offerer（发 rtc_offer）' : 'answerer（回 rtc_answer）'}`;
    hint.dataset.kind = 'info';
  }

  function renderConn() {
    const ctx = state.activeAttempt;
    const connected = Boolean(ctx && ctx.state === 'connected');
    const busy = state.connecting;

    let pillClass = 'pill';
    let pillText = '未连接';
    if (connected) {
      pillClass = 'pill on';
      pillText = `已连接 · ${ctx.level === 'turn' ? 'TURN' : 'P2P'}`;
    } else if (busy) {
      pillClass = 'pill busy';
      pillText = '连接中…';
    } else if (state.connError) {
      pillClass = 'pill err';
      pillText = '连接失败';
    }
    els.pillConn.className = pillClass;
    els.pillConnText.textContent = pillText;

    let title;
    let sub;
    let panelState;
    if (connected) {
      title = `已连接 ${ctx.peerId}`;
      sub = `${levelLabel(ctx.level)} · ${
        ctx.role === 'offerer' ? 'offerer（本机字典序较小）' : 'answerer（本机字典序较大）'
      }`;
      if (ctx.pc && ctx.pc.connectionState === 'disconnected') {
        sub += ' · 连接暂时中断，等待恢复…';
      }
      panelState = 'connected';
    } else if (busy) {
      title = '正在连接…';
      sub = state.phase || '准备中…';
      panelState = 'connecting';
    } else if (state.connError) {
      title = '连接失败';
      sub = state.connError;
      panelState = 'error';
    } else {
      title = '未连接';
      sub = state.connNote || '填写对方设备 ID 后点击「连接」。';
      panelState = 'idle';
    }
    els.connPanel.dataset.state = panelState;
    els.connStatus.textContent = title;
    els.connSub.textContent = sub;

    const factCtx = ctx && (connected || busy) ? ctx : null;
    els.factRole.textContent = factCtx
      ? factCtx.role === 'offerer'
        ? 'offerer（发 offer）'
        : 'answerer（回 answer）'
      : '—';
    els.factLevel.textContent = factCtx
      ? levelLabel(factCtx.level) + (factCtx.state === 'connecting' ? '（进行中）' : '')
      : '—';
    els.factIce.textContent = factCtx && factCtx.pc ? factCtx.pc.iceConnectionState || '—' : '—';
    els.factDc.textContent =
      factCtx && factCtx.dc ? `${factCtx.dc.readyState} · ${factCtx.dc.label || 'sglink'}` : '—';

    els.btnConnect.disabled = busy || Boolean(ctx);
    els.btnDisconnect.disabled = !(busy || ctx);
    updateComposer();
    updateDeviceButtons();
    renderRoleHint();
  }

  // -------------------------------------------------------------------------
  // DataChannel send / receive
  // -------------------------------------------------------------------------

  function handleIncomingData(ctx, event) {
    const data = event.data;
    if (typeof data === 'string') {
      addLog('in', data);
      return;
    }
    if (data instanceof ArrayBuffer) {
      addLog('in-binary', bytesSummary(new Uint8Array(data)));
      return;
    }
    if (ArrayBuffer.isView(data)) {
      addLog('in-binary', bytesSummary(new Uint8Array(data.buffer, data.byteOffset, data.byteLength)));
      return;
    }
    if (typeof Blob !== 'undefined' && data instanceof Blob) {
      data
        .arrayBuffer()
        .then((buffer) => {
          if (!ctx.closing) addLog('in-binary', bytesSummary(new Uint8Array(buffer)));
        })
        .catch((error) => addLog('warn', '读取二进制消息失败：' + describeError(error)));
      return;
    }
    addLog('in', String(data));
  }

  function sendText() {
    const ctx = state.activeAttempt;
    if (!ctx || ctx.state !== 'connected' || !ctx.dc || ctx.dc.readyState !== 'open') {
      addLog('warn', 'DataChannel 尚未打开，消息未发送。');
      return;
    }
    const text = els.messageInput.value;
    if (text.length === 0) return;
    try {
      ctx.dc.send(text);
      addLog('out', text);
      els.messageInput.value = '';
      updateComposer();
      els.messageInput.focus();
    } catch (error) {
      addLog('error', '发送文本失败：' + describeError(error));
    }
  }

  function sendBinarySample() {
    const ctx = state.activeAttempt;
    if (!ctx || ctx.state !== 'connected' || !ctx.dc || ctx.dc.readyState !== 'open') {
      addLog('warn', 'DataChannel 尚未打开，二进制帧未发送。');
      return;
    }
    const payload = new Uint8Array(BINARY_SAMPLE);
    try {
      ctx.dc.send(payload.buffer);
      addLog('out-binary', bytesSummary(payload));
    } catch (error) {
      addLog('error', '发送二进制帧失败：' + describeError(error));
    }
  }

  // -------------------------------------------------------------------------
  // 9585 account + device API (Bearer token kept in memory only)
  // -------------------------------------------------------------------------

  async function apiFetch(path, options) {
    const opts = options || {};
    const method = opts.method || 'GET';
    const timeoutMs = opts.timeoutMs || REQUEST_TIMEOUT_MS;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    const headers = { Accept: 'application/json' };
    if (opts.body !== undefined) headers['Content-Type'] = 'application/json';
    if (opts.auth !== false && state.auth.token) {
      headers.Authorization = 'Bearer ' + state.auth.token;
    }

    let response;
    try {
      response = await fetch(state.apiBase + path, {
        method,
        headers,
        cache: 'no-store',
        mode: 'cors',
        signal: controller.signal,
        body: opts.body === undefined ? undefined : JSON.stringify(opts.body),
      });
    } catch (error) {
      const reason =
        error && error.name === 'AbortError'
          ? `请求 ${path} 超时（${Math.round(timeoutMs / 1000)} 秒）`
          : `无法访问 API ${state.apiBase}（${describeError(error)}）`;
      throw new Error(reason);
    } finally {
      clearTimeout(timer);
    }

    let payload = null;
    try {
      const text = await response.text();
      payload = text ? JSON.parse(text) : null;
    } catch (_) {
      payload = null;
    }
    if (!response.ok || !payload || payload.ok !== true) {
      const message =
        (payload && (payload.message || payload.error)) || `HTTP ${response.status}`;
      const error = new Error(message);
      error.status = response.status;
      error.code = payload && payload.error ? payload.error : '';
      throw error;
    }
    return payload;
  }

  function authErrorMessage(error, prefix) {
    const code = error && error.code ? error.code : '';
    const messages = {
      invalid_credentials: '邮箱/用户名或密码不正确。',
      email_taken: '该邮箱已注册，请直接登录或换一个邮箱。',
      username_taken: '该用户名已被占用。',
      invalid_email: '邮箱格式不正确（示例：alice@example.com）。',
      invalid_username: '用户名需为 3–32 位 ASCII 字母/数字/._-。',
      invalid_password: '密码需为 8–128 字节。',
      invalid_request: '请求格式不正确。',
    };
    if (messages[code]) return messages[code];
    if (error && error.status === 401) return `${prefix}：401 未授权（${describeError(error)}）`;
    return `${prefix}：${describeError(error)}`;
  }

  function renderAuth() {
    const loggedIn = Boolean(state.auth.token);
    els.authGuest.hidden = loggedIn;
    els.authUser.hidden = !loggedIn;
    if (loggedIn && state.auth.user) {
      const user = state.auth.user;
      els.accountName.textContent = user.username || '—';
      els.accountEmail.textContent = user.email || '—';
      els.accountAvatar.textContent = String(user.username || '?').slice(0, 1).toUpperCase();
      els.accountNote.textContent = '已登录 · token 仅保存在本页内存';
    } else {
      els.accountNote.textContent = '可选 · 登录后可查看我的设备';
    }
    els.btnLogin.disabled = state.auth.busy;
    els.btnRegister.disabled = state.auth.busy;
    els.btnLogout.disabled = state.auth.busy;
    els.btnRefreshDevices.disabled = state.auth.busy;
    els.btnRegisterDevice.disabled = state.auth.busy;
  }

  function renderDevices() {
    const list = els.deviceList;
    clearChildren(list);
    if (!state.auth.token) {
      setDevicesStatus('登录后显示设备列表。', '');
      return;
    }
    const devices = state.auth.devices;
    if (!devices.length) {
      setDevicesStatus('还没有设备。点击「登记本机为我的设备」把当前 ID 加入列表。', '');
      return;
    }
    const online = devices.filter((device) => device.online).length;
    setDevicesStatus(`共 ${devices.length} 台设备 · 在线 ${online} 台`, '');

    for (const device of devices) {
      const item = document.createElement('li');
      item.className = 'device-row';

      const info = document.createElement('div');
      info.className = 'device-info';

      const top = document.createElement('div');
      top.className = 'device-top';
      const idNode = document.createElement('code');
      idNode.className = 'device-id';
      idNode.textContent = device.device_id;
      top.appendChild(idNode);

      const badge = document.createElement('span');
      badge.className = 'badge ' + (device.online ? 'on' : 'off');
      badge.textContent = device.online ? '在线' : '离线';
      top.appendChild(badge);

      if (device.device_id === state.ownId) {
        const self = document.createElement('span');
        self.className = 'badge self';
        self.textContent = '本机';
        top.appendChild(self);
      }
      info.appendChild(top);

      const meta = document.createElement('div');
      meta.className = 'device-meta';
      const parts = [];
      if (device.name) parts.push(String(device.name));
      if (device.platform) parts.push(String(device.platform));
      if (device.app_version) parts.push(String(device.app_version));
      parts.push('最近活跃 ' + formatTimestamp(device.last_seen_at));
      meta.textContent = parts.join(' · ');
      info.appendChild(meta);
      item.appendChild(info);

      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'btn ghost small';
      button.textContent = '连接';
      button.setAttribute('data-connect-id', device.device_id);
      if (device.device_id === state.ownId) {
        button.disabled = true;
        button.title = '这是本机设备 ID';
      } else {
        button.disabled = state.connecting || Boolean(state.activeAttempt);
        button.title = `连接 ${device.device_id}`;
      }
      button.addEventListener('click', () => {
        els.peerId.value = device.device_id;
        renderRoleHint();
        void connectPeer(device.device_id);
      });
      item.appendChild(button);

      list.appendChild(item);
    }
  }

  function clearSession(message) {
    state.auth.token = null;
    state.auth.user = null;
    state.auth.devices = [];
    els.accountName.textContent = '—';
    els.accountEmail.textContent = '—';
    els.accountAvatar.textContent = '?';
    renderAuth();
    renderDevices();
    setAuthStatus(message || '未登录。', '');
  }

  function setSession(payload) {
    state.auth.token = payload.token;
    state.auth.user = payload.user;
    state.auth.devices = [];
    clearChildren(els.deviceList);
    setDevicesStatus('正在加载设备列表…', '');
    renderAuth();
  }

  async function loadDevices() {
    setDevicesStatus('正在加载设备列表…', '');
    try {
      const payload = await apiFetch('/api/devices', { auth: true });
      state.auth.devices = Array.isArray(payload.devices) ? payload.devices : [];
      renderDevices();
      return true;
    } catch (error) {
      if (error && error.status === 401) {
        clearSession('登录已失效，请重新登录。');
        setAuthStatus('登录已失效：' + describeError(error), 'error');
        return false;
      }
      setDevicesStatus('加载设备失败：' + describeError(error), 'error');
      return false;
    }
  }

  async function refreshDevices() {
    if (!state.auth.token || state.auth.busy) return;
    state.auth.busy = true;
    renderAuth();
    try {
      await loadDevices();
    } finally {
      state.auth.busy = false;
      renderAuth();
    }
  }

  async function registerOwnDevice() {
    if (!state.auth.token || state.auth.busy) return;
    state.auth.busy = true;
    renderAuth();
    setDevicesStatus(`正在登记 ${state.ownId}…`, '');
    try {
      const payload = await apiFetch('/api/devices', {
        method: 'POST',
        auth: true,
        body: {
          device_id: state.ownId,
          name: 'SgLink Web 客户端',
          platform: 'web',
          app_version: 'web-v7',
        },
      });
      addLog('system', `已把本机设备 ${payload.device.device_id} 登记到账号设备列表。`);
      await loadDevices();
    } catch (error) {
      if (error && error.status === 401) {
        clearSession('登录已失效，请重新登录。');
        setAuthStatus('登录已失效：' + describeError(error), 'error');
      } else {
        setDevicesStatus('登记本机设备失败：' + describeError(error), 'error');
      }
    } finally {
      state.auth.busy = false;
      renderAuth();
    }
  }

  async function logout() {
    if (!state.auth.token || state.auth.busy) return;
    state.auth.busy = true;
    renderAuth();
    try {
      await apiFetch('/api/auth/logout', { method: 'POST', auth: true });
    } catch (error) {
      if (!(error && error.status === 401)) {
        addLog('warn', '退出登录请求失败（本地仍会清除登录态）：' + describeError(error));
      }
    } finally {
      state.auth.busy = false;
      clearSession('已退出登录。');
    }
  }

  async function submitLogin(event) {
    event.preventDefault();
    if (state.auth.busy) return;
    const identifier = els.loginIdentifier.value.trim();
    const password = els.loginPassword.value;
    if (!identifier) {
      setAuthStatus('请输入邮箱或用户名。', 'error');
      els.loginIdentifier.focus();
      return;
    }
    if (!password) {
      setAuthStatus('请输入密码。', 'error');
      els.loginPassword.focus();
      return;
    }
    state.auth.busy = true;
    renderAuth();
    setAuthStatus('正在登录…', '');
    try {
      const payload = await apiFetch('/api/auth/login', {
        method: 'POST',
        auth: false,
        body: { email_or_username: identifier, password },
      });
      setSession(payload);
      els.loginPassword.value = '';
      setAuthStatus(`已登录：${payload.user.username}（${payload.user.email}）`, 'ok');
      addLog('system', `账号已登录：${payload.user.username}`);
      await loadDevices();
    } catch (error) {
      setAuthStatus(authErrorMessage(error, '登录失败'), 'error');
    } finally {
      state.auth.busy = false;
      renderAuth();
    }
  }

  function localRegisterError(email, username, password) {
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) {
      return '邮箱格式不正确（示例：alice@example.com）。';
    }
    if (!/^[A-Za-z0-9._-]{3,32}$/.test(username)) {
      return '用户名需为 3–32 位 ASCII 字母/数字/._-。';
    }
    const bytes = new TextEncoder().encode(password).length;
    if (bytes < 8) return '密码至少 8 字节（约 8 个 ASCII 字符）。';
    if (bytes > 128) return '密码最多 128 字节。';
    return '';
  }

  async function submitRegister(event) {
    event.preventDefault();
    if (state.auth.busy) return;
    const email = els.registerEmail.value.trim();
    const username = els.registerUsername.value.trim();
    const password = els.registerPassword.value;
    const localError = localRegisterError(email, username, password);
    if (localError) {
      setAuthStatus(localError, 'error');
      return;
    }
    state.auth.busy = true;
    renderAuth();
    setAuthStatus('正在注册…', '');
    try {
      const payload = await apiFetch('/api/auth/register', {
        method: 'POST',
        auth: false,
        body: { email, username, password },
      });
      setSession(payload);
      els.registerPassword.value = '';
      setAuthStatus(
        `注册成功，已自动登录：${payload.user.username}（${payload.user.email}）`,
        'ok',
      );
      addLog('system', `账号已注册并登录：${payload.user.username}`);
      await loadDevices();
    } catch (error) {
      setAuthStatus(authErrorMessage(error, '注册失败'), 'error');
    } finally {
      state.auth.busy = false;
      renderAuth();
    }
  }

  function switchAuthTab(mode) {
    const login = mode !== 'register';
    els.tabLogin.classList.toggle('active', login);
    els.tabRegister.classList.toggle('active', !login);
    els.tabLogin.setAttribute('aria-selected', String(login));
    els.tabRegister.setAttribute('aria-selected', String(!login));
    els.loginForm.hidden = !login;
    els.registerForm.hidden = login;
    setAuthStatus(
      login ? '使用邮箱或用户名登录。' : '注册新账号（密码至少 8 字节）。',
      '',
    );
  }

  // -------------------------------------------------------------------------
  // Device id actions
  // -------------------------------------------------------------------------

  /** Change the local device id and register it on /ws (persisted in localStorage). */
  async function applyDeviceId(raw) {
    const id = normalizeDeviceId(raw);
    const validation = validateDeviceId(id);
    if (validation) {
      state.identityError = validation;
      renderIdentity();
      return false;
    }
    if (state.activeAttempt || state.connecting) {
      disconnect('切换设备 ID');
    }
    state.ownId = id;
    persistDeviceId(id);
    els.deviceId.value = id;
    state.identityError = '';
    renderIdentity();
    renderRoleHint();
    addLog('system', `切换本机设备 ID → ${id}，正在注册信令…`);
    try {
      await ensureSignaling(id);
      if (!state.activeAttempt && !state.connecting) {
        // 换 ID 后旧目标的连接错误/提示已不再相关，回到空闲提示。
        state.connError = '';
        state.connNote = '';
      }
      renderConn();
      return true;
    } catch (error) {
      state.identityError = describeError(error);
      renderIdentity();
      addLog('error', `注册设备 ID ${id} 失败：${describeError(error)}`);
      return false;
    }
  }

  // -------------------------------------------------------------------------
  // Wiring & boot
  // -------------------------------------------------------------------------

  function wireEvents() {
    els.tabLogin.addEventListener('click', () => switchAuthTab('login'));
    els.tabRegister.addEventListener('click', () => switchAuthTab('register'));
    els.loginForm.addEventListener('submit', submitLogin);
    els.registerForm.addEventListener('submit', submitRegister);

    els.btnLogout.addEventListener('click', () => {
      void logout();
    });
    els.btnRefreshDevices.addEventListener('click', () => {
      void refreshDevices();
    });
    els.btnRegisterDevice.addEventListener('click', () => {
      void registerOwnDevice();
    });

    els.btnApplyId.addEventListener('click', () => {
      void applyDeviceId(els.deviceId.value);
    });
    els.deviceId.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
        void applyDeviceId(els.deviceId.value);
      }
    });
    els.btnNewId.addEventListener('click', () => {
      const next = generateDeviceId();
      els.deviceId.value = next;
      void applyDeviceId(next);
    });

    els.peerId.addEventListener('input', renderRoleHint);
    els.peerId.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
        // 连接按钮禁用（连接中/已连接）时，回车不重入 connectPeer。
        if (!els.btnConnect.disabled) void connectPeer(els.peerId.value);
      }
    });
    els.btnConnect.addEventListener('click', () => {
      void connectPeer(els.peerId.value);
    });
    els.btnDisconnect.addEventListener('click', () => {
      disconnect('用户断开连接');
    });

    els.btnSend.addEventListener('click', sendText);
    els.btnSendBinary.addEventListener('click', sendBinarySample);
    els.messageInput.addEventListener('input', updateComposer);
    els.messageInput.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && !event.shiftKey && !event.isComposing) {
        event.preventDefault();
        sendText();
      }
    });
    els.btnClearLog.addEventListener('click', () => {
      clearLog();
      addLog('system', '记录已清空。');
    });

    window.addEventListener('pagehide', () => {
      state.wsManualClose = true;
      try {
        if (state.ws) state.ws.close();
      } catch (_) {
        // ignore
      }
    });
  }

  function init() {
    detectEndpoints();
    state.ownId = loadOrCreateDeviceId();
    els.deviceId.value = state.ownId;
    wireEvents();
    renderAuth();
    renderDevices();
    renderIdentity();
    renderConn();
    addLog('system', `SgLink Web 客户端已加载（API ${state.apiBase} · 信令 ${state.wsUrl}）。`);
    addLog('system', `本机设备 ID：${state.ownId}；正在自动注册信令（无需登录）…`);
    if (typeof console !== 'undefined' && typeof console.info === 'function') {
      console.info('[SgLink Web] loaded', state.apiBase, state.wsUrl);
    }
    ensureSignaling(state.ownId).catch((error) => {
      state.identityError = describeError(error);
      renderIdentity();
      addLog(
        'error',
        `信令连接失败：${describeError(error)}。请确认 sglink-server 已启动，然后点击「应用并上线」重试。`,
      );
    });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init, { once: true });
  } else {
    init();
  }
})();
