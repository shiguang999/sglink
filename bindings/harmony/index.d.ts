// SPDX-License-Identifier: AGPL-3.0-or-later
// ArkTS 侧类型声明（M1 骨架，与 src/napi_shim.cpp 对应）
export const getVersion: () => string;
export const createDevice: () => string;

export interface DeviceInfo {
  deviceIdHex: string;
  publicKeyHex: string;
  seedHex: string;
}

export function linkOpen(host: string, port: number): number;
export function linkClose(id: number): number;
export function linkHandshake(id: number, role: number, deviceIdHex: string, name: string): number;
export function linkSendClipboard(id: number, text: string): number;
export function linkSendNotification(id: number, app: string, title: string, body: string): number;
export function linkSendBattery(id: number, levelPercent: number, charging: boolean): number;
export function linkSendFile(id: number, path: string): number;
export function linkPoll(id: number, saveDir: string): string | null;
