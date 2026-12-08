// SPDX-License-Identifier: AGPL-3.0-or-later
// libsglink_napi.so 的 TypeScript 声明（ArkTS 使用）。
export interface DeviceInfo {
  deviceIdHex: string;
  publicKeyHex: string;
  seedHex: string;
}

export interface TicketInfo {
  ticketIdHex: string;
  ticketCborBase64: string;
  expiresAt: number;
}

export const getVersion: () => string;
export const createDevice: () => DeviceInfo;
export const deviceFromSeed: (seedHex: string) => DeviceInfo;
export const sign: (seedHex: string, messageHex: string) => string;
export const showPlatform: () => string;

export const linkOpen: (host: string, port: number) => number;
export const linkClose: (id: number) => number;
export const linkHandshake: (id: number, role: number, deviceIdHex: string, name: string) => number;
export const linkSendClipboard: (id: number, text: string) => number;
export const linkSendNotification: (id: number, app: string, title: string, body: string) => number;
export const linkSendBattery: (id: number, levelPercent: number, charging: boolean) => number;
export const linkSendFile: (id: number, path: string) => number;
export const linkPoll: (id: number, saveDir: string) => string;
