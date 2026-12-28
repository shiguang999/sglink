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
//      * the side that clicks 「连接」 is the initiator and always the offerer
//        (L2 and L4). The answerer path is only used when an rtc_offer that
//        arrived while idle was stashed (pendingOffers) — the peer that sent
//        that offer is the initiator (matches forced-offerer peers such as
//        sglink-ui's connect_peer_as_offerer / the web_host_stream example);
//      * non-trickle SDP (candidates are embedded in the SDP; no trickle);
//      * `rtc_offer` / `rtc_answer` are carried inside
//        `signal.data` via `{"type":"signal","to":...,"data":{...}}`;
//      * L2 (P2P) payloads are exactly `{type, sdp}` (no `level`);
//      * L4 (TURN relay) payloads add `"level":"turn"` and use
//        `iceTransportPolicy: "relay"` + temporary credentials from
//        `POST /api/turn-credentials`;
//      * the DataChannel label is `sglink`.
// 4. Shows text / binary transport frames and sends text (and an 8-byte
//    binary sample) over the open transport.
//
// Transport fallback (WP9c / WP20b): L2 P2P (WebRTC DataChannel) → L3
// self-hosted relay → L4 TURN (WebRTC with relay-only ICE). `?l3=1` (or the
// 「强制走 TCP 中继」 checkbox) skips L2 and goes straight to L3.
//
// L3 has two carriers (`?l3=legacy` / `?l3=mxpyrd` pin one):
//   * mxpyrd (default): `WebSocket /mxpyrd` carries the native mxpyrd byte
//     stream (`4-byte BE length + JSON` handshake frames, then
//     `tag || u32 BE length || payload` on the relay pipe). The room key is
//     `sha256("mxpyrd-room-v1\0sglink\0" + token)` hex; the token comes from
//     `POST /api/relay-token` or, when that endpoint is gone
//     (`--legacy-relay off` → 404/405/410), from 32 locally random bytes.
//   * legacy: `POST /api/relay-token` → `relay_token` signal → `WebSocket
//     /relay?token=…`. Kept as the automatic fallback when mxpyrd cannot pair
//     within MXPYRD_PAIR_WAIT_MS, and forced by `?l3=legacy`.
//
// The browser has no L1 (9587 LanDirect); the shared ICE attempt covers the
// host/srflx candidates (L1-ish) as part of L2.
//
// L3 framing mirrors sglink-flow: `0x01` = UTF-8 text, `0x02` = binary. The
// legacy `/relay` WebSocket uses one message per `tag || payload` frame; the
// mxpyrd pipe has no message boundaries, so the same `tag || payload` bytes are
// prefixed with a `u32 BE` length there (`sendTransportBinary` /
// `sendTransportText` add it, `attachMxpyrdSocket` strips it) and then decoded by
// the shared `handleRelayBinary`. The DataChannel path is untagged.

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
  const RELAY_TOKEN_TIMEOUT_MS = 8000;
  // Extra time on top of the server's pair_timeout_secs before we stop waiting
  // for the first relay frame and treat the (already open) /relay WS as paired.
  const RELAY_PAIR_SLACK_MS = 2000;
  const RELAY_PAIR_TIMEOUT_FALLBACK_SECS = 15;
  // sglink-flow `Connection::Relay` framing tags (packages/core/sglink-flow/src/connection.rs).
  const RELAY_TEXT_TAG = 0x01;
  const RELAY_BYTES_TAG = 0x02;

  // L3 carrier choice: `?l3=legacy` / `?l3=mxpyrd` pin it; the default prefers
  // mxpyrd and falls back to the legacy `/relay` WebSocket.
  const L3_CARRIER_AUTO = 'auto';
  const L3_CARRIER_MXPYRD = 'mxpyrd';
  const L3_CARRIER_LEGACY = 'legacy';

  // mxpyrd native frames over `GET /mxpyrd`
  // (packages/domain/sglink-server/src/mxpyrd_ws.rs +
  // packages/core/sglink-relay/src/protocol.rs). One WS binary message is an
  // arbitrary slice of the byte stream that normally runs on raw 9585/TCP:
  //   handshake: `u32 BE length || JSON`                 (`connect`/`paired`/…)
  //   relay pipe: `tag(1) || u32 BE length || payload`    (0x01 text / 0x02 bytes)
  const MXPYRD_PATH = '/mxpyrd';
  const MXPYRD_ROOM = 'sglink';
  const MXPYRD_ROOM_PREFIX = 'mxpyrd-room-v1\u0000';
  const MXPYRD_VERSION = 2;
  const MXPYRD_VIEWER_MODE = 'relay';
  // protocol::MAX_FRAME (64 KiB) for handshake frames.
  const MXPYRD_MAX_CONTROL_FRAME = 64 * 1024;
  // sglink_flow::mxpyrd::MXPYRD_MAX_MESSAGE (16 MiB) for relay-pipe messages.
  const MXPYRD_MAX_MESSAGE = 16 * 1024 * 1024;
  // How long to wait for `paired` before falling back to the legacy /relay path.
  const MXPYRD_PAIR_WAIT_MS = 5000;
  // Retry interval after the server answers `error: offline` (host not yet in).
  const MXPYRD_RETRY_MS = 200;
  const MXPYRD_RELAY_ACK_WAIT_MS = 5000;
  const PENDING_OFFER_TTL_MS = 60000;
  const PENDING_OFFER_LIMIT = 8;
  const LOG_LIMIT = 300;
  const BINARY_SAMPLE = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];

  // WebCodecs H.264 decoder probe order. The codec string is normally derived
  // from the SPS in the first keyframe (`avc1.PPCCLL`); these are fallbacks.
  const VIDEO_FALLBACK_CODECS = ['avc1.64001f', 'avc1.4d401f', 'avc1.42001f'];
  const VIDEO_MAX_PENDING = 90;
  const SWIPE_MIN_NORMALIZED = 0.02;

  // Android `KeyEvent.KEYCODE_*` values understood by `sglink-input`'s mapping
  // table (packages/core/sglink-input/src/mapping.rs). Printable keys are sent as
  // `InputEvent::Text` on keydown instead of Key.
  const ANDROID_KEYCODES = {
    Enter: 66,
    Backspace: 67,
    Tab: 61,
    ' ': 62,
    Escape: 4,
    Delete: 112,
    ArrowUp: 19,
    ArrowDown: 20,
    ArrowLeft: 21,
    ArrowRight: 22,
    Home: 3,
    End: 123,
    PageUp: 92,
    PageDown: 93,
    Shift: 59,
    Control: 113,
    Alt: 57,
    Meta: 117,
  };

  const LOG_LABELS = {
    system: '系统',
    out: '发出',
    in: '收到',
    'out-binary': '发出 · 二进制',
    'in-binary': '收到 · 二进制',
    'out-input': '发出 · 输入',
    'in-input': '收到 · 输入',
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

    videoStage: $('video-stage'),
    videoStats: $('video-stats'),
    videoPlaceholder: $('video-placeholder'),
    videoPlaceholderTitle: $('video-placeholder-title'),
    videoPlaceholderText: $('video-placeholder-text'),
    remoteVideo: $('remote-video'),
    remoteTextInput: $('remote-text-input'),
    btnSendRemoteText: $('btn-send-remote-text'),
    forceL3: $('force-l3'),

    // --- redesign v1: views, overlays and the floating control panel ---
    connectionView: $('connection-view'),
    sessionView: $('session'),
    sessionPeerId: $('session-peer-id'),
    connectingOverlay: $('connecting-overlay'),
    connectingTitle: $('connecting-title'),
    connectingText: $('connecting-text'),
    viewOnlyBadge: $('view-only-badge'),
    btnTheme: $('btn-theme'),
    btnOpenIdentity: $('btn-open-identity'),
    btnHeroIdentity: $('btn-hero-identity'),
    btnHeroDevices: $('btn-hero-devices'),
    btnOpenAccount: $('btn-open-account'),
    identityPopover: $('identity-popover'),
    identityClose: $('identity-close'),
    btnCopyId: $('btn-copy-id'),
    accountDrawer: $('account-drawer'),
    accountBackdrop: $('account-drawer-backdrop'),
    accountClose: $('account-close'),
    diagnosticsDrawer: $('diagnostics-drawer'),
    diagnosticsBackdrop: $('diagnostics-backdrop'),
    diagnosticsClose: $('diagnostics-close'),
    btnOpenDiagnostics: $('btn-open-diagnostics'),
    btnFootDiagnostics: $('btn-foot-diagnostics'),
    connectForm: $('connect-form'),
    modeAuto: $('mode-auto'),
    modeL3: $('mode-l3'),
    connectedPanel: $('connected-panel'),
    panelCollapsedBar: $('panel-collapsed-bar'),
    btnSessionPanel: $('btn-session-panel'),
    sessionMenuClose: $('session-menu-close'),
    sessionMenuBack: $('session-menu-back'),
    btnSessionDisconnect: $('btn-session-disconnect'),
    btnSessionFullscreen: $('btn-session-fullscreen'),
    sessionViewOnly: $('session-view-only'),
    sessionKeyboard: $('session-keyboard'),
    sessionMouse: $('session-mouse'),
    sessionFullscreen: $('session-fullscreen'),
    sessionDiagnostics: $('session-diagnostics'),
    connectionQuality: $('connection-quality'),
    connectedStatusLed: $('connected-status-led'),
    virtualKeyboard: $('virtual-keyboard'),
    keyboardClose: $('keyboard-close'),
    keyboardShift: $('keyboard-shift'),
    keyboardShiftRight: $('keyboard-shift-right'),
    btnOpenVirtualKeyboard: $('btn-open-virtual-keyboard'),
    virtualMouse: $('virtual-mouse'),
    virtualMousePad: $('virtual-mouse-pad'),
    virtualMouseClose: $('virtual-mouse-close'),
    virtualMouseTap: $('virtual-mouse-tap'),
    virtualMouseCenter: $('virtual-mouse-center'),
    virtualCursor: $('virtual-cursor'),
    toast: $('toast'),
    netRoute: $('net-route'),
    netResolution: $('net-resolution'),
    netFps: $('net-fps'),
    netBitrate: $('net-bitrate'),
    netPackets: $('net-packets'),
    netDropped: $('net-dropped'),
    netBuffer: $('net-buffer'),
    netDecode: $('net-decode'),
    netRtt: $('net-rtt'),
    videoPageResolution: $('video-page-resolution'),
    videoPageFps: $('video-page-fps'),
    videoPageCodec: $('video-page-codec'),
    displayPageResolution: $('display-page-resolution'),
  };

  // -------------------------------------------------------------------------
  // State
  // -------------------------------------------------------------------------

  const state = {
    ownId: '',
    apiBase: '',
    wsUrl: '',
    stunUrl: '',
    relayBase: '',
    apiHost: '',
    // `?l3=1` (or the UI checkbox) skips L2 and goes straight to L3.
    forceRelay: false,
    // L3 carrier: `auto` (mxpyrd first, then the legacy `/relay` fallback),
    // `mxpyrd` and `legacy` are pinned by `?l3=` / `?l3proto=`.
    l3Carrier: 'auto',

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

    // Redesign v1 UI-only state (none of this changes the wire protocol).
    viewOnly: false,
    lastViewOnlyNotice: 0,
    panelPage: 'main',
    virtualKeyboardOpen: false,
    virtualMouseOpen: false,
    virtualCursor: { x: 0.5, y: 0.5 },
    virtualDrag: null,
    shift: false,
    toastTimer: null,
  };

  // Offers received while completely idle are held briefly so the user can
  // answer them by clicking "连接 <from>". They are never auto-accepted, and
  // only a held (fresh) offer makes the page answerer — otherwise 「连接」
  // always sends its own rtc_offer (initiator = offerer, independent of
  // device_id order). Map<from, {from, kind, level, sdp, receivedAt}>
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

  /** Human label for one L3 carrier (`mxpyrd` vs the legacy `/relay` WS). */
  function l3CarrierLabel(carrier) {
    if (carrier === L3_CARRIER_LEGACY) return 'L3 中继（旧 WS /relay）';
    return 'L3 中继（mxpyrd/WS）';
  }

  /** Path label (`/mxpyrd` vs `/relay`) of the L3 carrier in use. */
  function l3PathLabel(ctx) {
    return ctx && ctx.relayProto === L3_CARRIER_MXPYRD ? MXPYRD_PATH : '/relay';
  }

  function levelLabel(level, ctx) {
    if (level === 'relay') return l3CarrierLabel(ctx ? ctx.relayProto : state.l3Carrier);
    if (level === 'turn') return 'L4 TURN 中继';
    return 'L2 P2P 直连';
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

  /** Lowercase hex without separators (mxpyrd room keys / locally minted tokens). */
  function bytesToHex(bytes) {
    let out = '';
    for (let i = 0; i < bytes.length; i += 1) out += bytes[i].toString(16).padStart(2, '0');
    return out;
  }

  /** Concatenate two byte arrays (mxpyrd reassembly buffers). */
  function concatBytes(left, right) {
    if (!left || left.length === 0) return right || new Uint8Array(0);
    if (!right || right.length === 0) return left;
    const out = new Uint8Array(left.length + right.length);
    out.set(left, 0);
    out.set(right, left.length);
    return out;
  }

  function delay(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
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

    // 正式域名分工：Web 走 https://sglink.jdouzi.net（nginx 反代 9589），
    // 接口（信令 / 中继 / TURN 凭据）走 api.sglink.jdouzi.net:9585。
    if (!override && /(^|\.)sglink\.jdouzi\.net$/i.test(host)) {
      host = 'api.sglink.jdouzi.net';
    }

    const hostPart = hostForUrl(host);
    state.apiHost = hostPart;
    state.apiBase = `${secure ? 'https' : 'http'}://${hostPart}:${port}`;
    state.wsUrl = `${secure ? 'wss' : 'ws'}://${hostPart}:${port}/ws`;
    state.relayBase = `${secure ? 'wss' : 'ws'}://${hostPart}:${port}`;
    state.stunUrl = `stun:${hostPart}:${STUN_PORT}`;

    const l3Param = (params.get('l3') || '').trim().toLowerCase();
    state.forceRelay = l3Param === '1' || l3Param === 'true' || l3Param === 'yes' || l3Param === 'on';
    // `?l3=legacy` / `?l3=mxpyrd` pin the L3 carrier; `?l3proto=` is the
    // explicit form (it can be combined with `?l3=1` to also skip L2).
    const l3ProtoParam = (params.get('l3proto') || '').trim().toLowerCase();
    if (l3Param === L3_CARRIER_LEGACY || l3Param === L3_CARRIER_MXPYRD) {
      state.l3Carrier = l3Param;
    } else if (l3ProtoParam === L3_CARRIER_LEGACY || l3ProtoParam === L3_CARRIER_MXPYRD) {
      state.l3Carrier = l3ProtoParam;
    } else {
      state.l3Carrier = L3_CARRIER_AUTO;
    }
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
        addLog('system', '信令断开不影响已建立的会话（DataChannel / L3 中继）；重连信令后可继续新建连接。');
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
    if (kind === 'relay_token') {
      addLog(
        'system',
        `收到来自 ${from} 的非 SDP 信令（type=relay_token）；本页只作为发起方发放 relay_token，忽略该入站 token（不被动接入 L3 中继）。`,
      );
      return;
    }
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
      // Never auto-accept; expires after 60 s; a fresh held offer is the only
      // case where clicking 「连接」 answers as answerer instead of offering.
      pendingOffers.set(from, { ...signal, receivedAt: Date.now() });
      prunePendingOffers();
      addLog(
        'system',
        `收到来自 ${from} 的 rtc_offer（已暂存 ${Math.round(PENDING_OFFER_TTL_MS / 1000)} 秒）；把 ${from} 填入对方设备 ID 并点击「连接」即以 answerer 应答。`,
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
    if (ctx.relayGraceTimer) {
      clearTimeout(ctx.relayGraceTimer);
      ctx.relayGraceTimer = null;
    }
    // mxpyrd link first: it rejects pending control-frame waiters and closes the
    // socket (then `ctx.relay` is already null for the legacy cleanup below).
    const mxpyrdLink = ctx.mxpyrdLink;
    ctx.mxpyrdLink = null;
    if (mxpyrdLink) mxpyrdLink.dispose('会话已结束');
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
    const relay = ctx.relay;
    ctx.relay = null;
    if (relay) {
      relay.onopen = null;
      relay.onmessage = null;
      relay.onclose = null;
      relay.onerror = null;
      try {
        relay.close();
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
    // The session is gone (disconnect / endSession / failed attempt): stop the
    // WebCodecs decoder and return the video panel to its placeholder state.
    resetVideo();
  }

  /** One ICE attempt (L2 or L4) from SDP exchange through DataChannel open. */
  async function performRtcAttempt(target, level, rtcConfiguration, roleOverride) {
    // 「连接」的发起方总是 offerer（L2/L4 同一套 rtc_offer/rtc_answer）。
    // answerer 只用于应答闲置时暂存的 rtc_offer（那说明对方才是发起方）。
    const role = roleOverride === 'answerer' ? 'answerer' : 'offerer';
    const signalLevel = level === 'turn' ? 'turn' : undefined;
    const roleText = role === 'offerer' ? 'offerer（本机发 offer）' : 'answerer（本机回 answer）';
    const levelText = levelLabel(level);

    const ctx = {
      peerId: target,
      level,
      transport: 'dc',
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

  // -------------------------------------------------------------------------
  // Transport abstraction: DataChannel (L2/L4) vs relay WebSocket (L3)
  // -------------------------------------------------------------------------

  /** True when the current session may send: DataChannel open, or the L3 socket open. */
  function transportReady(ctx) {
    if (!ctx || ctx.state !== 'connected') return false;
    if (ctx.transport === 'relay') {
      return Boolean(ctx.relay && ctx.relay.readyState === WebSocket.OPEN);
    }
    return Boolean(ctx.dc && ctx.dc.readyState === 'open');
  }

  /** Human-readable WebSocket.readyState (0..3) for the UI. */
  function socketStateLabel(socket) {
    if (!socket) return '—';
    switch (socket.readyState) {
      case 0:
        return 'connecting';
      case 1:
        return 'open';
      case 2:
        return 'closing';
      case 3:
        return 'closed';
      default:
        return String(socket.readyState);
    }
  }

  /**
   * Send one already-framed binary payload (`encodeLinkFrame` output) on the
   * active transport. DataChannel: untagged. L3 legacy `/relay`: one WebSocket
   * message per `0x02 || bytes` frame. L3 mxpyrd: `0x02 || u32 BE len || bytes`
   * on the byte pipe (matches `Connection::Mxpyrd::send_bytes`).
   */
  function sendTransportBinary(ctx, bytes) {
    if (ctx.transport === 'relay') {
      if (!ctx.relay || ctx.relay.readyState !== WebSocket.OPEN) {
        throw new Error(`${l3CarrierLabel(ctx.relayProto)} 尚未连接`);
      }
      if (ctx.relayProto === L3_CARRIER_MXPYRD) {
        const link = ctx.mxpyrdLink;
        if (!link) throw new Error('mxpyrd 通道尚未就绪');
        link.sendMessage(RELAY_BYTES_TAG, bytes);
        return;
      }
      const frame = new Uint8Array(bytes.length + 1);
      frame[0] = RELAY_BYTES_TAG;
      frame.set(bytes, 1);
      ctx.relay.send(frame);
      return;
    }
    if (!ctx.dc || ctx.dc.readyState !== 'open') throw new Error('DataChannel 尚未打开');
    ctx.dc.send(bytes);
  }

  /**
   * Send a text message. DataChannel: native text frame. L3 legacy `/relay`:
   * `0x01 || UTF-8` as one binary WebSocket frame. L3 mxpyrd:
   * `0x01 || u32 BE len || UTF-8` on the byte pipe (same as
   * `Connection::Mxpyrd::send_text`).
   */
  function sendTransportText(ctx, text) {
    if (ctx.transport === 'relay') {
      if (!ctx.relay || ctx.relay.readyState !== WebSocket.OPEN) {
        throw new Error(`${l3CarrierLabel(ctx.relayProto)} 尚未连接`);
      }
      if (ctx.relayProto === L3_CARRIER_MXPYRD) {
        const link = ctx.mxpyrdLink;
        if (!link) throw new Error('mxpyrd 通道尚未就绪');
        link.sendMessage(RELAY_TEXT_TAG, textEncoder.encode(text));
        return;
      }
      const utf8 = textEncoder.encode(text);
      const frame = new Uint8Array(utf8.length + 1);
      frame[0] = RELAY_TEXT_TAG;
      frame.set(utf8, 1);
      ctx.relay.send(frame);
      return;
    }
    if (!ctx.dc || ctx.dc.readyState !== 'open') throw new Error('DataChannel 尚未打开');
    ctx.dc.send(text);
  }

  /**
   * Decode one `/relay` binary WebSocket frame (tag || payload).
   *  - 0x02: strip the tag and hand the rest to the shared LinkMessage parser;
   *  - 0x01: strip the tag and log the UTF-8 text (peer `send_text`);
   *  - anything else: tolerate as a bare payload (no tag).
   */
  function handleRelayBinary(ctx, bytes) {
    if (!bytes || bytes.length === 0) {
      addLog('in-binary', '[0 字节]');
      return;
    }
    const tag = bytes[0];
    if (tag === RELAY_TEXT_TAG) {
      addLog('in', textDecoder.decode(bytes.subarray(1)));
      return;
    }
    if (tag === RELAY_BYTES_TAG) {
      handleBinaryFrame(ctx, bytes.subarray(1));
      return;
    }
    handleBinaryFrame(ctx, bytes);
  }

  // -------------------------------------------------------------------------
  // mxpyrd framing (the native byte stream carried by the `GET /mxpyrd` WS)
  // -------------------------------------------------------------------------

  /** `crypto.subtle` (WebCrypto) is only available in secure contexts. */
  function mxpyrdSupported() {
    return Boolean(
      typeof crypto !== 'undefined' &&
        crypto &&
        crypto.subtle &&
        typeof crypto.subtle.digest === 'function' &&
        typeof crypto.getRandomValues === 'function',
    );
  }

  /**
   * 32 random bytes as hex. mxpyrd never validates the token (it is only mixed
   * into the room key), so a locally minted one works when
   * `POST /api/relay-token` is gone (`--legacy-relay off`).
   */
  function localRelayToken() {
    const bytes = new Uint8Array(32);
    crypto.getRandomValues(bytes);
    return bytesToHex(bytes);
  }

  /** `sha256("mxpyrd-room-v1\0" + "sglink" + "\0" + token)` hex (64 chars). */
  async function mxpyrdRoomKey(token) {
    const material = textEncoder.encode(`${MXPYRD_ROOM_PREFIX}${MXPYRD_ROOM}\u0000${token}`);
    const digest = await crypto.subtle.digest('SHA-256', material);
    return bytesToHex(new Uint8Array(digest));
  }

  /** `u32 BE length || JSON` — one mxpyrd handshake frame. */
  function mxpyrdEncodeControlFrame(frame) {
    const body = textEncoder.encode(JSON.stringify(frame));
    if (body.length > MXPYRD_MAX_CONTROL_FRAME) {
      throw new Error(`mxpyrd 控制帧过大（${body.length} 字节，上限 ${MXPYRD_MAX_CONTROL_FRAME}）`);
    }
    const out = new Uint8Array(4 + body.length);
    out[0] = (body.length >>> 24) & 0xff;
    out[1] = (body.length >>> 16) & 0xff;
    out[2] = (body.length >>> 8) & 0xff;
    out[3] = body.length & 0xff;
    out.set(body, 4);
    return out;
  }

  /** Take one complete `u32 BE length || JSON` frame out of `rx.control`. */
  function mxpyrdTakeControlFrame(rx) {
    if (rx.control.length < 4) return null;
    const length =
      ((rx.control[0] << 24) | (rx.control[1] << 16) | (rx.control[2] << 8) | rx.control[3]) >>> 0;
    if (length > MXPYRD_MAX_CONTROL_FRAME) {
      throw new Error(`mxpyrd 控制帧长度 ${length} 超过上限 ${MXPYRD_MAX_CONTROL_FRAME}`);
    }
    if (rx.control.length < 4 + length) return null;
    const body = rx.control.slice(4, 4 + length);
    rx.control = rx.control.slice(4 + length);
    return body;
  }

  /** `tag(1) || u32 BE length || payload` — one mxpyrd relay-pipe message. */
  function mxpyrdEncodeMessage(tag, payload) {
    if (payload.length > MXPYRD_MAX_MESSAGE) {
      throw new Error(`mxpyrd 消息过大（${payload.length} 字节，上限 ${MXPYRD_MAX_MESSAGE}）`);
    }
    const out = new Uint8Array(5 + payload.length);
    out[0] = tag;
    out[1] = (payload.length >>> 24) & 0xff;
    out[2] = (payload.length >>> 16) & 0xff;
    out[3] = (payload.length >>> 8) & 0xff;
    out[4] = payload.length & 0xff;
    out.set(payload, 5);
    return out;
  }

  /** Take one complete `tag || u32 BE length || payload` message out of `rx.data`. */
  function mxpyrdTakeDataMessage(rx) {
    if (rx.data.length < 5) return null;
    const tag = rx.data[0];
    const length =
      ((rx.data[1] << 24) | (rx.data[2] << 16) | (rx.data[3] << 8) | rx.data[4]) >>> 0;
    if (length > MXPYRD_MAX_MESSAGE) {
      throw new Error(`mxpyrd 消息长度 ${length} 超过上限 ${MXPYRD_MAX_MESSAGE}`);
    }
    if (rx.data.length < 5 + length) return null;
    const payload = rx.data.slice(5, 5 + length);
    rx.data = rx.data.slice(5 + length);
    return { tag, payload };
  }

  async function fetchRelayToken() {
    const payload = await apiFetch('/api/relay-token', {
      method: 'POST',
      body: { device_id: state.ownId },
      auth: false,
      timeoutMs: RELAY_TOKEN_TIMEOUT_MS,
    });
    if (!payload || typeof payload.token !== 'string' || payload.token.length === 0) {
      throw new Error('POST /api/relay-token 响应无效（缺少 token）');
    }
    return payload;
  }

  /**
   * Wire a `/relay` WebSocket for one L3 attempt.
   *
   * Returns two promises:
   *  - `opened`: the WebSocket upgrade completed (the token was claimed);
   *  - `paired`: the relay is actually carrying traffic (first peer frame /
   *    text), or the server reported an error / the socket closed first. If the
   *    peer stays silent for `pairTimeoutMs`, it resolves with "timeout" and the
   *    session is kept open (the server's own pair timeout usually closes us
   *    first, which rejects `paired` and lets connectPeer fall through to L4).
   */
  function attachRelaySocket(ctx, socket, pairTimeoutMs) {
    let openedResolve;
    let openedReject;
    let pairedResolve;
    let pairedReject;
    const opened = new Promise((resolve, reject) => {
      openedResolve = resolve;
      openedReject = reject;
    });
    const paired = new Promise((resolve, reject) => {
      pairedResolve = resolve;
      pairedReject = reject;
    });
    opened.catch(() => {});
    paired.catch(() => {});
    let openedDone = false;
    let pairedDone = false;

    const clearGrace = () => {
      if (ctx.relayGraceTimer) {
        clearTimeout(ctx.relayGraceTimer);
        ctx.relayGraceTimer = null;
      }
    };
    const fail = (error) => {
      clearGrace();
      if (!openedDone) {
        openedDone = true;
        openedReject(error);
      }
      if (!pairedDone) {
        pairedDone = true;
        pairedReject(error);
      }
    };
    const markPaired = (via) => {
      if (pairedDone) return;
      clearGrace();
      pairedDone = true;
      ctx.relayPaired = via;
      pairedResolve(via);
    };
    const errorFromState = (fallback) => {
      return new Error(
        ctx.relayError ? `L3 /relay 服务端错误（${ctx.relayError}）` : fallback,
      );
    };

    socket.onopen = () => {
      if (ctx.closing || openedDone) return;
      openedDone = true;
      openedResolve();
      ctx.relayGraceTimer = setTimeout(() => {
        if (pairedDone) return;
        addLog(
          'warn',
          `L3 /relay 已打开但 ${Math.round(pairTimeoutMs / 1000)} 秒内未收到对端首帧；继续等待配对（对端可能尚未加入）。`,
        );
        markPaired('timeout');
      }, pairTimeoutMs);
    };
    socket.onerror = () => {
      if (ctx.closing) return;
      addLog('warn', 'L3 /relay WebSocket 报告错误');
      fail(errorFromState('L3 /relay WebSocket 连接错误'));
    };
    socket.onclose = (event) => {
      if (ctx.closing) return;
      const detail = ctx.relayError || (event && event.reason ? String(event.reason) : '');
      const code = event && typeof event.code === 'number' ? event.code : 0;
      const error = new Error(
        `L3 /relay 连接已关闭${detail ? '：' + detail : code ? `（code=${code}）` : ''}`,
      );
      if (!pairedDone) {
        fail(error);
        return;
      }
      if (state.activeAttempt === ctx) endSession(ctx, error.message);
    };
    socket.onmessage = (event) => {
      if (ctx.closing) return;
      const data = event.data;
      if (typeof data === 'string') {
        // The server reports relay_token_invalid / relay_token_expired /
        // relay_pair_timeout as a JSON text frame right before closing.
        let parsed = null;
        try {
          parsed = JSON.parse(data);
        } catch (_) {
          parsed = null;
        }
        if (parsed && parsed.type === 'error') {
          const code = parsed.code ? String(parsed.code) : 'relay_error';
          const message = parsed.message ? String(parsed.message) : '';
          ctx.relayError = message ? `${code}: ${message}` : code;
          addLog('error', `L3 /relay 服务端错误：${ctx.relayError}`);
          fail(errorFromState('L3 /relay 服务端错误'));
          return;
        }
        addLog('in', data);
        markPaired('text');
        return;
      }
      if (typeof Blob !== 'undefined' && data instanceof Blob) {
        data
          .arrayBuffer()
          .then((buffer) => {
            if (ctx.closing) return;
            handleRelayBinary(ctx, new Uint8Array(buffer));
            markPaired('binary');
          })
          .catch((error) => addLog('warn', '读取 L3 /relay 二进制消息失败：' + describeError(error)));
        return;
      }
      let bytes;
      if (data instanceof ArrayBuffer) {
        bytes = new Uint8Array(data);
      } else if (ArrayBuffer.isView(data)) {
        bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
      } else {
        addLog('in', String(data));
        markPaired('other');
        return;
      }
      handleRelayBinary(ctx, bytes);
      markPaired('binary');
    };
    return { opened, paired };
  }

  /**
   * Wire one `/mxpyrd` WebSocket (the native mxpyrd byte stream over WS).
   *
   * Phases (the server's writer sends every chunk as one binary WS message, so
   * both phases need a reassembly buffer):
   *  - `control`: `u32 BE length || JSON` frames (`paired`, `relay-ack`, …);
   *  - `relay`: `tag || u32 BE length || payload` app messages, handed to the
   *    shared `handleRelayBinary` (0x01 text / 0x02 LinkMessage).
   *
   * Returns `{ opened, nextControl, sendControl, sendMessage, enterRelay,
   * dispose }`. `nextControl(timeoutMs)` resolves the next control frame (or
   * rejects once the socket fails / is disposed).
   */
  function attachMxpyrdSocket(ctx, socket) {
    const rx = { control: new Uint8Array(0), data: new Uint8Array(0) };
    const queue = [];
    const waiters = [];
    let phase = 'control';
    let openedDone = false;
    let closeError = null;
    let openedResolve;
    let openedReject;
    const opened = new Promise((resolve, reject) => {
      openedResolve = resolve;
      openedReject = reject;
    });
    opened.catch(() => {});

    const failAll = (error) => {
      if (!closeError) closeError = error;
      if (!openedDone) {
        openedDone = true;
        openedReject(error);
      }
      while (waiters.length) {
        const waiter = waiters.shift();
        clearTimeout(waiter.timer);
        waiter.reject(error);
      }
    };
    const deliver = (frame) => {
      const waiter = waiters.shift();
      if (!waiter) {
        queue.push(frame);
        return;
      }
      clearTimeout(waiter.timer);
      waiter.resolve(frame);
    };
    const controlError = (fallback) =>
      ctx.relayError ? new Error(`mxpyrd 服务端错误（${ctx.relayError}）`) : new Error(fallback);

    const link = {
      get phase() {
        return phase;
      },
      opened,
      sendControl(frame) {
        if (!socket || socket.readyState !== WebSocket.OPEN) {
          throw new Error('mxpyrd 通道尚未打开');
        }
        socket.send(mxpyrdEncodeControlFrame(frame));
      },
      sendMessage(tag, payload) {
        if (!socket || socket.readyState !== WebSocket.OPEN) {
          throw new Error('L3 中继（mxpyrd/WS）尚未连接');
        }
        socket.send(mxpyrdEncodeMessage(tag, payload));
      },
      nextControl(timeoutMs) {
        if (queue.length) return Promise.resolve(queue.shift());
        if (closeError) return Promise.reject(closeError);
        return new Promise((resolve, reject) => {
          const waiter = { resolve, reject, timer: null };
          if (timeoutMs > 0) {
            waiter.timer = setTimeout(() => {
              const index = waiters.indexOf(waiter);
              if (index >= 0) waiters.splice(index, 1);
              reject(
                new Error(`mxpyrd 等待对端控制帧超时（${Math.round(timeoutMs / 1000)} 秒）`),
              );
            }, timeoutMs);
          }
          waiters.push(waiter);
        });
      },
      enterRelay() {
        phase = 'relay';
      },
      dispose(reason) {
        if (phase === 'closed') return;
        phase = 'closed';
        if (ctx.relay === socket) ctx.relay = null;
        socket.onopen = null;
        socket.onmessage = null;
        socket.onclose = null;
        socket.onerror = null;
        try {
          socket.close();
        } catch (_) {
          // ignore
        }
        failAll(new Error(reason || 'mxpyrd 通道已关闭'));
      },
    };

    function drainControl() {
      while (phase === 'control') {
        let body;
        try {
          body = mxpyrdTakeControlFrame(rx);
        } catch (error) {
          addLog('error', describeError(error));
          failAll(error instanceof Error ? error : new Error(String(error)));
          return;
        }
        if (!body) return;
        let frame = null;
        try {
          frame = JSON.parse(textDecoder.decode(body));
        } catch (_) {
          addLog('warn', '收到无法解析的 mxpyrd 控制帧（不是 JSON），已忽略');
          continue;
        }
        if (!frame || typeof frame !== 'object') continue;
        const type = typeof frame.t === 'string' ? frame.t : '';
        const message = typeof frame.msg === 'string' ? frame.msg : '';
        if (type === 'error') {
          ctx.relayError = message || 'mxpyrd error';
          addLog('error', `mxpyrd 服务端错误：${ctx.relayError}`);
        } else if (type === 'ping') {
          try {
            link.sendControl({ t: 'pong' });
          } catch (_) {
            // the socket already went away; `onclose` reports it
          }
          continue;
        }
        deliver({ t: type, msg: message, raw: frame });
      }
    }

    function drainData() {
      while (phase === 'relay') {
        let message;
        try {
          message = mxpyrdTakeDataMessage(rx);
        } catch (error) {
          addLog('error', describeError(error));
          failAll(error instanceof Error ? error : new Error(String(error)));
          return;
        }
        if (!message) return;
        // Re-use the legacy decode path verbatim: `tag || payload`.
        const frame = new Uint8Array(1 + message.payload.length);
        frame[0] = message.tag;
        frame.set(message.payload, 1);
        handleRelayBinary(ctx, frame);
      }
    }

    const pushBytes = (bytes) => {
      if (ctx.closing || phase === 'closed') return;
      if (phase === 'control') {
        rx.control = concatBytes(rx.control, bytes);
        drainControl();
        return;
      }
      if (phase !== 'relay') return;
      rx.data = concatBytes(rx.data, bytes);
      drainData();
    };

    socket.onopen = () => {
      if (openedDone || ctx.closing) return;
      openedDone = true;
      openedResolve();
    };
    socket.onerror = () => {
      if (ctx.closing) return;
      addLog('warn', 'L3 中继（mxpyrd/WS）WebSocket 报告错误');
      failAll(controlError('mxpyrd WebSocket 连接错误'));
    };
    socket.onclose = (event) => {
      if (ctx.closing || phase === 'closed') return;
      const code = event && typeof event.code === 'number' ? event.code : 0;
      const detail = ctx.relayError || (event && event.reason ? String(event.reason) : '');
      const error = new Error(
        `mxpyrd 连接已关闭${detail ? '：' + detail : code ? `（code=${code}）` : ''}`,
      );
      failAll(error);
      if (phase === 'relay' && ctx.state === 'connected' && state.activeAttempt === ctx) {
        endSession(ctx, error.message);
      }
    };
    socket.onmessage = (event) => {
      if (ctx.closing) return;
      const data = event.data;
      if (typeof data === 'string') {
        // The server only sends binary frames; treat stray text as stream bytes.
        pushBytes(textEncoder.encode(data));
        return;
      }
      if (typeof Blob !== 'undefined' && data instanceof Blob) {
        data
          .arrayBuffer()
          .then((buffer) => pushBytes(new Uint8Array(buffer)))
          .catch((error) => addLog('warn', '读取 mxpyrd WebSocket 消息失败：' + describeError(error)));
        return;
      }
      if (data instanceof ArrayBuffer) {
        pushBytes(new Uint8Array(data));
        return;
      }
      if (ArrayBuffer.isView(data)) {
        pushBytes(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
      }
    };

    return link;
  }

  /**
   * Ask the server for a one-shot relay token. When the legacy endpoint is gone
   * (`--legacy-relay off` → 404/405/410) the mxpyrd carrier does not need it:
   * mint 32 random bytes locally (mxpyrd only mixes the token into the room key).
   * The legacy carrier still needs a server token.
   */
  async function acquireL3Token(carrier) {
    try {
      const payload = await fetchRelayToken();
      return Object.assign({ source: 'server' }, payload);
    } catch (error) {
      const status = error && typeof error.status === 'number' ? error.status : 0;
      const legacyGone = status === 404 || status === 405 || status === 410;
      if (carrier !== L3_CARRIER_LEGACY && legacyGone) {
        addLog(
          'warn',
          `POST /api/relay-token 不可用（HTTP ${status}，服务端可能以 --legacy-relay off 启动）：本地生成 32 字节随机 token 供 mxpyrd 使用。`,
        );
        return {
          source: 'local',
          token: localRelayToken(),
          relay_path: '',
          expires_in_secs: null,
          pair_timeout_secs: null,
          device_id: state.ownId,
        };
      }
      throw error;
    }
  }

  /** Which carrier this attempt uses; throws when `?l3=mxpyrd` cannot work here. */
  function resolveL3Carrier() {
    if (state.l3Carrier === L3_CARRIER_LEGACY) return L3_CARRIER_LEGACY;
    if (mxpyrdSupported()) return L3_CARRIER_MXPYRD;
    if (state.l3Carrier === L3_CARRIER_MXPYRD) {
      throw new Error(
        '本页无法使用 mxpyrd（WebCrypto crypto.subtle 只在安全上下文可用：https 或 localhost/127.0.0.1）；请用 ?l3=legacy 或经 TLS 打开。',
      );
    }
    addLog('warn', 'WebCrypto 不可用（非安全上下文）：L3 走旧 WS /relay。');
    return L3_CARRIER_LEGACY;
  }

  /**
   * mxpyrd handshake (viewer/offerer side): `connect{key,mode:"relay",ver:2}` →
   * `paired` → `relay` → `relay-ack` → raw `tag || len || payload` pipe.
   * Retries `connect` while the server answers `error: offline` (the host may not
   * have registered yet) until MXPYRD_PAIR_WAIT_MS runs out.
   */
  async function performMxpyrdHandshake(ctx, token, race, phase) {
    const key = await race(mxpyrdRoomKey(token));
    const url = `${state.relayBase}${MXPYRD_PATH}`;
    addLog(
      'system',
      `mxpyrd 房间键 ${key.slice(0, 12)}…（sha256("mxpyrd-room-v1\\0" + "sglink" + "\\0" + token) 的十六进制，共 64 字符）`,
    );
    addLog('system', `正在连接 L3 中继（mxpyrd/WS）${url}（ver ${MXPYRD_VERSION}）…`);
    phase('正在连接 /mxpyrd…');
    const deadline = Date.now() + MXPYRD_PAIR_WAIT_MS;
    for (let attempt = 1; ; attempt += 1) {
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new Error(
          `mxpyrd ${Math.round(MXPYRD_PAIR_WAIT_MS / 1000)} 秒内没有收到 paired`,
        );
      }
      const socket = new WebSocket(url);
      socket.binaryType = 'arraybuffer';
      ctx.relay = socket;
      const link = attachMxpyrdSocket(ctx, socket);
      ctx.mxpyrdLink = link;
      let reply;
      try {
        await race(link.opened);
        link.sendControl({ t: 'connect', key, mode: MXPYRD_VIEWER_MODE, ver: MXPYRD_VERSION });
        reply = await race(link.nextControl(Math.max(1, deadline - Date.now())));
      } catch (error) {
        link.dispose('mxpyrd 连接失败');
        throw error;
      }
      if (reply.t === 'paired') {
        addLog('system', `mxpyrd 已配对（paired，第 ${attempt} 次 connect）…`);
        break;
      }
      const message = reply.msg || reply.t || 'unknown';
      const retryable = reply.t === 'error' && /offline|no.?answer/i.test(message);
      if (retryable && deadline - Date.now() > MXPYRD_RETRY_MS) {
        addLog('system', `mxpyrd 对端尚未注册（${message}）；${MXPYRD_RETRY_MS} ms 后重试 connect…`);
        link.dispose('mxpyrd 重试');
        await race(delay(MXPYRD_RETRY_MS));
        continue;
      }
      link.dispose('mxpyrd connect 失败');
      throw new Error(`mxpyrd connect 失败（${message}）`);
    }

    const link = ctx.mxpyrdLink;
    phase('mxpyrd 已配对，正在切换到 relay…');
    addLog('system', '正在发送 mxpyrd relay，等待 relay-ack…');
    try {
      link.sendControl({ t: 'relay' });
    } catch (error) {
      throw error instanceof Error ? error : new Error(String(error));
    }
    const ack = await race(link.nextControl(MXPYRD_RELAY_ACK_WAIT_MS));
    if (ack.t !== 'relay-ack') {
      throw new Error(`mxpyrd 期望 relay-ack，收到 ${ack.t}${ack.msg ? '（' + ack.msg + '）' : ''}`);
    }
    link.enterRelay();
    ctx.relayPaired = 'relay-ack';
    addLog(
      'system',
      'mxpyrd relay-ack 已收到：已切换为裸字节管道（0x01=文本 / 0x02=二进制 + u32 大端长度）。',
    );
  }

  /** Legacy `/relay?token=` handshake with an already issued token. */
  async function performLegacyRelayHandshake(ctx, token, tokenInfo, race, phase) {
    const relayPath =
      tokenInfo && typeof tokenInfo.relay_path === 'string' && tokenInfo.relay_path.startsWith('/')
        ? tokenInfo.relay_path
        : `/relay?token=${encodeURIComponent(token)}`;
    const pairTimeoutSecs =
      tokenInfo &&
      Number.isFinite(Number(tokenInfo.pair_timeout_secs)) &&
      Number(tokenInfo.pair_timeout_secs) > 0
        ? Number(tokenInfo.pair_timeout_secs)
        : RELAY_PAIR_TIMEOUT_FALLBACK_SECS;
    ctx.relayProto = L3_CARRIER_LEGACY;
    const url = `${state.relayBase}${relayPath}`;
    addLog('system', `正在连接 L3 中继 ${url.replace(/token=[^&]+/, 'token=<redacted>')} …`);
    phase('正在连接旧 WS /relay…');
    const socket = new WebSocket(url);
    socket.binaryType = 'arraybuffer';
    ctx.relay = socket;
    const { opened, paired } = attachRelaySocket(
      ctx,
      socket,
      pairTimeoutSecs * 1000 + RELAY_PAIR_SLACK_MS,
    );
    await race(opened);
    addLog(
      'system',
      'L3 /relay WebSocket 已打开；等待对端加入配对（收到首个对端帧或服务端报错/关闭）…',
    );
    phase('已打开 /relay，等待对端加入配对…');
    await race(paired);
  }

  /**
   * One L3 attempt (browser is always the offerer; no SDP).
   *
   *   token (POST /api/relay-token, or 32 local random bytes when that endpoint
   *   is gone) → signal {type:"relay_token",...} → carrier:
   *     mxpyrd: `ws /mxpyrd` + `connect`/`paired`/`relay`/`relay-ack`;
   *     legacy: `ws /relay?token=` (also the automatic fallback after
   *             MXPYRD_PAIR_WAIT_MS, and forced by `?l3=legacy`).
   *
   * Resolves once the chosen carrier is carrying peer traffic; rejects on
   * token/HTTP errors, server error frames, WS close, or cancellation so
   * connectPeer can fall through to L4.
   */
  async function performL3Attempt(target) {
    const ctx = {
      peerId: target,
      level: 'relay',
      transport: 'relay',
      role: 'offerer',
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
      relay: null,
      // 'mxpyrd' | 'legacy' — set before the carrier handshake starts.
      relayProto: L3_CARRIER_LEGACY,
      relayError: '',
      relayPaired: null,
      relayGraceTimer: null,
      mxpyrdLink: null,
    };
    ctx.abortPromise = new Promise((_, reject) => {
      ctx.rejectAbort = reject;
    });
    ctx.abortPromise.catch(() => {});
    ctx.abort = (error) => abortAttempt(ctx, error);

    state.activeAttempt = ctx;
    renderConn();

    const race = (promise) => Promise.race([promise, ctx.abortPromise]);
    const phase = (text) => {
      // The carrier label follows `ctx.relayProto`, so an mxpyrd → /relay
      // fallback shows the path actually in use.
      state.phase = `${levelLabel('relay', ctx)} · ${text}`;
      renderConn();
    };

    try {
      const carrier = resolveL3Carrier();
      ctx.relayProto = carrier;
      addLog(
        'system',
        `L3 载具：${l3CarrierLabel(carrier)}（?l3= 可切到 ${carrier === L3_CARRIER_MXPYRD ? 'legacy' : 'mxpyrd'}）`,
      );
      phase('正在申请一次性 relay token…');
      const tokenInfo = await race(acquireL3Token(carrier));
      const token = tokenInfo && typeof tokenInfo.token === 'string' ? tokenInfo.token : '';
      if (!token) throw new Error('relay token 为空（POST /api/relay-token 响应缺少 token）');
      const expiresInSecs = Number.isFinite(Number(tokenInfo.expires_in_secs))
        ? Number(tokenInfo.expires_in_secs)
        : null;
      const pairTimeoutSecs =
        Number.isFinite(Number(tokenInfo.pair_timeout_secs)) &&
        Number(tokenInfo.pair_timeout_secs) > 0
          ? Number(tokenInfo.pair_timeout_secs)
          : RELAY_PAIR_TIMEOUT_FALLBACK_SECS;
      const relayPath =
        typeof tokenInfo.relay_path === 'string' && tokenInfo.relay_path.startsWith('/')
          ? tokenInfo.relay_path
          : '';
      if (carrier === L3_CARRIER_LEGACY) {
        addLog(
          'system',
          `已申请 L3 relay token（有效期 ${expiresInSecs == null ? '?' : expiresInSecs} 秒，配对超时 ${pairTimeoutSecs} 秒，relay_path ${relayPath.replace(/token=[^&]+/, 'token=<redacted>')}）`,
        );
      } else {
        addLog(
          'system',
          `已取得 L3 relay token（来源：${tokenInfo.source === 'local' ? '本地随机 32 字节' : 'POST /api/relay-token'}；mxpyrd 不校验 token，只把它揉进房间键）`,
        );
      }
      // Keep the signal payload field-compatible with `RelayTokenOffer`
      // (packages/core/sglink-link/src/signal.rs): the answerer needs the token
      // for whichever carrier it ends up using.
      const data = {
        type: 'relay_token',
        token,
        relay_path: relayPath || null,
        expires_in_secs: expiresInSecs,
        pair_timeout_secs: pairTimeoutSecs,
        device_id: tokenInfo.device_id || state.ownId,
      };
      phase('正在发送 relay_token 并连接 L3 中继…');
      await race(wsRequest({ type: 'signal', to: target, data }));
      addLog(
        'system',
        `已发送 relay_token → ${target}（RelayTokenOffer，type=relay_token；等待对端加入同一房间配对）`,
      );
      if (ctx.aborted || ctx.closing) throw cancelledError('连接已取消');
      if (state.activeAttempt !== ctx) throw cancelledError('连接已被新的尝试替换');

      if (carrier === L3_CARRIER_MXPYRD) {
        try {
          await performMxpyrdHandshake(ctx, token, race, phase);
        } catch (error) {
          if (isCancelled(error) || ctx.aborted || ctx.closing) throw error;
          if (state.activeAttempt !== ctx) throw error;
          addLog(
            'warn',
            `L3 中继（mxpyrd/WS）未连通（${describeError(error)}）；用同一 token 回退旧 WS /relay …`,
          );
          const staleLink = ctx.mxpyrdLink;
          ctx.mxpyrdLink = null;
          if (staleLink) staleLink.dispose('回退旧 WS /relay');
          ctx.relay = null;
          ctx.relayError = '';
          await performLegacyRelayHandshake(ctx, token, tokenInfo, race, phase);
        }
      } else {
        await performLegacyRelayHandshake(ctx, token, tokenInfo, race, phase);
      }

      ctx.state = 'connected';
      state.phase = '';
      state.connError = '';
      state.connNote = '';
      addLog(
        'system',
        `已连接 ${target} · ${levelLabel('relay', ctx)} · 本机发放 relay_token 并双向转发（tag 0x02=二进制 / 0x01=文本${
          ctx.relayProto === L3_CARRIER_MXPYRD ? ' + u32 大端长度，mxpyrd 管道' : ''
        }）`,
      );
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

  /**
   * Connect to `rawTarget`: L2 P2P → L3 self-hosted relay (mxpyrd `/mxpyrd`
   * WebSocket by default, legacy `/relay?token=` as the fallback) → L4 TURN.
   * `?l3=1` / the UI checkbox skips L2; `?l3=legacy` / `?l3=mxpyrd` pin the L3
   * carrier; L4 stays the last fallback.
   */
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

    // Role: clicking 「连接」 makes this page the initiator → offerer, regardless
    // of device_id order (pairs with accept_incoming hosts such as sglink-ui
    // and `web_host_stream`). Only a fresh rtc_offer that arrived while idle
    // and was stashed makes this page the answerer — that peer initiated.
    const held = pendingOffers.get(target);
    let attemptRole = 'offerer';
    if (held) {
      pendingOffers.delete(target);
      const fresh = Date.now() - held.receivedAt <= PENDING_OFFER_TTL_MS;
      if (fresh) {
        state.rtcInbox.push({ from: held.from, kind: held.kind, level: held.level, sdp: held.sdp });
        attemptRole = 'answerer';
        addLog(
          'system',
          `使用暂存的来自 ${target} 的 rtc_offer（${held.level === 'turn' ? 'L4 TURN' : 'L2 P2P'}）；本机作为 answerer 应答。`,
        );
      } else {
        addLog('system', `丢弃来自 ${target} 的过期暂存 offer；本机作为 offerer 发起连接。`);
      }
    }

    addLog(
      'system',
      `开始连接 ${target}（本机 ${state.ownId}；${attemptRole === 'offerer' ? '本机发起 → offerer（发 rtc_offer）' : '应答暂存 offer → answerer（回 rtc_answer）'}${state.forceRelay ? '；已强制走 L3 中继，跳过 L2' : ''}）`,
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
      let l2Error = null;
      if (state.forceRelay) {
        addLog('system', '已启用「强制走 L3 中继」（?l3=1 / UI 复选框）：跳过 L2 P2P。');
      } else {
        state.phase = 'L2 P2P：正在建立 WebRTC 连接…';
        renderConn();
        try {
          await performRtcAttempt(
            target,
            'p2p',
            { iceServers: [{ urls: [state.stunUrl] }] },
            attemptRole,
          );
          return;
        } catch (error) {
          if (isCancelled(error) || runId !== state.runToken) return;
          l2Error = error;
          addLog('error', `L2 P2P 失败：${describeError(error)}`);
        }
      }
      if (runId !== state.runToken) return;

      // 3.5. L3 self-hosted relay: always as the offerer (no SDP).
      //   token → signal {type:"relay_token",...} → mxpyrd `/mxpyrd` WS (default)
      //   or the legacy `/relay?token=` WS (fallback / `?l3=legacy`).
      // `accept_incoming` hosts take the relay_token directly and join the room.
      state.phase = 'L3 中继：正在申请 relay token…';
      renderConn();
      let l3Error = null;
      try {
        await performL3Attempt(target);
        return;
      } catch (error) {
        if (isCancelled(error) || runId !== state.runToken) return;
        l3Error = error;
        addLog('error', `L3 中继失败：${describeError(error)}`);
      }
      if (runId !== state.runToken) return;

      const priorFailures = [
        l2Error ? `L2 P2P 未连通（${describeError(l2Error)}）` : null,
        l3Error ? `L3 中继未连通（${describeError(l3Error)}）` : null,
      ]
        .filter(Boolean)
        .join('；');

      // 4. L4 TURN: temporary credentials, relay-only ICE, "level":"turn" tags.
      state.phase = 'L4 TURN：正在获取临时凭据…';
      renderConn();
      let credentials;
      try {
        credentials = await fetchTurnCredentials();
      } catch (error) {
        if (isCancelled(error) || runId !== state.runToken) return;
        throw new Error(
          `${priorFailures ? priorFailures + '；' : ''}L4 TURN 不可用（${describeError(error)}）`,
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
        await performRtcAttempt(
          target,
          'turn',
          {
            iceServers: [
              { urls: turnUrls, username: credentials.username, credential: credentials.password },
            ],
            iceTransportPolicy: 'relay',
          },
          attemptRole,
        );
        return;
      } catch (error) {
        if (isCancelled(error) || runId !== state.runToken) return;
        throw new Error(
          `${priorFailures ? priorFailures + '；' : ''}L4 TURN 未连通（${describeError(error)}）`,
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
    const ready = transportReady(ctx);
    els.messageInput.disabled = !ready;
    els.btnSend.disabled = !ready || els.messageInput.value.length === 0;
    els.btnSendBinary.disabled = !ready;
    els.remoteTextInput.disabled = !ready;
    els.btnSendRemoteText.disabled = !ready || els.remoteTextInput.value.length === 0;
    els.pillDc.className = 'pill' + (ready ? ' on' : '');
    if (ctx && ctx.transport === 'relay') {
      els.pillDcText.textContent = ready
        ? `L3 ${l3PathLabel(ctx)} 已连接`
        : ctx.relay
          ? `${l3PathLabel(ctx)} ${socketStateLabel(ctx.relay)}`
          : `${l3PathLabel(ctx)} 未连接`;
    } else {
      els.pillDcText.textContent = ready
        ? 'DataChannel 已打开'
        : ctx && ctx.dc
          ? `DataChannel ${ctx.dc.readyState}`
          : 'DataChannel 未打开';
    }
    els.composerHint.textContent = ready
      ? 'Enter 发送文本消息 · Shift+Enter 换行 · 画面：点击=Tap、拖动=Swipe、聚焦后按键=Key/Text'
      : '连接建立并打开传输通道（DataChannel 或 L3 中继）后才能收发消息与发送输入。';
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
      hint.textContent =
        state.activeAttempt.level === 'relay'
          ? `当前会话：${levelLabel('relay', state.activeAttempt)} · 本机作为发起方发放 relay_token 并连接 ${l3PathLabel(state.activeAttempt)} · 对方 ${state.activeAttempt.peerId}`
          : `当前会话：${state.activeAttempt.role === 'offerer' ? '本机为 offerer（发 rtc_offer）' : '本机为 answerer（回 rtc_answer）'} · 对方 ${state.activeAttempt.peerId}`;
      hint.dataset.kind = 'active';
      return;
    }
    prunePendingOffers();
    if (!raw) {
      const offers = Array.from(pendingOffers.values());
      if (offers.length) {
        hint.textContent = `待应答的 offer：${offers.map((offer) => offer.from).join('、')}（已暂存 60 秒）；填入对方设备 ID 后点击「连接」即以 answerer 应答。`;
        hint.dataset.kind = 'info';
      } else {
        hint.textContent =
          '填写对方设备 ID 后点击「连接」：本机发起，先 L2 P2P（发 rtc_offer），失败后走 L3 中继（mxpyrd/WS，回退旧 /relay），再走 L4 TURN。';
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
    const held = pendingOffers.get(raw);
    if (held) {
      hint.textContent = `已暂存来自 ${raw} 的 rtc_offer（${held.level === 'turn' ? 'L4 TURN' : 'L2 P2P'}）；点击「连接」→ 本机作为 answerer（回 rtc_answer）应答。`;
      hint.dataset.kind = 'info';
      return;
    }
    hint.textContent = state.forceRelay
      ? `本机发起连接 → 已强制走 ${l3CarrierLabel(state.l3Carrier)}，跳过 L2；L3 不需要 offer/answer（relay_token 经 /ws 发给对端）。`
      : `本机发起连接 → 本机作为 offerer（发 rtc_offer）；L2 失败后自动尝试 ${l3CarrierLabel(state.l3Carrier)}（?l3=legacy 可强制旧 /relay），再走 L4 TURN。`;
    hint.dataset.kind = 'info';
  }

  // -------------------------------------------------------------------------
  // Redesign v1 UI: view switch, overlays, panel, theme, virtual input
  // -------------------------------------------------------------------------

  const THEME_KEY = 'sglink.web-v7.theme';

  function showToast(text) {
    if (!els.toast) return;
    els.toast.textContent = text;
    els.toast.hidden = false;
    if (state.toastTimer) clearTimeout(state.toastTimer);
    state.toastTimer = setTimeout(() => {
      els.toast.hidden = true;
      state.toastTimer = null;
    }, 2200);
  }

  function applyTheme(theme) {
    const next = theme === 'dark' ? 'dark' : 'light';
    document.documentElement.dataset.theme = next;
    try {
      window.localStorage.setItem(THEME_KEY, next);
    } catch (_) {
      // Private mode / storage disabled: the toggle still works for this page.
    }
  }

  function initTheme() {
    let saved = '';
    try {
      saved = window.localStorage.getItem(THEME_KEY) || '';
    } catch (_) {
      saved = '';
    }
    applyTheme(saved === 'dark' ? 'dark' : 'light');
  }

  function toggleTheme() {
    const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
    applyTheme(next);
    showToast(next === 'dark' ? '已切换到暗色主题' : '已切换到亮色主题');
  }

  /** Connection page ↔ full-screen session. Purely visual; no protocol effect. */
  function setView(view) {
    const session = view === 'session';
    if (document.body.dataset.view === view) return;
    document.body.dataset.view = view;
    if (els.connectionView) els.connectionView.hidden = session;
    if (els.sessionView) els.sessionView.hidden = !session;
    if (session) {
      requestAnimationFrame(() => {
        fitRemoteCanvas();
        positionVirtualCursor();
      });
    } else {
      closePanel();
      setVirtualKeyboard(false);
      setVirtualMouse(false);
    }
  }

  function setPanelPage(page) {
    state.panelPage = page || 'main';
    for (const node of document.querySelectorAll('[data-session-page]')) {
      node.hidden = node.getAttribute('data-session-page') !== state.panelPage;
    }
    if (els.sessionMenuBack) els.sessionMenuBack.hidden = state.panelPage === 'main';
    if (els.connectedPanel) els.connectedPanel.dataset.page = state.panelPage;
  }

  function openPanel(page) {
    if (!els.connectedPanel) return;
    els.connectedPanel.hidden = false;
    if (els.panelCollapsedBar) els.panelCollapsedBar.hidden = true;
    if (els.btnSessionPanel) els.btnSessionPanel.setAttribute('aria-expanded', 'true');
    setPanelPage(page || 'main');
  }

  function closePanel() {
    if (!els.connectedPanel) return;
    els.connectedPanel.hidden = true;
    if (els.panelCollapsedBar) els.panelCollapsedBar.hidden = false;
    if (els.btnSessionPanel) els.btnSessionPanel.setAttribute('aria-expanded', 'false');
    setPanelPage('main');
  }

  function togglePanel() {
    if (!els.connectedPanel) return;
    if (els.connectedPanel.hidden) openPanel('main');
    else closePanel();
  }

  function setVirtualKeyboard(open) {
    const next = Boolean(open);
    if (next && state.virtualMouseOpen) setVirtualMouse(false);
    state.virtualKeyboardOpen = next;
    if (els.virtualKeyboard) els.virtualKeyboard.hidden = !next;
    if (els.sessionKeyboard) els.sessionKeyboard.setAttribute('aria-pressed', String(next));
    if (next) {
      addLog(
        'system',
        '已打开虚拟键盘：可打印键发送 InputEvent::Text，特殊键发送 Android keycode 的 InputEvent::Key。',
      );
    }
  }

  function setVirtualMouse(open) {
    const next = Boolean(open);
    if (next) {
      state.virtualKeyboardOpen = false;
      if (els.virtualKeyboard) els.virtualKeyboard.hidden = true;
      if (els.sessionKeyboard) els.sessionKeyboard.setAttribute('aria-pressed', 'false');
    }
    state.virtualMouseOpen = next;
    if (els.virtualMouse) els.virtualMouse.hidden = !next;
    if (els.sessionMouse) els.sessionMouse.setAttribute('aria-pressed', String(next));
    if (!next) state.virtualDrag = null;
    positionVirtualCursor();
  }

  function updateKeyboardShift() {
    for (const button of [els.keyboardShift, els.keyboardShiftRight]) {
      if (button) button.setAttribute('aria-pressed', String(state.shift));
    }
  }

  /** Scale the 320×240-ish canvas up to the stage while keeping its aspect ratio. */
  function fitRemoteCanvas() {
    const canvas = els.remoteVideo;
    const stage = els.videoStage;
    if (!canvas || !stage || canvas.hidden) return;
    const width = canvas.width;
    const height = canvas.height;
    const stageWidth = stage.clientWidth;
    const stageHeight = stage.clientHeight;
    if (!width || !height || !stageWidth || !stageHeight) return;
    const scale = Math.min((stageWidth * 0.96) / width, (stageHeight * 0.82) / height);
    const displayWidth = Math.max(1, Math.round(width * scale));
    const displayHeight = Math.max(1, Math.round(height * scale));
    if (canvas.style.width !== `${displayWidth}px`) canvas.style.width = `${displayWidth}px`;
    if (canvas.style.height !== `${displayHeight}px`) canvas.style.height = `${displayHeight}px`;
    positionVirtualCursor();
  }

  function positionVirtualCursor() {
    const cursor = els.virtualCursor;
    if (!cursor) return;
    const canvas = els.remoteVideo;
    const show = state.virtualMouseOpen && canvas && !canvas.hidden && channelReady();
    cursor.hidden = !show;
    if (!show) return;
    const rect = canvas.getBoundingClientRect();
    if (!rect.width || !rect.height) {
      cursor.hidden = true;
      return;
    }
    cursor.style.left = `${Math.round(rect.left + rect.width * state.virtualCursor.x)}px`;
    cursor.style.top = `${Math.round(rect.top + rect.height * state.virtualCursor.y)}px`;
  }

  function noticeViewOnly() {
    const now = Date.now();
    if (now - state.lastViewOnlyNotice < 2000) return;
    state.lastViewOnlyNotice = now;
    addLog('warn', '仅观看模式已开启：输入事件未发送。');
    showToast('仅观看模式已开启，输入已禁用');
  }

  function setViewOnly(on) {
    state.viewOnly = Boolean(on);
    if (els.sessionViewOnly) els.sessionViewOnly.setAttribute('aria-pressed', String(state.viewOnly));
    if (els.viewOnlyBadge) els.viewOnlyBadge.hidden = !state.viewOnly;
    if (els.sessionView) els.sessionView.classList.toggle('is-view-only', state.viewOnly);
    addLog(
      'system',
      state.viewOnly
        ? '已开启「仅观看」：键鼠输入不会发送到远端（仍可接收画面）。'
        : '已关闭「仅观看」：恢复键鼠输入。',
    );
    showToast(state.viewOnly ? '仅观看模式已开启' : '仅观看模式已关闭');
  }

  async function toggleFullscreen() {
    try {
      if (document.fullscreenElement) {
        await document.exitFullscreen();
      } else if (els.sessionView && els.sessionView.requestFullscreen) {
        await els.sessionView.requestFullscreen();
      } else {
        showToast('当前浏览器不支持全屏 API');
      }
    } catch (error) {
      showToast('全屏失败：' + describeError(error));
    }
  }

  function updateFullscreenUi() {
    const on = Boolean(document.fullscreenElement);
    if (els.sessionFullscreen) els.sessionFullscreen.setAttribute('aria-pressed', String(on));
    if (els.btnSessionFullscreen) {
      const label = on ? '退出全屏' : '进入全屏';
      els.btnSessionFullscreen.setAttribute('aria-label', label);
      els.btnSessionFullscreen.title = label;
    }
  }

  function openIdentityPopover() {
    if (!els.identityPopover) return;
    closeDrawers();
    els.identityPopover.hidden = false;
    if (els.btnOpenIdentity) els.btnOpenIdentity.setAttribute('aria-expanded', 'true');
  }

  function closeIdentityPopover() {
    if (!els.identityPopover) return;
    els.identityPopover.hidden = true;
    if (els.btnOpenIdentity) els.btnOpenIdentity.setAttribute('aria-expanded', 'false');
  }

  function closeDrawers() {
    if (els.accountDrawer) els.accountDrawer.hidden = true;
    if (els.accountBackdrop) els.accountBackdrop.hidden = true;
    if (els.diagnosticsDrawer) els.diagnosticsDrawer.hidden = true;
    if (els.diagnosticsBackdrop) els.diagnosticsBackdrop.hidden = true;
    if (els.btnOpenAccount) els.btnOpenAccount.setAttribute('aria-expanded', 'false');
  }

  function openAccountDrawer() {
    if (!els.accountDrawer) return;
    closeIdentityPopover();
    closeDrawers();
    els.accountDrawer.hidden = false;
    if (els.accountBackdrop) els.accountBackdrop.hidden = false;
    if (els.btnOpenAccount) els.btnOpenAccount.setAttribute('aria-expanded', 'true');
  }

  function closeAccountDrawer() {
    if (els.accountDrawer) els.accountDrawer.hidden = true;
    if (els.accountBackdrop) els.accountBackdrop.hidden = true;
    if (els.btnOpenAccount) els.btnOpenAccount.setAttribute('aria-expanded', 'false');
  }

  function openDiagnosticsDrawer() {
    if (!els.diagnosticsDrawer) return;
    closeIdentityPopover();
    closeDrawers();
    els.diagnosticsDrawer.hidden = false;
    if (els.diagnosticsBackdrop) els.diagnosticsBackdrop.hidden = false;
  }

  function closeDiagnosticsDrawer() {
    if (els.diagnosticsDrawer) els.diagnosticsDrawer.hidden = true;
    if (els.diagnosticsBackdrop) els.diagnosticsBackdrop.hidden = true;
  }

  function renderConnectMode() {
    const l3 = Boolean(els.forceL3 && els.forceL3.checked);
    if (els.modeAuto) {
      els.modeAuto.classList.toggle('active', !l3);
      els.modeAuto.setAttribute('aria-checked', String(!l3));
    }
    if (els.modeL3) {
      els.modeL3.classList.toggle('active', l3);
      els.modeL3.setAttribute('aria-checked', String(l3));
    }
  }

  async function copyOwnId() {
    const id = state.ownId || '';
    if (!id) return;
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(id);
      } else {
        const helper = document.createElement('textarea');
        helper.value = id;
        helper.setAttribute('readonly', '');
        helper.className = 'sr-only';
        document.body.appendChild(helper);
        helper.select();
        document.execCommand('copy');
        document.body.removeChild(helper);
      }
      showToast(`已复制本机 ID：${id}`);
    } catch (_) {
      showToast('复制失败：请手动选中设备 ID');
    }
  }

  function anyOverlayOpen() {
    return Boolean(
      (els.identityPopover && !els.identityPopover.hidden) ||
        (els.accountDrawer && !els.accountDrawer.hidden) ||
        (els.diagnosticsDrawer && !els.diagnosticsDrawer.hidden) ||
        (els.connectedPanel && !els.connectedPanel.hidden) ||
        (els.virtualKeyboard && !els.virtualKeyboard.hidden) ||
        (els.virtualMouse && !els.virtualMouse.hidden),
    );
  }

  function closeTopOverlay() {
    if (els.diagnosticsDrawer && !els.diagnosticsDrawer.hidden) {
      closeDiagnosticsDrawer();
      return true;
    }
    if (els.accountDrawer && !els.accountDrawer.hidden) {
      closeAccountDrawer();
      return true;
    }
    if (els.identityPopover && !els.identityPopover.hidden) {
      closeIdentityPopover();
      return true;
    }
    if (els.virtualKeyboard && !els.virtualKeyboard.hidden) {
      setVirtualKeyboard(false);
      return true;
    }
    if (els.virtualMouse && !els.virtualMouse.hidden) {
      setVirtualMouse(false);
      return true;
    }
    if (els.connectedPanel && !els.connectedPanel.hidden) {
      closePanel();
      return true;
    }
    return false;
  }

  function renderConn() {
    const ctx = state.activeAttempt;
    const connected = Boolean(ctx && ctx.state === 'connected');
    const busy = state.connecting;

    let pillClass = 'pill';
    let pillText = '未连接';
    if (connected) {
      pillClass = 'pill on';
      pillText = `已连接 · ${
        ctx.level === 'turn' ? 'TURN' : ctx.level === 'relay' ? `L3 ${l3PathLabel(ctx)}` : 'P2P'
      }`;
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
      sub =
        ctx.level === 'relay'
          ? `${levelLabel(ctx.level, ctx)} · 本机发起（relay_token → ${l3PathLabel(ctx)} 配对）`
          : `${levelLabel(ctx.level, ctx)} · ${
              ctx.role === 'offerer' ? 'offerer（本机发起）' : 'answerer（应答对端 offer）'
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
      ? factCtx.transport === 'relay'
        ? '发起方（relay_token）'
        : factCtx.role === 'offerer'
          ? 'offerer（发 offer）'
          : 'answerer（回 answer）'
      : '—';
    els.factLevel.textContent = factCtx
      ? levelLabel(factCtx.level, factCtx) + (factCtx.state === 'connecting' ? '（进行中）' : '')
      : '—';
    els.factIce.textContent =
      factCtx && factCtx.transport === 'relay'
        ? '—（WebSocket，无需 ICE）'
        : factCtx && factCtx.pc
          ? factCtx.pc.iceConnectionState || '—'
          : '—';
    els.factDc.textContent =
      factCtx && factCtx.transport === 'relay'
        ? factCtx.relay
          ? `${socketStateLabel(factCtx.relay)} · ${l3PathLabel(factCtx)}`
          : '—'
        : factCtx && factCtx.dc
          ? `${factCtx.dc.readyState} · ${factCtx.dc.label || 'sglink'}`
          : '—';

    els.btnConnect.disabled = busy || Boolean(ctx);
    els.btnDisconnect.disabled = !(busy || ctx);

    // Connection page ↔ full-screen session. The session view is shown while
    // connecting and while connected; failures/ended sessions return to the
    // connection card with the error/note in #conn-sub.
    const sessionVisible = Boolean(ctx) || busy;
    setView(sessionVisible ? 'session' : 'connect');
    if (els.sessionPeerId) {
      els.sessionPeerId.textContent = ctx ? ctx.peerId : state.connectingTarget || '—';
    }
    if (els.connectedStatusLed) {
      els.connectedStatusLed.className = 'status-led ' + (connected ? 'on' : busy ? 'busy' : 'off');
    }
    updateQualityLabel();
    if (els.viewOnlyBadge) els.viewOnlyBadge.hidden = !state.viewOnly;
    if (els.sessionView) els.sessionView.classList.toggle('is-view-only', state.viewOnly);
    updateComposer();
    updateDeviceButtons();
    renderRoleHint();
    updateVideoUi();
  }

  function updateQualityLabel() {
    if (!els.connectionQuality) return;
    const ctx = state.activeAttempt;
    if (ctx && ctx.state === 'connected') {
      const bits = [levelLabel(ctx.level, ctx)];
      if (video.framesDecoded > 0) bits.push(`${video.fps.toFixed(0)} fps`);
      if (video.lastWidth > 0) bits.push(`${video.lastWidth}×${video.lastHeight}`);
      els.connectionQuality.textContent = bits.join(' · ');
    } else if (state.connecting) {
      els.connectionQuality.textContent = state.phase || '连接中…';
    } else {
      els.connectionQuality.textContent = '—';
    }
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
      handleBinaryFrame(ctx, new Uint8Array(data));
      return;
    }
    if (ArrayBuffer.isView(data)) {
      handleBinaryFrame(ctx, new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
      return;
    }
    if (typeof Blob !== 'undefined' && data instanceof Blob) {
      data
        .arrayBuffer()
        .then((buffer) => {
          if (!ctx.closing) handleBinaryFrame(ctx, new Uint8Array(buffer));
        })
        .catch((error) => addLog('warn', '读取二进制消息失败：' + describeError(error)));
      return;
    }
    addLog('in', String(data));
  }

  // -------------------------------------------------------------------------
  // Video (WebCodecs VideoDecoder → <canvas>) + InputEvent over DataChannel
  // -------------------------------------------------------------------------
  //
  // Wire format (mirrors sglink-stream::protocol / sglink-interconnect::channel):
  //   frame   = uleb128(len) || CBOR(LinkMessage)
  //   Media   = {"t":"Media","b":{codec,flags,width,height,pts_ms,payload}}
  //             codec 1 = H.264 Annex-B; flags bit0 = keyframe; payload = bytes
  //   Input   = {"t":"Input","b":<InputEvent>}
  //   InputEvent (internally tagged by "k"):
  //             {"k":"Tap","x":0..1,"y":0..1}
  //             {"k":"Swipe","from_x":..,"from_y":..,"to_x":..,"to_y":..,"duration_ms":..}
  //             {"k":"Key","code":<Android keycode>,"down":true|false}
  //             {"k":"Text","text":"..."}
  //
  // The page has no bundler and CSP allows only same-origin scripts, so the
  // minimal CBOR decoder/encoder is inlined below.

  const CBOR_MAX_DEPTH = 16;
  const textEncoder = new TextEncoder();
  const textDecoder = new TextDecoder();

  function decodeFloat16(half) {
    const sign = half & 0x8000 ? -1 : 1;
    const exponent = (half >> 10) & 0x1f;
    const fraction = half & 0x3ff;
    if (exponent === 0) return sign * 2 ** -14 * (fraction / 1024);
    if (exponent === 31) return fraction ? NaN : sign * Infinity;
    return sign * 2 ** (exponent - 15) * (1 + fraction / 1024);
  }

  // Minimal CBOR decoder: uint / negint / bytes / text / array / map / tag /
  // bool / null / float16/32/64 (enough for LinkMessage + MediaPacket + InputEvent).
  function cborDecode(bytes, start) {
    const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    let pos = start || 0;

    function need(count) {
      if (pos + count > view.length) throw new Error('CBOR 数据不完整');
    }
    function readUint(info) {
      if (info < 24) return info;
      if (info === 24) {
        need(1);
        return view[pos++];
      }
      if (info === 25) {
        need(2);
        const value = (view[pos] << 8) | view[pos + 1];
        pos += 2;
        return value;
      }
      if (info === 26) {
        need(4);
        const value =
          ((view[pos] << 24) | (view[pos + 1] << 16) | (view[pos + 2] << 8) | view[pos + 3]) >>> 0;
        pos += 4;
        return value;
      }
      if (info === 27) {
        need(8);
        const hi =
          ((view[pos] << 24) | (view[pos + 1] << 16) | (view[pos + 2] << 8) | view[pos + 3]) >>> 0;
        const lo =
          ((view[pos + 4] << 24) |
            (view[pos + 5] << 16) |
            (view[pos + 6] << 8) |
            view[pos + 7]) >>>
          0;
        pos += 8;
        return hi * 4294967296 + lo;
      }
      if (info === 31) return -1; // indefinite length
      throw new Error('CBOR 长度字段非法');
    }

    function decode(depth) {
      if (depth > CBOR_MAX_DEPTH) throw new Error('CBOR 嵌套过深');
      need(1);
      const head = view[pos++];
      const major = head >> 5;
      const info = head & 0x1f;
      switch (major) {
        case 0:
          return readUint(info);
        case 1: {
          const length = readUint(info);
          if (length < 0) throw new Error('CBOR 负整数长度非法');
          return -1 - length;
        }
        case 2: {
          const length = readUint(info);
          if (length < 0) {
            const parts = [];
            for (;;) {
              need(1);
              if (view[pos] === 0xff) {
                pos += 1;
                break;
              }
              const chunk = decode(depth + 1);
              if (!(chunk instanceof Uint8Array)) throw new Error('CBOR 字节串分块类型错误');
              parts.push(chunk);
            }
            let total = 0;
            for (const part of parts) total += part.length;
            const out = new Uint8Array(total);
            let offset = 0;
            for (const part of parts) {
              out.set(part, offset);
              offset += part.length;
            }
            return out;
          }
          need(length);
          const out = view.subarray(pos, pos + length);
          pos += length;
          return out;
        }
        case 3: {
          const length = readUint(info);
          if (length < 0) throw new Error('CBOR 文本串不支持不定长');
          need(length);
          const text = new TextDecoder('utf-8', { fatal: true }).decode(
            view.subarray(pos, pos + length),
          );
          pos += length;
          return text;
        }
        case 4: {
          const length = readUint(info);
          if (length < 0) {
            const out = [];
            for (;;) {
              need(1);
              if (view[pos] === 0xff) {
                pos += 1;
                break;
              }
              out.push(decode(depth + 1));
            }
            return out;
          }
          if (length > 1000000) throw new Error('CBOR 数组过长');
          const out = [];
          for (let index = 0; index < length; index += 1) out.push(decode(depth + 1));
          return out;
        }
        case 5: {
          const length = readUint(info);
          if (length < 0) {
            const out = {};
            for (;;) {
              need(1);
              if (view[pos] === 0xff) {
                pos += 1;
                break;
              }
              const key = decode(depth + 1);
              out[typeof key === 'string' ? key : String(key)] = decode(depth + 1);
            }
            return out;
          }
          if (length > 1000000) throw new Error('CBOR map 过长');
          const out = {};
          for (let index = 0; index < length; index += 1) {
            const key = decode(depth + 1);
            out[typeof key === 'string' ? key : String(key)] = decode(depth + 1);
          }
          return out;
        }
        case 6:
          readUint(info);
          return decode(depth + 1);
        case 7:
          if (info === 20) return false;
          if (info === 21) return true;
          if (info === 22 || info === 23) return null;
          if (info === 24) {
            need(1);
            pos += 1;
            return null;
          }
          if (info === 25) {
            need(2);
            const half = (view[pos] << 8) | view[pos + 1];
            pos += 2;
            return decodeFloat16(half);
          }
          if (info === 26) {
            need(4);
            const value = new DataView(view.buffer, view.byteOffset + pos, 4).getFloat32(0);
            pos += 4;
            return value;
          }
          if (info === 27) {
            need(8);
            const value = new DataView(view.buffer, view.byteOffset + pos, 8).getFloat64(0);
            pos += 8;
            return value;
          }
          if (info === 31) throw new Error('CBOR 意外的 break 标记');
          return null;
        default:
          throw new Error(`CBOR major type ${major} 不支持`);
      }
    }

    const value = decode(0);
    return { value, offset: pos };
  }

  // Minimal CBOR encoder: uint / negint / float64 / text / bytes / array / map /
  // bool / null. f32 fields (Tap x/y) are sent as float64; serde/ciborium accept
  // that for Rust `f32` fields. Integers stay integers (u32 code / duration_ms).
  function cborEncode(value) {
    const chunks = [];

    function pushHead(major, number) {
      const base = major << 5;
      if (number < 24) {
        chunks.push(base | number);
      } else if (number < 0x100) {
        chunks.push(base | 24, number);
      } else if (number < 0x10000) {
        chunks.push(base | 25, (number >> 8) & 0xff, number & 0xff);
      } else if (number < 0x100000000) {
        chunks.push(
          base | 26,
          (number >>> 24) & 0xff,
          (number >>> 16) & 0xff,
          (number >>> 8) & 0xff,
          number & 0xff,
        );
      } else {
        const hi = Math.floor(number / 4294967296);
        const lo = number >>> 0;
        chunks.push(
          base | 27,
          (hi >>> 24) & 0xff,
          (hi >>> 16) & 0xff,
          (hi >>> 8) & 0xff,
          hi & 0xff,
          (lo >>> 24) & 0xff,
          (lo >>> 16) & 0xff,
          (lo >>> 8) & 0xff,
          lo & 0xff,
        );
      }
    }

    function pushFloat64(number) {
      const buffer = new ArrayBuffer(9);
      const view = new DataView(buffer);
      view.setUint8(0, 0xfb);
      view.setFloat64(1, number);
      chunks.push(new Uint8Array(buffer));
    }

    function encode(item) {
      if (item === null || item === undefined) {
        chunks.push(0xf6);
        return;
      }
      if (typeof item === 'boolean') {
        chunks.push(item ? 0xf5 : 0xf4);
        return;
      }
      if (typeof item === 'number') {
        if (Number.isInteger(item) && item >= 0 && item <= Number.MAX_SAFE_INTEGER) {
          pushHead(0, item);
          return;
        }
        if (Number.isInteger(item) && item < 0 && item >= -Number.MAX_SAFE_INTEGER) {
          pushHead(1, -1 - item);
          return;
        }
        pushFloat64(item);
        return;
      }
      if (typeof item === 'string') {
        const encoded = textEncoder.encode(item);
        pushHead(3, encoded.length);
        chunks.push(encoded);
        return;
      }
      if (item instanceof Uint8Array) {
        pushHead(2, item.length);
        chunks.push(item);
        return;
      }
      if (Array.isArray(item)) {
        pushHead(4, item.length);
        for (const element of item) encode(element);
        return;
      }
      if (typeof item === 'object') {
        const keys = Object.keys(item);
        pushHead(5, keys.length);
        for (const key of keys) {
          encode(key);
          encode(item[key]);
        }
        return;
      }
      throw new Error('无法 CBOR 编码：' + typeof item);
    }

    encode(value);
    let total = 0;
    for (const chunk of chunks) total += typeof chunk === 'number' ? 1 : chunk.length;
    const out = new Uint8Array(total);
    let offset = 0;
    for (const chunk of chunks) {
      if (typeof chunk === 'number') {
        out[offset] = chunk;
        offset += 1;
      } else {
        out.set(chunk, offset);
        offset += chunk.length;
      }
    }
    return out;
  }

  // uleb128(len) || CBOR(message) — the exact `LinkMessage::to_frame` layout.
  function encodeLinkFrame(message) {
    const body = cborEncode(message);
    const prefix = [];
    let length = body.length;
    do {
      let byte = length & 0x7f;
      length = Math.floor(length / 128);
      if (length > 0) byte |= 0x80;
      prefix.push(byte);
    } while (length > 0);
    const out = new Uint8Array(prefix.length + body.length);
    out.set(prefix, 0);
    out.set(body, prefix.length);
    return out;
  }

  // Inverse of `LinkMessage::to_frame` (strict: exact length, no trailing bytes).
  function parseLinkMessageFrame(input) {
    const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
    let cursor = 0;
    let length = 0;
    let shift = 0;
    for (;;) {
      if (cursor >= bytes.length || shift > 28) throw new Error('帧长度前缀非法');
      const byte = bytes[cursor];
      cursor += 1;
      length += (byte & 0x7f) * 2 ** shift;
      if ((byte & 0x80) === 0) break;
      shift += 7;
    }
    if (length > 256 * 1024) throw new Error('帧超过 256 KiB 上限');
    if (cursor + length !== bytes.length) throw new Error('帧长度与实际字节数不符');
    const decoded = cborDecode(bytes, cursor);
    if (decoded.offset !== bytes.length) throw new Error('CBOR 尾部有多余字节');
    const message = decoded.value;
    if (!message || typeof message !== 'object' || Array.isArray(message)) {
      throw new Error('LinkMessage 不是 CBOR map');
    }
    if (typeof message.t !== 'string') throw new Error('LinkMessage 缺少字符串字段 t');
    return message;
  }

  // SPS NAL (type 7) → `avc1.PPCCLL` from profile_idc / constraint flags / level_idc.
  function codecStringFromAnnexB(bytes) {
    const hex2 = (value) => value.toString(16).padStart(2, '0');
    for (let index = 0; index + 4 < bytes.length; index += 1) {
      if (bytes[index] !== 0 || bytes[index + 1] !== 0) continue;
      let header = -1;
      if (bytes[index + 2] === 1) header = index + 3;
      else if (bytes[index + 2] === 0 && bytes[index + 3] === 1) header = index + 4;
      if (header < 0 || header + 3 >= bytes.length) continue;
      if ((bytes[header] & 0x1f) !== 7) continue;
      return 'avc1.' + hex2(bytes[header + 1]) + hex2(bytes[header + 2]) + hex2(bytes[header + 3]);
    }
    return '';
  }

  const video = {
    decoder: null,
    configured: false,
    configKey: '',
    codec: '',
    generation: 0,
    pumpSeq: 0,
    pumping: 0,
    pending: [],
    packets: 0,
    keyframes: 0,
    chunksDecoded: 0,
    framesDecoded: 0,
    dropped: 0,
    fps: 0,
    frameTimes: [],
    lastWidth: 0,
    lastHeight: 0,
    lastPtsMs: 0,
    lastError: '',
    unsupported: false,
    failed: false,
    unsupportedLogged: false,
    firstFrameAt: 0,
    canvasCtx: null,
    drag: null,
    // Client-side stats for the network page (no host support needed).
    bytesTotal: 0,
    byteWindow: [],
    decodeStarts: new Map(),
    decodeMs: 0,
    decodeSamples: 0,
    lastNetUiAt: 0,
    fitIntrinsic: '',
  };

  function clamp01(value) {
    if (!Number.isFinite(value)) return 0;
    return Math.min(1, Math.max(0, value));
  }

  function roundCoord(value) {
    return Math.round(clamp01(value) * 10000) / 10000;
  }

  function formatCoord(value) {
    return typeof value === 'number' ? value.toFixed(3) : String(value);
  }

  function describeInputEvent(event) {
    if (!event || typeof event !== 'object') return String(event);
    switch (event.k) {
      case 'Tap':
        return `Tap x=${formatCoord(event.x)} y=${formatCoord(event.y)}`;
      case 'Swipe':
        return `Swipe (${formatCoord(event.from_x)}, ${formatCoord(event.from_y)}) → (${formatCoord(event.to_x)}, ${formatCoord(event.to_y)}) · ${event.duration_ms}ms`;
      case 'Key':
        return `Key code=${event.code} ${event.down ? 'down' : 'up'}`;
      case 'Text':
        return `Text ${JSON.stringify(event.text)}`;
      default:
        return JSON.stringify(event);
    }
  }

  function channelReady() {
    return transportReady(state.activeAttempt);
  }

  function closeVideoDecoder() {
    const decoder = video.decoder;
    video.decoder = null;
    video.configured = false;
    if (decoder) {
      try {
        if (decoder.state !== 'closed') decoder.close();
      } catch (_) {
        // already closed
      }
    }
  }

  function updateVideoUi() {
    const stage = els.videoStage;
    const stats = els.videoStats;
    if (!stage || !stats) return;
    const ctx = state.activeAttempt;
    const live = video.framesDecoded > 0;
    const connecting = Boolean(state.connecting || (ctx && ctx.state === 'connecting'));
    let stateName = 'idle';
    let text = '等待远端画面…';
    let placeholderTitle = '等待远端画面…';
    let placeholderText =
      '连接建立后，对方的 H.264 画面会在这里解码显示。点击画面 = Tap，拖动 = Swipe，聚焦后按特殊键 = Key，可打印字符 = Text。';

    if (video.unsupported) {
      stateName = 'fallback';
      text = `WebCodecs 不可用：仅统计收到的 H.264 帧（${video.packets} 帧，关键帧 ${video.keyframes}）`;
      placeholderTitle = 'WebCodecs 不可用（降级：仅显示帧信息）';
      placeholderText = `已收到 ${video.packets} 帧 H.264：${video.lastWidth || '?'}×${video.lastHeight || '?'}，关键帧 ${video.keyframes}，最近 pts ${video.lastPtsMs} ms${video.lastError ? '；' + video.lastError : ''}`;
    } else if (video.failed) {
      stateName = 'error';
      text = `解码错误：${video.lastError || '未知错误'}（等待下一个关键帧重试）`;
    } else if (live) {
      stateName = 'live';
      text = `已解码 ${video.framesDecoded} 帧 · ${video.fps.toFixed(1)} fps · ${video.lastWidth}×${video.lastHeight} · ${video.codec}`;
    } else if (ctx && ctx.state === 'connected') {
      stateName = 'waiting';
      text = video.packets > 0 ? `已收到 ${video.packets} 帧，等待关键帧解码…` : '等待远端画面…（已连接，尚未收到 Media 帧）';
    } else if (connecting) {
      stateName = 'waiting';
      text = '等待连接建立后接收远端画面…';
    }

    stage.dataset.state = stateName;
    stats.textContent = text;
    els.remoteVideo.hidden = !live;
    if (els.videoPlaceholderTitle) els.videoPlaceholderTitle.textContent = placeholderTitle;
    if (els.videoPlaceholderText) els.videoPlaceholderText.textContent = placeholderText;

    // Full-screen overlay while connecting / waiting for the first Media frame.
    const overlayShown = !live && !video.unsupported && !video.failed && (connecting || Boolean(ctx && ctx.state === 'connected'));
    if (els.connectingOverlay) {
      els.connectingOverlay.hidden = !overlayShown;
      if (overlayShown) {
        const target = (ctx && ctx.peerId) || state.connectingTarget || '远端设备';
        if (els.connectingTitle) {
          els.connectingTitle.textContent = connecting ? `正在连接 ${target}…` : `已连接 ${target}，等待远端画面…`;
        }
        if (els.connectingText) {
          els.connectingText.textContent = connecting
            ? state.phase || '准备中…'
            : video.packets > 0
              ? `已收到 ${video.packets} 帧，等待关键帧解码…`
              : '连接已建立，尚未收到 Media 帧';
        }
      }
    }
    els.videoPlaceholder.hidden = live || overlayShown;

    if (live) {
      const intrinsic = `${els.remoteVideo.width}x${els.remoteVideo.height}`;
      if (video.fitIntrinsic !== intrinsic) {
        video.fitIntrinsic = intrinsic;
        fitRemoteCanvas();
      }
    }
    positionVirtualCursor();
    updateNetworkUi();
  }

  /** Client-side stats (frames, bitrate, decode time, buffer, route) for the network page. */
  function updateNetworkUi() {
    const now = performance.now();
    if (video.lastNetUiAt && now - video.lastNetUiAt < 250) return;
    video.lastNetUiAt = now;
    while (video.byteWindow.length && now - video.byteWindow[0].t > 1000) video.byteWindow.shift();
    let bytesInWindow = 0;
    for (const item of video.byteWindow) bytesInWindow += item.bytes;
    const kbps = (bytesInWindow * 8) / 1000;
    const ctx = state.activeAttempt;
    const setText = (node, value) => {
      if (node) node.textContent = value;
    };
    const resolution = video.lastWidth > 0 ? `${video.lastWidth}×${video.lastHeight}` : '—';
    setText(els.netRoute, ctx ? levelLabel(ctx.level, ctx) : '—');
    setText(els.netResolution, resolution);
    setText(els.netFps, video.framesDecoded > 0 ? `${video.fps.toFixed(1)} fps` : '—');
    setText(els.netBitrate, video.packets > 0 ? `${kbps.toFixed(0)} kbps` : '—');
    setText(els.netPackets, video.packets > 0 ? `${video.packets} / ${video.keyframes}` : '—');
    setText(els.netDropped, `${video.dropped}`);
    setText(els.netBuffer, `${video.pending.length} 帧`);
    setText(els.netDecode, video.decodeSamples > 0 ? `${video.decodeMs.toFixed(1)} ms` : '—');
    setText(els.netRtt, '—（未采集）');
    setText(els.videoPageResolution, resolution);
    setText(els.videoPageFps, video.framesDecoded > 0 ? `${video.fps.toFixed(1)} fps` : '—');
    setText(els.videoPageCodec, video.codec || '—');
    setText(els.displayPageResolution, resolution);
    updateQualityLabel();
  }

  function resetVideo() {
    video.generation += 1;
    video.pumping = 0;
    closeVideoDecoder();
    video.pending.length = 0;
    video.configKey = '';
    video.codec = '';
    video.packets = 0;
    video.keyframes = 0;
    video.chunksDecoded = 0;
    video.framesDecoded = 0;
    video.dropped = 0;
    video.fps = 0;
    video.frameTimes = [];
    video.lastWidth = 0;
    video.lastHeight = 0;
    video.lastPtsMs = 0;
    video.lastError = '';
    video.unsupported = false;
    video.failed = false;
    video.unsupportedLogged = false;
    video.firstFrameAt = 0;
    video.drag = null;
    video.bytesTotal = 0;
    video.byteWindow.length = 0;
    video.decodeStarts.clear();
    video.decodeMs = 0;
    video.decodeSamples = 0;
    video.lastNetUiAt = 0;
    video.fitIntrinsic = '';
    const canvas = els.remoteVideo;
    if (canvas) {
      try {
        const context = video.canvasCtx || canvas.getContext('2d');
        if (context) context.clearRect(0, 0, canvas.width, canvas.height);
      } catch (_) {
        // ignore
      }
      canvas.hidden = true;
      canvas.classList.remove('is-dragging');
      canvas.style.width = '';
      canvas.style.height = '';
    }
    if (els.videoPlaceholder) els.videoPlaceholder.hidden = false;
    updateVideoUi();
  }

  function failVideoDecoder(message) {
    video.lastError = message;
    video.failed = true;
    video.configured = false;
    video.configKey = '';
    video.pending.length = 0;
    video.decodeStarts.clear();
    const decoder = video.decoder;
    video.decoder = null;
    if (decoder) {
      try {
        if (decoder.state !== 'closed') decoder.close();
      } catch (_) {
        // already closed
      }
    }
    addLog('error', `${message}（等待下一个关键帧重新配置）`);
    updateVideoUi();
  }

  function onVideoFrame(frame) {
    try {
      const width = frame.displayWidth || frame.codedWidth || 0;
      const height = frame.displayHeight || frame.codedHeight || 0;
      const canvas = els.remoteVideo;
      if (canvas && width > 0 && height > 0) {
        if (canvas.width !== width) canvas.width = width;
        if (canvas.height !== height) canvas.height = height;
        if (!video.canvasCtx) {
          video.canvasCtx = canvas.getContext('2d', { alpha: false }) || canvas.getContext('2d');
        }
        if (video.canvasCtx) {
          video.canvasCtx.drawImage(frame, 0, 0, canvas.width, canvas.height);
          video.framesDecoded += 1;
          video.lastWidth = width;
          video.lastHeight = height;
          const now = performance.now();
          const decodeStarted = video.decodeStarts.get(frame.timestamp);
          if (decodeStarted !== undefined) {
            video.decodeStarts.delete(frame.timestamp);
            const decodeMs = Math.max(0, now - decodeStarted);
            video.decodeSamples += 1;
            video.decodeMs = video.decodeMs === 0 ? decodeMs : video.decodeMs * 0.85 + decodeMs * 0.15;
          }
          if (!video.firstFrameAt) {
            video.firstFrameAt = now;
            addLog(
              'system',
              `视频首帧已解码并显示：${width}×${height}（${video.codec}）；画面上点击/拖动/按键可发送输入。`,
            );
          }
          video.frameTimes.push(now);
          while (video.frameTimes.length > 0 && now - video.frameTimes[0] > 1000) {
            video.frameTimes.shift();
          }
          video.fps = video.frameTimes.length;
        }
      }
    } catch (error) {
      video.lastError = '绘制视频帧失败：' + describeError(error);
      video.failed = true;
      addLog('error', video.lastError);
    } finally {
      try {
        frame.close();
      } catch (_) {
        // already closed
      }
    }
    updateVideoUi();
  }

  async function configureVideoDecoder(item) {
    const generation = video.generation;
    const width = item.width || video.lastWidth || 320;
    const height = item.height || video.lastHeight || 240;
    const candidates = [];
    if (item.codec) candidates.push(item.codec);
    for (const codec of VIDEO_FALLBACK_CODECS) {
      if (!candidates.includes(codec)) candidates.push(codec);
    }

    let chosen = null;
    let lastError = '';
    for (const codec of candidates) {
      const config = {
        codec,
        codedWidth: width,
        codedHeight: height,
        optimizeForLatency: true,
      };
      try {
        const support = await VideoDecoder.isConfigSupported(config);
        if (support && support.supported) {
          chosen = support.config || config;
          break;
        }
        lastError = `isConfigSupported(${codec}) = false`;
      } catch (error) {
        lastError = `isConfigSupported(${codec}) 抛出：${describeError(error)}`;
      }
    }
    if (video.generation !== generation) return false;
    if (!chosen) {
      video.unsupported = true;
      video.lastError = lastError || '没有受支持的 H.264 codec 配置';
      addLog('warn', `WebCodecs H.264 不可用（${lastError}）；降级为帧信息显示。`);
      updateVideoUi();
      return false;
    }

    closeVideoDecoder();
    let decoder;
    try {
      decoder = new VideoDecoder({
        output: (frame) => onVideoFrame(frame),
        error: (error) => failVideoDecoder('VideoDecoder 错误：' + describeError(error)),
      });
      decoder.configure(chosen);
    } catch (error) {
      video.lastError = describeError(error);
      video.failed = true;
      addLog('error', '配置 WebCodecs VideoDecoder 失败：' + describeError(error));
      updateVideoUi();
      return false;
    }
    video.decoder = decoder;
    video.configured = true;
    video.codec = chosen.codec || item.codec || '';
    video.failed = false;
    video.lastError = '';
    addLog(
      'system',
      `WebCodecs VideoDecoder 已配置：${video.codec} · ${width}×${height} · Annex-B（无 description）· optimizeForLatency`,
    );
    updateVideoUi();
    return true;
  }

  async function pumpVideo() {
    if (video.pumping) return;
    const seq = (video.pumpSeq += 1);
    video.pumping = seq;
    try {
      while (video.pumping === seq && video.pending.length > 0) {
        const item = video.pending[0];
        if (!video.configured) {
          if (!item.key) {
            video.pending.shift();
            video.dropped += 1;
            continue;
          }
          const ok = await configureVideoDecoder(item);
          if (video.pumping !== seq) return;
          if (!ok) {
            video.pending.length = 0;
            return;
          }
        }
        video.pending.shift();
        try {
          video.decodeStarts.set(item.timestamp, performance.now());
          video.decoder.decode(
            new EncodedVideoChunk({
              type: item.key ? 'key' : 'delta',
              timestamp: item.timestamp,
              data: item.data,
            }),
          );
          video.chunksDecoded += 1;
        } catch (error) {
          failVideoDecoder('decode() 失败：' + describeError(error));
          video.pending.length = 0;
          return;
        }
      }
    } finally {
      if (video.pumping === seq) video.pumping = 0;
    }
  }

  function handleMediaPacket(ctx, packet) {
    video.packets += 1;
    if (!packet || typeof packet !== 'object') {
      addLog('warn', 'Media 消息缺少 b 字段');
      return;
    }
    const codecId = packet.codec;
    const flags = typeof packet.flags === 'number' ? packet.flags : 0;
    const key = (flags & 1) === 1;
    const width = typeof packet.width === 'number' ? packet.width : 0;
    const height = typeof packet.height === 'number' ? packet.height : 0;
    const ptsMs = typeof packet.pts_ms === 'number' ? packet.pts_ms : 0;
    const payload =
      packet.payload instanceof Uint8Array
        ? packet.payload
        : packet.payload
          ? new Uint8Array(packet.payload)
          : new Uint8Array(0);

    if (codecId !== 1) {
      addLog('warn', `不支持的 Media codec=${codecId}（仅支持 1 = H.264 Annex-B）`);
      updateVideoUi();
      return;
    }
    if (payload.length === 0) {
      addLog('warn', '收到空 Media 负载');
      updateVideoUi();
      return;
    }
    // Client-side throughput sample for the network page (last 1s window).
    video.bytesTotal += payload.length;
    video.byteWindow.push({ t: performance.now(), bytes: payload.length });
    while (video.byteWindow.length > 600) video.byteWindow.shift();
    if (key) video.keyframes += 1;
    if (width > 0) video.lastWidth = width;
    if (height > 0) video.lastHeight = height;
    video.lastPtsMs = ptsMs;

    if (video.packets === 1) {
      addLog(
        'system',
        `收到首帧视频 Media：H.264 Annex-B ${width}×${height}，${key ? '关键帧' : '非关键帧'}，pts=${ptsMs}ms，${payload.length} 字节`,
      );
    }

    if (typeof VideoDecoder === 'undefined') {
      if (!video.unsupported) {
        video.unsupported = true;
        video.lastError = '此浏览器/上下文没有 WebCodecs VideoDecoder';
        if (!video.unsupportedLogged) {
          video.unsupportedLogged = true;
          addLog('warn', '此浏览器没有 WebCodecs VideoDecoder；降级为帧信息显示。');
        }
      }
      updateVideoUi();
      return;
    }

    if (key) {
      const codec = codecStringFromAnnexB(payload) || video.codec || VIDEO_FALLBACK_CODECS[0];
      const configKey = `${codec}/${width}x${height}`;
      if (!(video.decoder && video.configured && video.configKey === configKey)) {
        // New stream / config change: drop anything queued for the old decoder
        // and reconfigure from this keyframe on the next pump.
        closeVideoDecoder();
        video.pending.length = 0;
        video.decodeStarts.clear();
        video.configKey = configKey;
        video.codec = codec;
        video.failed = false;
        video.lastError = '';
      }
    }

    if (!key && !video.decoder && video.pending.length === 0) {
      // Delta before any keyframe (or right after an error): wait for an IDR.
      video.dropped += 1;
      updateVideoUi();
      return;
    }
    if (video.pending.length >= VIDEO_MAX_PENDING) {
      video.dropped += 1;
      video.pending.length = 0;
      video.decodeStarts.clear();
      if (!key) {
        updateVideoUi();
        return;
      }
    }
    video.pending.push({
      key,
      timestamp: Math.round(ptsMs * 1000),
      data: payload,
      codec: video.codec,
      width,
      height,
    });
    updateVideoUi();
    void pumpVideo();
  }

  function handleBinaryFrame(ctx, bytes) {
    let message = null;
    try {
      message = parseLinkMessageFrame(bytes);
    } catch (_error) {
      // Not a LinkMessage frame (e.g. the 8-byte binary sample): keep the old
      // hex preview in the log.
      addLog('in-binary', bytesSummary(bytes));
      return;
    }
    if (message.t === 'Media') {
      handleMediaPacket(ctx, message.b);
      return;
    }
    if (message.t === 'Input') {
      addLog('in-input', describeInputEvent(message.b));
      return;
    }
    addLog('in-binary', bytesSummary(bytes));
  }

  function sendInputEvent(event, description) {
    const ctx = state.activeAttempt;
    if (state.viewOnly) {
      noticeViewOnly();
      return false;
    }
    if (!transportReady(ctx)) {
      addLog(
        'warn',
        ctx && ctx.transport === 'relay'
          ? `${l3CarrierLabel(ctx.relayProto)} 尚未连接，输入事件未发送。`
          : 'DataChannel 尚未打开，输入事件未发送。',
      );
      return false;
    }
    try {
      const frame = encodeLinkFrame({ t: 'Input', b: event });
      sendTransportBinary(ctx, frame);
      addLog('out-input', description || describeInputEvent(event));
      return true;
    } catch (error) {
      addLog('error', '发送输入事件失败：' + describeError(error));
      return false;
    }
  }

  function canvasPoint(clientX, clientY) {
    const rect = els.remoteVideo.getBoundingClientRect();
    const x = rect.width > 0 ? (clientX - rect.left) / rect.width : 0;
    const y = rect.height > 0 ? (clientY - rect.top) / rect.height : 0;
    return { x: clamp01(x), y: clamp01(y) };
  }

  function onCanvasMouseDown(event) {
    if (event.button !== 0) return;
    if (state.viewOnly) {
      noticeViewOnly();
      return;
    }
    if (!channelReady()) return;
    event.preventDefault();
    try {
      els.remoteVideo.focus({ preventScroll: true });
    } catch (_) {
      try {
        els.remoteVideo.focus();
      } catch (_error) {
        // ignore
      }
    }
    const point = canvasPoint(event.clientX, event.clientY);
    video.drag = {
      startX: point.x,
      startY: point.y,
      startedAt: performance.now(),
      lastX: point.x,
      lastY: point.y,
    };
    els.remoteVideo.classList.add('is-dragging');
  }

  function onCanvasMouseMove(event) {
    if (!video.drag) return;
    const point = canvasPoint(event.clientX, event.clientY);
    video.drag.lastX = point.x;
    video.drag.lastY = point.y;
  }

  function onCanvasMouseUp(event) {
    const drag = video.drag;
    if (!drag) return;
    video.drag = null;
    els.remoteVideo.classList.remove('is-dragging');
    if (!channelReady()) return;
    const hasPoint = event && typeof event.clientX === 'number' && typeof event.clientY === 'number';
    const point = hasPoint
      ? canvasPoint(event.clientX, event.clientY)
      : { x: drag.lastX, y: drag.lastY };
    const moved = Math.hypot(point.x - drag.startX, point.y - drag.startY);
    const duration = Math.max(1, Math.round(performance.now() - drag.startedAt));
    if (moved >= SWIPE_MIN_NORMALIZED) {
      sendInputEvent({
        k: 'Swipe',
        from_x: roundCoord(drag.startX),
        from_y: roundCoord(drag.startY),
        to_x: roundCoord(point.x),
        to_y: roundCoord(point.y),
        duration_ms: duration,
      });
    } else {
      sendInputEvent({ k: 'Tap', x: roundCoord(point.x), y: roundCoord(point.y) });
    }
  }

  function onCanvasKeyDown(event) {
    if (!channelReady() || event.isComposing) return;
    if (state.viewOnly) {
      noticeViewOnly();
      return;
    }
    const modifier = event.key === 'Shift' || event.key === 'Control' || event.key === 'Alt' || event.key === 'Meta';
    if (!modifier && (event.ctrlKey || event.metaKey || event.altKey)) return;
    const code = ANDROID_KEYCODES[event.key];
    if (code !== undefined) {
      event.preventDefault();
      sendInputEvent({ k: 'Key', code, down: true }, `Key code=${code} down（${event.key}）`);
      return;
    }
    if (event.key.length === 1) {
      event.preventDefault();
      sendInputEvent({ k: 'Text', text: event.key });
    }
  }

  function onCanvasKeyUp(event) {
    if (!channelReady() || event.isComposing) return;
    if (state.viewOnly) return;
    const code = ANDROID_KEYCODES[event.key];
    if (code === undefined) return;
    event.preventDefault();
    sendInputEvent({ k: 'Key', code, down: false }, `Key code=${code} up（${event.key}）`);
  }

  function sendRemoteTextInput() {
    const text = els.remoteTextInput.value;
    if (text.length === 0) return;
    if (sendInputEvent({ k: 'Text', text })) {
      els.remoteTextInput.value = '';
      updateComposer();
      els.remoteTextInput.focus();
    }
  }

  // -------------------------------------------------------------------------
  // Virtual keyboard / virtual mouse (pure front-end helpers over InputEvent)
  // -------------------------------------------------------------------------

  function onVirtualKeyboardClick(event) {
    const button = event.target && event.target.closest ? event.target.closest('button') : null;
    if (!button || !els.virtualKeyboard || !els.virtualKeyboard.contains(button)) return;
    const action = button.getAttribute('data-key-action');
    if (action === 'shift') {
      state.shift = !state.shift;
      updateKeyboardShift();
      return;
    }
    const keycode = button.getAttribute('data-keycode');
    if (keycode !== null) {
      const code = Number(keycode);
      sendInputEvent({ k: 'Key', code, down: true }, `Key code=${code} down（虚拟键盘）`);
      sendInputEvent({ k: 'Key', code, down: false }, `Key code=${code} up（虚拟键盘）`);
      return;
    }
    const raw = button.getAttribute('data-vkey');
    if (raw !== null) {
      const text = state.shift && /^[a-z]$/.test(raw) ? raw.toUpperCase() : raw;
      sendInputEvent({ k: 'Text', text }, `Text ${JSON.stringify(text)}（虚拟键盘）`);
    }
  }

  function virtualPadPoint(event) {
    const rect = els.virtualMousePad.getBoundingClientRect();
    const x = rect.width > 0 ? (event.clientX - rect.left) / rect.width : 0.5;
    const y = rect.height > 0 ? (event.clientY - rect.top) / rect.height : 0.5;
    return { x: clamp01(x), y: clamp01(y) };
  }

  function onVirtualPadDown(event) {
    if (event.button !== undefined && event.button !== 0) return;
    if (!channelReady()) return;
    if (state.viewOnly) {
      noticeViewOnly();
      return;
    }
    event.preventDefault();
    try {
      els.virtualMousePad.setPointerCapture(event.pointerId);
    } catch (_) {
      // Synthetic events / browsers without pointer capture: fine.
    }
    const point = virtualPadPoint(event);
    state.virtualCursor.x = point.x;
    state.virtualCursor.y = point.y;
    state.virtualDrag = {
      startX: point.x,
      startY: point.y,
      startedAt: performance.now(),
    };
    els.virtualMousePad.classList.add('is-dragging');
    positionVirtualCursor();
  }

  function onVirtualPadMove(event) {
    if (!state.virtualDrag) return;
    const point = virtualPadPoint(event);
    state.virtualCursor.x = point.x;
    state.virtualCursor.y = point.y;
    positionVirtualCursor();
  }

  function onVirtualPadUp(event) {
    const drag = state.virtualDrag;
    if (!drag) return;
    state.virtualDrag = null;
    els.virtualMousePad.classList.remove('is-dragging');
    try {
      els.virtualMousePad.releasePointerCapture(event.pointerId);
    } catch (_) {
      // ignore
    }
    if (!channelReady()) return;
    const point = virtualPadPoint(event);
    state.virtualCursor.x = point.x;
    state.virtualCursor.y = point.y;
    const moved = Math.hypot(point.x - drag.startX, point.y - drag.startY);
    const duration = Math.max(1, Math.round(performance.now() - drag.startedAt));
    if (moved >= SWIPE_MIN_NORMALIZED) {
      sendInputEvent({
        k: 'Swipe',
        from_x: roundCoord(drag.startX),
        from_y: roundCoord(drag.startY),
        to_x: roundCoord(point.x),
        to_y: roundCoord(point.y),
        duration_ms: duration,
      });
    } else {
      sendInputEvent({ k: 'Tap', x: roundCoord(point.x), y: roundCoord(point.y) });
    }
    positionVirtualCursor();
  }

  function sendVirtualMouseTap() {
    if (!channelReady()) return;
    sendInputEvent({
      k: 'Tap',
      x: roundCoord(state.virtualCursor.x),
      y: roundCoord(state.virtualCursor.y),
    });
  }

  function sendText() {
    const ctx = state.activeAttempt;
    if (!transportReady(ctx)) {
      addLog(
        'warn',
        ctx && ctx.transport === 'relay'
          ? `${l3CarrierLabel(ctx && ctx.relayProto)} 尚未连接，消息未发送。`
          : 'DataChannel 尚未打开，消息未发送。',
      );
      return;
    }
    const text = els.messageInput.value;
    if (text.length === 0) return;
    try {
      sendTransportText(ctx, text);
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
    if (!transportReady(ctx)) {
      addLog(
        'warn',
        ctx && ctx.transport === 'relay'
          ? `${l3CarrierLabel(ctx && ctx.relayProto)} 尚未连接，二进制帧未发送。`
          : 'DataChannel 尚未打开，二进制帧未发送。',
      );
      return;
    }
    const payload = new Uint8Array(BINARY_SAMPLE);
    try {
      sendTransportBinary(ctx, payload);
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
    if (els.btnOpenAccount) {
      const name = loggedIn && state.auth.user && state.auth.user.username ? state.auth.user.username : '';
      els.btnOpenAccount.textContent = name || '我的设备';
      els.btnOpenAccount.title = loggedIn ? '查看账号与我的设备' : '登录 / 注册账号，查看我的设备';
    }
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
    if (els.btnCopyId) {
      els.btnCopyId.addEventListener('click', () => {
        void copyOwnId();
      });
    }

    els.peerId.addEventListener('input', renderRoleHint);
    if (els.connectForm) {
      els.connectForm.addEventListener('submit', (event) => {
        event.preventDefault();
        if (!els.btnConnect.disabled) void connectPeer(els.peerId.value);
      });
    }
    els.btnDisconnect.addEventListener('click', () => {
      disconnect('用户断开连接');
    });
    if (els.btnSessionDisconnect) {
      els.btnSessionDisconnect.addEventListener('click', () => {
        disconnect('用户断开连接');
      });
    }
    if (els.forceL3) {
      els.forceL3.addEventListener('change', () => {
        state.forceRelay = Boolean(els.forceL3.checked);
        renderConnectMode();
        addLog(
          'system',
          state.forceRelay
            ? '已勾选「强制走 TCP 中继」：下次连接将跳过 L2 P2P，直接尝试 L3 中继（mxpyrd/WS，回退旧 /relay）。'
            : '已取消「强制走 TCP 中继」：下次连接恢复 L2 P2P → L3 → L4 TURN 顺序。',
        );
        renderRoleHint();
      });
    }
    for (const [button, mode] of [
      [els.modeAuto, 'auto'],
      [els.modeL3, 'l3'],
    ]) {
      if (!button || !els.forceL3) continue;
      button.addEventListener('click', () => {
        const wantL3 = mode === 'l3';
        if (Boolean(els.forceL3.checked) === wantL3) return;
        els.forceL3.checked = wantL3;
        els.forceL3.dispatchEvent(new Event('change', { bubbles: true }));
      });
    }

    // --- redesign v1: theme, identity popover, drawers, panel, widgets ---
    if (els.btnTheme) els.btnTheme.addEventListener('click', toggleTheme);

    if (els.btnOpenIdentity) els.btnOpenIdentity.addEventListener('click', openIdentityPopover);
    if (els.btnHeroIdentity) els.btnHeroIdentity.addEventListener('click', openIdentityPopover);
    if (els.identityClose) els.identityClose.addEventListener('click', closeIdentityPopover);

    if (els.btnOpenAccount) els.btnOpenAccount.addEventListener('click', openAccountDrawer);
    if (els.btnHeroDevices) els.btnHeroDevices.addEventListener('click', openAccountDrawer);
    if (els.accountClose) els.accountClose.addEventListener('click', closeAccountDrawer);
    if (els.accountBackdrop) els.accountBackdrop.addEventListener('click', closeAccountDrawer);

    for (const button of [els.btnOpenDiagnostics, els.btnFootDiagnostics]) {
      if (button) button.addEventListener('click', openDiagnosticsDrawer);
    }
    if (els.diagnosticsClose) els.diagnosticsClose.addEventListener('click', closeDiagnosticsDrawer);
    if (els.diagnosticsBackdrop) els.diagnosticsBackdrop.addEventListener('click', closeDiagnosticsDrawer);

    if (els.panelCollapsedBar) {
      els.panelCollapsedBar.addEventListener('click', () => openPanel('main'));
    }
    if (els.btnSessionPanel) els.btnSessionPanel.addEventListener('click', togglePanel);
    if (els.sessionMenuClose) els.sessionMenuClose.addEventListener('click', closePanel);
    if (els.sessionMenuBack) els.sessionMenuBack.addEventListener('click', () => setPanelPage('main'));

    if (els.sessionViewOnly) {
      els.sessionViewOnly.addEventListener('click', () => setViewOnly(!state.viewOnly));
    }
    if (els.sessionKeyboard) {
      els.sessionKeyboard.addEventListener('click', () => setVirtualKeyboard(!state.virtualKeyboardOpen));
    }
    if (els.sessionMouse) {
      els.sessionMouse.addEventListener('click', () => setVirtualMouse(!state.virtualMouseOpen));
    }
    for (const button of [els.sessionFullscreen, els.btnSessionFullscreen]) {
      if (button) button.addEventListener('click', () => void toggleFullscreen());
    }
    for (const tile of document.querySelectorAll('#connected-panel .session-tile[data-page]')) {
      tile.addEventListener('click', () => {
        const page = tile.getAttribute('data-page');
        if (page === 'diagnostics') {
          openDiagnosticsDrawer();
          return;
        }
        openPanel(page);
      });
    }
    const fixedPointer = $('session-fixed-pointer');
    if (fixedPointer) {
      fixedPointer.addEventListener('click', () => {
        showToast('暂未支持：协议暂无相对鼠标移动事件');
        addLog('warn', '「固定指针」暂未支持：InputEvent 只有 Tap/Swipe/Key/Text，没有相对鼠标移动。');
      });
    }

    if (els.keyboardClose) els.keyboardClose.addEventListener('click', () => setVirtualKeyboard(false));
    if (els.btnOpenVirtualKeyboard) {
      els.btnOpenVirtualKeyboard.addEventListener('click', () => setVirtualKeyboard(true));
    }
    if (els.virtualKeyboard) els.virtualKeyboard.addEventListener('click', onVirtualKeyboardClick);
    if (els.virtualMouseClose) els.virtualMouseClose.addEventListener('click', () => setVirtualMouse(false));
    if (els.virtualMouseTap) els.virtualMouseTap.addEventListener('click', sendVirtualMouseTap);
    if (els.virtualMouseCenter) {
      els.virtualMouseCenter.addEventListener('click', () => {
        state.virtualCursor.x = 0.5;
        state.virtualCursor.y = 0.5;
        positionVirtualCursor();
      });
    }
    if (els.virtualMousePad) {
      els.virtualMousePad.addEventListener('pointerdown', onVirtualPadDown);
      els.virtualMousePad.addEventListener('pointermove', onVirtualPadMove);
      els.virtualMousePad.addEventListener('pointerup', onVirtualPadUp);
      els.virtualMousePad.addEventListener('pointercancel', onVirtualPadUp);
    }

    document.addEventListener('keydown', (event) => {
      if (event.key !== 'Escape' || !anyOverlayOpen()) return;
      if (closeTopOverlay()) {
        event.preventDefault();
        event.stopPropagation();
      }
    }, true);

    document.addEventListener('click', (event) => {
      if (!els.identityPopover || els.identityPopover.hidden) return;
      const target = event.target;
      if (els.identityPopover.contains(target)) return;
      if (els.btnOpenIdentity && els.btnOpenIdentity.contains(target)) return;
      if (els.btnHeroIdentity && els.btnHeroIdentity.contains(target)) return;
      closeIdentityPopover();
    });

    document.addEventListener('fullscreenchange', updateFullscreenUi);
    window.addEventListener('resize', () => {
      fitRemoteCanvas();
      positionVirtualCursor();
    });

    els.btnSend.addEventListener('click', sendText);
    els.btnSendBinary.addEventListener('click', sendBinarySample);
    els.messageInput.addEventListener('input', updateComposer);
    els.remoteTextInput.addEventListener('input', updateComposer);
    els.remoteTextInput.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
        sendRemoteTextInput();
      }
    });
    els.btnSendRemoteText.addEventListener('click', sendRemoteTextInput);
    els.remoteVideo.addEventListener('mousedown', onCanvasMouseDown);
    els.remoteVideo.addEventListener('mousemove', onCanvasMouseMove);
    window.addEventListener('mouseup', onCanvasMouseUp);
    els.remoteVideo.addEventListener('keydown', onCanvasKeyDown);
    els.remoteVideo.addEventListener('keyup', onCanvasKeyUp);
    els.remoteVideo.addEventListener('contextmenu', (event) => event.preventDefault());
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
    initTheme();
    state.ownId = loadOrCreateDeviceId();
    els.deviceId.value = state.ownId;
    if (els.forceL3) els.forceL3.checked = state.forceRelay;
    renderConnectMode();
    wireEvents();
    if (typeof ResizeObserver !== 'undefined' && els.videoStage) {
      const observer = new ResizeObserver(() => {
        fitRemoteCanvas();
        positionVirtualCursor();
      });
      observer.observe(els.videoStage);
    }
    renderAuth();
    renderDevices();
    renderIdentity();
    resetVideo();
    renderConn();
    addLog(
      'system',
      `SgLink Web 客户端已加载（API ${state.apiBase} · 信令 ${state.wsUrl} · ${l3CarrierLabel(state.l3Carrier)} ${state.relayBase}${state.l3Carrier === L3_CARRIER_LEGACY ? '/relay' : MXPYRD_PATH}${state.forceRelay ? ' · 已强制走 L3' : ''}）。`,
    );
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
