// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink interconnect link (PC side) over TCP.

#include "sglink/link.h"

#include <atomic>
#include <chrono>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <mutex>
#include <string>
#include <string>
#include <thread>

#ifdef _WIN32
#include <windows.h>
#include <shellapi.h>
#endif

#include "rd_log.h"
#include "sglink/control_plane.h"
#include "sglink/ffi_bridge.h"

#ifndef _WIN32
#include <arpa/inet.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

namespace crossdesk::sglink {
namespace {

std::atomic<bool> g_running{false};
std::atomic<int> g_listen_port{0};
std::atomic<bool> g_connected{false};
std::atomic<unsigned long long> g_event_count{0};
std::mutex g_status_mutex;
std::string g_last_event;
std::string g_last_error;
std::deque<std::string> g_log_lines;

// 互联状态/日志的写入（平台无关，Windows 也要用）
void SetStatus(std::string last_event, std::string last_error) {
  std::lock_guard<std::mutex> lock(g_status_mutex);
  if (!last_event.empty()) g_last_event = std::move(last_event);
  g_last_error = std::move(last_error);
}
std::thread g_thread;
std::mutex g_fd_mutex;
int g_active_fd = -1;
std::atomic<bool> g_link_busy{false};
std::string g_last_clipboard;

#ifndef _WIN32
int ConnectTcp(const std::string& host, int port) {
  addrinfo hints{};
  hints.ai_family = AF_UNSPEC;
  hints.ai_socktype = SOCK_STREAM;
  addrinfo* result = nullptr;
  if (::getaddrinfo(host.c_str(), std::to_string(port).c_str(), &hints, &result) != 0) return -1;
  int fd = -1;
  for (addrinfo* it = result; it != nullptr; it = it->ai_next) {
    fd = ::socket(it->ai_family, it->ai_socktype, it->ai_protocol);
    if (fd < 0) continue;
    if (::connect(fd, it->ai_addr, static_cast<socklen_t>(it->ai_addrlen)) == 0) break;
    ::close(fd);
    fd = -1;
  }
  ::freeaddrinfo(result);
  return fd;
}

// Serve one established connection: send the initial events/files, then poll.
// Returns false when the peer dropped (the caller may reconnect/accept again).
bool ServeConnection(int fd, const std::string& device_id) {
  {
    std::lock_guard<std::mutex> lock(g_fd_mutex);
    g_active_fd = fd;
  }
  g_connected.store(true);
  SetStatus("link established", "");
  AppendInterconnectLog("已连接对端");
  LinkSendClipboard(fd, "hello from PC");
  LinkSendNotification(fd, "sglink", "PC linked", "interconnect demo", 0);
  if (const char* send_path = std::getenv("SGLINK_FILE_SEND");
      send_path != nullptr && *send_path != '\0') {
    const int rc = LinkSendFile(fd, send_path);
    LOG_INFO("SgLink link: file send {} -> rc={}", send_path, rc);
  }
  if (const char* recv_dir = std::getenv("SGLINK_FILE_RECV_DIR");
      recv_dir != nullptr && *recv_dir != '\0') {
    std::string saved;
    uint64_t size = 0;
    const int rc = LinkRecvFile(fd, recv_dir, &saved, &size);
    LOG_INFO("SgLink link: file recv -> rc={} path={} size={}", rc, saved, size);
  }
  const int flags = ::fcntl(fd, F_GETFL, 0);
  ::fcntl(fd, F_SETFL, flags | O_NONBLOCK);
  int idle = 0;
  bool peer_alive = true;
  while (g_running.load()) {
    uint32_t kind = 0;
    std::string text;
    int32_t number = 0;
    const int rc = LinkPoll(fd, &kind, &text, &number);
    if (rc == 0) {
      idle = 0;
      g_event_count.fetch_add(1);
      if (kind == 0) {
        LOG_INFO("SgLink link: clipboard from peer: {}", text);
        AppendInterconnectLog("收到剪贴板: " + text.substr(0, 60));
        if (ApplySystemClipboardText(text)) {
          g_last_clipboard = text;  // suppress echo
          LOG_INFO("SgLink link: clipboard applied to system clipboard");
        } else {
          LOG_WARN("SgLink link: clipboard apply failed");
        }
      } else if (kind == 1) {
        LOG_INFO("SgLink link: notification from peer: {}", text);
        AppendInterconnectLog("收到通知: " + text.substr(0, 60));
        ReportSessionAudit("phone_notification", "phone", text);
      } else if (kind == 2) {
        LOG_INFO("SgLink link: battery from peer: level={} charging={}",
                 number < 0 ? -number : number, number > 0);
        AppendInterconnectLog("电量: " + std::to_string(number < 0 ? -number : number) + "%");
      } else if (text.rfind("FileChunk", 0) == 0) {
        LOG_DEBUG("SgLink link: file chunk");
      } else {
        LOG_INFO("SgLink link: event from peer: {}", text.substr(0, 200));
      }
    } else if (rc == 1) {
      if (++idle % 50 == 0) LOG_INFO("SgLink link: waiting for peer events");
    } else if (rc == 2) {
      LOG_WARN("SgLink link: peer closed the link");
      peer_alive = false;
      break;
    } else {
      LOG_WARN("SgLink link: link error, rc={}", rc);
      peer_alive = false;
      break;
    }
    PublishLocalClipboardIfChanged();
    std::this_thread::sleep_for(std::chrono::milliseconds(500));
  }
  {
    std::lock_guard<std::mutex> lock(g_fd_mutex);
    if (g_active_fd == fd) g_active_fd = -1;
  }
  g_connected.store(false);
  if (device_id.empty()) LOG_DEBUG("SgLink link: session ended");
  ::close(fd);
  return peer_alive && !g_running.load();
}

// Dial mode: connect, handshake as initiator, serve, report whether to reconnect.
bool ServeOnce(const std::string& host, int port) {
  const int fd = ConnectTcp(host, port);
  if (fd < 0) {
    LOG_WARN("SgLink link: cannot connect to {}:{}", host, port);
    return false;
  }
  const std::string device_id = LocalDeviceId();
  if (LinkHandshake(fd, device_id, "sglink-pc") != 0) {
    LOG_WARN("SgLink link: handshake with {}:{} failed", host, port);
    ::close(fd);
    return false;
  }
  LOG_INFO("SgLink link: connected to {}:{} ({}), handshake ok", host, port, device_id);
  return ServeConnection(fd, device_id);
}

// Listen mode: accept phone-initiated links (PC reachable, phone dials in).
void RunListener(int port) {
  const int listen_fd = ::socket(AF_INET, SOCK_STREAM, 0);
  if (listen_fd < 0) {
    LOG_WARN("SgLink link: listener socket() failed");
    g_link_busy.store(false);
    return;
  }
  int reuse = 1;
  ::setsockopt(listen_fd, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse));
  sockaddr_in addr{};
  addr.sin_family = AF_INET;
  addr.sin_port = htons(static_cast<uint16_t>(port));
  addr.sin_addr.s_addr = htonl(INADDR_ANY);
  if (::bind(listen_fd, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) != 0 ||
      ::listen(listen_fd, 4) != 0) {
    LOG_WARN("SgLink link: listener bind/listen on {} failed", port);
    ::close(listen_fd);
    g_link_busy.store(false);
    return;
  }
  LOG_INFO("SgLink link: listening for phones on tcp/{}", port);
  g_listen_port.store(port);
  AppendInterconnectLog("互联监听已启动: TCP " + std::to_string(port));
  EnsureFirewallAllowed();
  const std::string device_id = LocalDeviceId();
  while (g_running.load()) {
    sockaddr_in peer{};
    socklen_t peer_len = sizeof(peer);
    const int fd = ::accept(listen_fd, reinterpret_cast<sockaddr*>(&peer), &peer_len);
    if (fd < 0) {
      if (g_running.load()) std::this_thread::sleep_for(std::chrono::milliseconds(200));
      continue;
    }
    char text[INET_ADDRSTRLEN] = {0};
    ::inet_ntop(AF_INET, &peer.sin_addr, text, sizeof(text));
    LOG_INFO("SgLink link: incoming link from {}:{}", text, ntohs(peer.sin_port));
    if (LinkHandshakeResponder(fd, device_id, "sglink-pc") != 0) {
      LOG_WARN("SgLink link: responder handshake with {} failed", text);
      ::close(fd);
      continue;
    }
    LOG_INFO("SgLink link: inbound handshake ok ({})", text);
    ServeConnection(fd, device_id);
  }
  ::close(listen_fd);
  g_listen_port.store(0);
  g_link_busy.store(false);
}

void RunLink(std::string host, int port) {
  if (g_link_busy.exchange(true)) return;
  g_running.store(true);
  int attempt = 0;
  while (g_running.load()) {
    const bool clean_exit = ServeOnce(host, port);
    if (!g_running.load() || clean_exit) break;
    ++attempt;
    const int delay = std::min(30, 2 * attempt);
    LOG_INFO("SgLink link: disconnected, reconnecting in {}s (attempt {})", delay, attempt);
    for (int waited = 0; waited < delay * 10 && g_running.load(); ++waited) {
      std::this_thread::sleep_for(std::chrono::milliseconds(100));
    }
  }
  g_link_busy.store(false);
}

#endif

}  // namespace

void StartLinkListener(int port) {
#ifndef _WIN32
  if (g_link_busy.exchange(true)) return;
  g_running.store(true);
  g_thread = std::thread([port] { RunListener(port); });
  g_thread.detach();
#else
  (void)port;
#endif
}

void ConnectToPeer(const std::string& host, int port) {
#ifndef _WIN32
  if (g_link_busy.load()) return;
  g_running.store(true);
  g_thread = std::thread([host, port] { RunLink(host, port); });
  g_thread.detach();
#else
  (void)host;
  (void)port;
#endif
}

void StartInterconnectLink() {
#ifndef _WIN32
  // 默认开启“互联监听”（手机可直接连入），无需环境变量；
  // 设 SGLINK_LINK_LISTEN=0 可关闭（只做外拨 SGLINK_LINK_PEER）。
  const char* listen_env = std::getenv("SGLINK_LINK_LISTEN");
  const bool listen_disabled = listen_env != nullptr && std::string(listen_env) == "0";
  const char* peer = std::getenv("SGLINK_LINK_PEER");
  const bool has_peer = peer != nullptr && *peer != '\0';
  if (!listen_disabled) {
    int port = 19222;  // 与手机 App 默认端口一致
    if (const char* configured = std::getenv("SGLINK_LINK_PORT")) {
      const int parsed = std::atoi(configured);
      if (parsed > 0 && parsed < 65536) port = parsed;
    }
    StartLinkListener(port);
    if (!has_peer) return;
  }
  if (!has_peer) return;
  if (g_running.exchange(true)) return;
  std::string value(peer);
  const auto colon = value.rfind(':');
  std::string host = value.substr(0, colon);
  int port = 19176;
  if (colon != std::string::npos) {
    const int parsed = std::atoi(value.c_str() + colon + 1);
    if (parsed > 0 && parsed < 65536) port = parsed;
  }
  if (host.empty()) host = "127.0.0.1";
  ConnectToPeer(host, port);
#else
  LOG_INFO("SgLink link: Windows implementation pending");
#endif
}

void PublishLocalClipboardIfChanged() {
  std::string current;
  if (!ReadSystemClipboardText(current)) return;
  if (current == g_last_clipboard) return;
  const bool first = g_last_clipboard.empty();
  g_last_clipboard = current;
  if (current.empty()) return;  // never push an empty/cleared clipboard
  std::lock_guard<std::mutex> lock(g_fd_mutex);
  if (g_active_fd < 0) return;
  if (LinkSendClipboard(g_active_fd, current) != 0) return;
  LOG_INFO("SgLink link: {} clipboard to peer ({} bytes)",
           first ? "published initial" : "published changed", current.size());
}

void PublishClipboardToPeers(const std::string& text) {
  std::lock_guard<std::mutex> lock(g_fd_mutex);
  if (g_active_fd < 0) return;
  if (LinkSendClipboard(g_active_fd, text) != 0) {
    LOG_WARN("SgLink link: failed to publish clipboard ({} bytes)", text.size());
  }
}

InterconnectStatus GetInterconnectStatus() {
  InterconnectStatus status;
  status.listening = g_listen_port.load() > 0;
  status.listen_port = g_listen_port.load();
  status.connected = g_connected.load();
  status.event_count = g_event_count.load();
  std::lock_guard<std::mutex> lock(g_status_mutex);
  status.last_event = g_last_event;
  status.last_error = g_last_error;
  return status;
}

std::vector<std::string> GetInterconnectLog() {
  std::lock_guard<std::mutex> lock(g_status_mutex);
  return std::vector<std::string>(g_log_lines.begin(), g_log_lines.end());
}

void AppendInterconnectLog(const std::string &line) {
  std::lock_guard<std::mutex> lock(g_status_mutex);
  g_log_lines.push_back(line);
  while (g_log_lines.size() > 50) g_log_lines.pop_front();
  SetStatus(line, "");
}

bool EnsureFirewallAllowed() {
#ifdef _WIN32
  // 弹出 UAC 提权窗口执行 netsh（用户点「是」后生效）；不再使用 CreateProcess+A 版本
  // （中文规则名在 ANSI 转换后可能产生非法参数，且无法提权）。
  AppendInterconnectLog("正在请求管理员权限以放行防火墙 TCP 19222 ...");
  HINSTANCE result = ShellExecuteW(nullptr, L"runas", L"cmd.exe",
                                   L"/c netsh advfirewall firewall add rule name=\"SgLink TCP 19222\" "
                                   L"dir=in action=allow protocol=TCP localport=19222 profile=any",
                                   nullptr, SW_HIDE);
  const INT_PTR code = reinterpret_cast<INT_PTR>(result);
  if (code <= 32) {
    if (code == SE_ERR_ACCESSDENIED || code == 5) {
      AppendInterconnectLog("已取消管理员授权：请右键「以管理员身份运行」客户端，或手动执行 netsh 放行 TCP 19222");
    } else {
      AppendInterconnectLog("防火墙放行失败（错误码 " + std::to_string(static_cast<long long>(code)) +
                            "）：请手动以管理员 PowerShell 执行 netsh 放行 TCP 19222");
    }
    return false;
  }
  AppendInterconnectLog("已提交防火墙放行请求（UAC），若已点「是」则 TCP 19222 已放行");
  return true;
#else
  return true;  // Linux/macOS 无此需求
#endif
}

void StopInterconnectLink() { g_running.store(false); }

}  // namespace crossdesk::sglink
