/**
 * 浏览器控制端 UI（PRD FR-8）。
 *
 * 这一层只做三件事：读用户输入、把画面画到 canvas、把键鼠事件转成协议消息。
 * 所有协议与加密逻辑在 `@sglink/protocol` 与 `controller.ts` 里。
 */

import {
  Identity,
  deviceIdToBase32,
  deviceIdFromBase32,
  fromBase64Url,
  toBase64Url,
} from '@sglink/protocol';

import { RemoteController, type KnownDevice } from './controller.js';

const $ = <T extends HTMLElement>(id: string): T => {
  const element = document.getElementById(id);
  if (element === null) throw new Error(`missing element #${id}`);
  return element as T;
};

/** 本机身份：优先从 localStorage 读，没有则生成并保存。 */
function loadIdentity(): Identity {
  const stored = localStorage.getItem('sglink.identity');
  if (stored !== null) {
    try {
      return Identity.fromPrivateKey(fromBase64Url(stored));
    } catch {
      // 存储损坏，重新生成
    }
  }
  const identity = Identity.generate();
  localStorage.setItem('sglink.identity', toBase64Url(identity.privateKey));
  return identity;
}

const identity = loadIdentity();
const selfIdBase32 = deviceIdToBase32(identity.id);

/** 当前控制器。 */
let controller: RemoteController | null = null;

/** 画面尺寸（用于坐标归一化）。 */
let frameWidth = 0;
let frameHeight = 0;

// ---------------------------------------------------------------------------
// 连接面板
// ---------------------------------------------------------------------------

$('self-id').textContent = selfIdBase32;

$('copy-id').addEventListener('click', async () => {
  try {
    await navigator.clipboard.writeText(selfIdBase32);
    $('copy-id').textContent = '已复制';
    setTimeout(() => ($('copy-id').textContent = '复制'), 1500);
  } catch {
    // 剪贴板不可用时选中文本让用户手动复制
    const range = document.createRange();
    range.selectNodeContents($('self-id'));
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
  }
});

$('connect').addEventListener('click', () => void doConnect());

async function doConnect(): Promise<void> {
  const errorBox = $('connect-error');
  errorBox.hidden = true;
  const button = $<HTMLButtonElement>('connect');
  button.disabled = true;

  try {
    const peerBase32 = $<HTMLInputElement>('peer-id').value.trim();
    const peerKeyText = $<HTMLInputElement>('peer-key').value.trim();
    const signalUrl = $<HTMLInputElement>('signal-url').value.trim();
    const allowControl = $<HTMLInputElement>('allow-control').checked;
    const quality = $<HTMLSelectElement>('quality').value as 'smooth' | 'balanced' | 'sharp';

    const peerId = deviceIdFromBase32(peerBase32);
    if (peerId === null) {
      throw new Error('设备标识格式不正确（应为 26 位小写字母与数字）');
    }
    let peerKey: Uint8Array;
    try {
      peerKey = fromBase64Url(peerKeyText);
    } catch {
      throw new Error('公钥格式不正确（应为 base64url）');
    }
    if (peerKey.length !== 32) {
      throw new Error(`公钥长度应为 32 字节，实际 ${peerKey.length}`);
    }

    const device: KnownDevice = {
      idHex: Array.from(peerId, (b) => b.toString(16).padStart(2, '0')).join(''),
      publicKey: peerKey,
      name: peerBase32.slice(0, 8),
    };

    controller = new RemoteController({
      signalUrl,
      identity,
      name: '浏览器控制端',
      log: (message) => console.debug('[sglink]', message),
    });

    controller.on('status', (status) => {
      $('status-text').textContent = status.message;
      const badge = $('path-badge');
      badge.textContent = pathLabel(status.path);
      badge.className = `badge ${status.path}`;
      $('stat-rtt').textContent = status.rtt > 0 ? `${status.rtt} ms` : '—';
      $('stat-fps').textContent = status.fps > 0 ? `${status.fps} fps` : '—';
      $('stat-bytes').textContent = formatBytes(status.bytesIn);
    });

    controller.on('frame', (bitmap) => {
      drawFrame(bitmap);
    });

    controller.on('error', (error) => {
      $('status-text').textContent = `错误：${error.message}`;
    });

    controller.on('closed', () => {
      showConnectPanel();
    });

    await controller.connectSignal();
    await controller.connect(device, { control: allowControl, quality });

    $('peer-name').textContent = device.name;
    showSessionPanel();
  } catch (e) {
    errorBox.textContent = explainError(e as Error);
    errorBox.hidden = false;
  } finally {
    button.disabled = false;
  }
}

/** 把技术错误翻成人话（PRD FR-2.6）。 */
function explainError(error: Error): string {
  const text = error.message;
  if (text.includes('超时') || text.includes('timeout')) {
    return `${text}\n可能原因：对方未上线、信令服务器地址不正确，或网络阻止了连接。请确认双方都在线且信令地址可达。`;
  }
  if (text.includes('信令')) {
    return `${text}\n请检查信令服务器地址是否正确、服务是否已启动。`;
  }
  if (text.includes('中继')) {
    return `${text}\n可能原因：对方已离线，或中继房间已过期。请重新连接。`;
  }
  if (text.includes('握手')) {
    return `${text}\n可能原因：对方公钥与配对记录不一致（可能被替换）。请重新核对公钥后再试。`;
  }
  return text;
}

// ---------------------------------------------------------------------------
// 画面
// ---------------------------------------------------------------------------

const canvas = $<HTMLCanvasElement>('screen');
const context = canvas.getContext('2d', { alpha: false });

function drawFrame(bitmap: ImageBitmap): void {
  if (context === null) return;
  if (canvas.width !== bitmap.width || canvas.height !== bitmap.height) {
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
  }
  frameWidth = bitmap.width;
  frameHeight = bitmap.height;
  context.drawImage(bitmap, 0, 0);
  bitmap.close();
  $('overlay').hidden = true;
}

// ---------------------------------------------------------------------------
// 输入映射（PRD FR-4.5）
// ---------------------------------------------------------------------------

/** 把鼠标事件坐标转成归一化 [0,1]。 */
function normalize(event: MouseEvent): { x: number; y: number } {
  const rect = canvas.getBoundingClientRect();
  const x = (event.clientX - rect.left) / Math.max(1, rect.width);
  const y = (event.clientY - rect.top) / Math.max(1, rect.height);
  return { x: clamp01(x), y: clamp01(y) };
}

canvas.addEventListener('mousemove', (event) => {
  if (controller === null) return;
  const { x, y } = normalize(event);
  controller.sendMouse({ type: 'move', x, y });
});

canvas.addEventListener('mousedown', (event) => {
  if (controller === null) return;
  event.preventDefault();
  canvas.focus();
  const { x, y } = normalize(event);
  controller.sendMouse({ type: 'down', x, y, button: mouseButton(event.button) });
});

canvas.addEventListener('mouseup', (event) => {
  if (controller === null) return;
  event.preventDefault();
  const { x, y } = normalize(event);
  controller.sendMouse({ type: 'up', x, y, button: mouseButton(event.button) });
});

canvas.addEventListener('contextmenu', (event) => event.preventDefault());

canvas.addEventListener(
  'wheel',
  (event) => {
    if (controller === null) return;
    event.preventDefault();
    // 按"格数"发送：Windows 一格是 120，向上为正
    const notches = -Math.sign(event.deltaY) * Math.max(1, Math.round(Math.abs(event.deltaY) / 100));
    controller.sendMouse({ type: 'wheel', x: 0, y: 0, delta: notches });
  },
  { passive: false },
);

canvas.addEventListener('keydown', (event) => {
  if (controller === null) return;
  // 让浏览器快捷键（Ctrl+W 等）正常工作，但拦截会影响注入的组合
  if (event.code === 'F5' || (event.ctrlKey && event.code === 'KeyW')) return;
  event.preventDefault();
  controller.sendKey({ type: 'down', code: event.code });
});

canvas.addEventListener('keyup', (event) => {
  if (controller === null) return;
  event.preventDefault();
  controller.sendKey({ type: 'up', code: event.code });
});

canvas.addEventListener('paste', (event) => {
  if (controller === null) return;
  const text = event.clipboardData?.getData('text');
  if (text !== undefined && text.length > 0) {
    event.preventDefault();
    controller.sendText(text);
  }
});

function mouseButton(button: number): number {
  switch (button) {
    case 0:
      return 1; // 左
    case 1:
      return 4; // 中
    case 2:
      return 2; // 右
    default:
      return 1;
  }
}

// ---------------------------------------------------------------------------
// 工具栏
// ---------------------------------------------------------------------------

$('disconnect').addEventListener('click', () => {
  controller?.disconnect();
  controller = null;
  showConnectPanel();
});

$('toggle-fullscreen').addEventListener('click', async () => {
  const wrap = $('screen-wrap');
  if (document.fullscreenElement !== null) {
    await document.exitFullscreen();
  } else {
    await wrap.requestFullscreen();
  }
});

// ---------------------------------------------------------------------------
// 视图切换
// ---------------------------------------------------------------------------

function showSessionPanel(): void {
  $('connect-panel').hidden = true;
  $('session-panel').hidden = false;
  canvas.focus();
}

function showConnectPanel(): void {
  $('session-panel').hidden = true;
  $('connect-panel').hidden = false;
  $('overlay').hidden = false;
}

// ---------------------------------------------------------------------------
// 工具
// ---------------------------------------------------------------------------

function clamp01(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.min(1, Math.max(0, value));
}

function pathLabel(path: string): string {
  switch (path) {
    case 'lan':
      return '局域网直连';
    case 'direct':
      return '公网直连';
    case 'relay':
      return '中继转发';
    default:
      return '—';
  }
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

// 预填上次使用的信令地址
const lastSignal = localStorage.getItem('sglink.signal');
if (lastSignal !== null) {
  $<HTMLInputElement>('signal-url').value = lastSignal;
}
$<HTMLInputElement>('signal-url').addEventListener('change', (event) => {
  localStorage.setItem('sglink.signal', (event.target as HTMLInputElement).value);
});

// 支持 URL 参数预填（便于生成一次性连接链接）
const params = new URLSearchParams(location.search);
const peerParam = params.get('peer');
if (peerParam !== null) $<HTMLInputElement>('peer-id').value = peerParam;
const keyParam = params.get('key');
if (keyParam !== null) $<HTMLInputElement>('peer-key').value = keyParam;
const signalParam = params.get('signal');
if (signalParam !== null) $<HTMLInputElement>('signal-url').value = signalParam;
