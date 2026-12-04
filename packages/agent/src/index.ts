/**
 * `@sglink/agent` —— 被控端能力。
 *
 * - {@link ScreenCapture}：ffmpeg 抓屏 → MJPEG 帧
 * - {@link InputInjector}：SendInput 注入（PowerShell / C# 后端）
 * - {@link FileTransfer}：文件收发（见 files.ts）
 * - {@link ClipboardBridge}：剪贴板同步（见 clipboard.ts）
 */

export * from './capture.js';
export * from './input.js';
export * from './files.js';
export * from './clipboard.js';
