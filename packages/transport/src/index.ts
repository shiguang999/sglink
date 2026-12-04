/**
 * `@sglink/transport` —— 传输层。
 *
 * 对上层只暴露 {@link Transport} 接口与 {@link PathManager}：
 * 上层永远不需要知道数据是走局域网、打洞还是中继。
 */

export * from './transport.js';
export * from './websocket.js';
export * from './paths.js';
