/**
 * `@sglink/protocol` —— SgLink 协议内核。
 *
 * 纯函数 + 纯数据，不依赖 Node 专有 API（`Buffer` 仅用于 base64/hex 编解码，
 * 在浏览器由 bundler 注入 polyfill）。这保证协议层可以在 Node、Electron
 * 主进程、Electron 渲染进程与浏览器里跑同一份代码。
 */

export * from './encoding.js';
export * from './emitter.js';
export * from './errors.js';
export * from './frame.js';
export * from './envelope.js';
export * from './identity.js';
export * from './pairing.js';
export * from './crypto.js';
export * from './messages.js';
