// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink interconnect link (PC side): TCP + Rust channel handshake/events.
#ifndef SGLINK_DESKTOP_LINK_H_
#define SGLINK_DESKTOP_LINK_H_

#include <string>
#include <vector>

namespace crossdesk::sglink {

/// 互联链路运行状态（供 UI 面板展示）。
struct InterconnectStatus {
  /// 监听是否已启动。
  bool listening = false;
  /// 监听端口（0 表示未监听）。
  int listen_port = 0;
  /// 是否已建立到手机/对端的链路。
  bool connected = false;
  /// 最近一次事件摘要（例如 "clipboard 12 bytes"）。
  std::string last_event;
  /// 累计收发事件数。
  unsigned long long event_count = 0;
  /// 最近错误（空表示正常）。
  std::string last_error;
};

/// 读取当前互联状态（线程安全快照）。
InterconnectStatus GetInterconnectStatus();

/// 最近事件日志（最多 50 条，新的在后）。
std::vector<std::string> GetInterconnectLog();

/// 尝试自动放行 Windows 防火墙（仅 Windows；返回 true 表示已放行或无需放行）。
bool EnsureFirewallAllowed(bool interactive = true);

/// 关闭一个链路 socket 句柄（POSIX 为 fd，Windows 为 SOCKET）。
void LinkCloseHandle(int handle);

/// 记录一条 UI 可见的互联日志。
void AppendInterconnectLog(const std::string &line);

/// Listen for inbound phone links on `port` (PC as server side).
void StartLinkListener(int port);

/// Connect to a discovered phone (host/port) if no link is active yet.
void ConnectToPeer(const std::string &host, int port);

/// Start an outbound interconnect link when `SGLINK_LINK_PEER=host:port` is set.
///
/// Connects over TCP, performs the Rust handshake, sends a clipboard and a
/// notification event, then logs received events (battery/notification/...).
void StartInterconnectLink();

/// Apply text to the local system clipboard (implemented in the GUI layer, which owns SDL).
bool ApplySystemClipboardText(const std::string &text);

/// Read the system clipboard (implemented in the GUI layer, which owns SDL).
bool ReadSystemClipboardText(std::string &text);

/// Poll the system clipboard and publish changes to the linked phone.
void PublishLocalClipboardIfChanged();

/// Push a clipboard change from this PC to the linked phone (no-op without link).
void PublishClipboardToPeers(const std::string &text);

/// Stop the link thread (best effort).
void StopInterconnectLink();

}  // namespace crossdesk::sglink

#endif  // SGLINK_DESKTOP_LINK_H_
