// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink LAN discovery service (PC side).

#include "sglink/discovery.h"

#include <atomic>
#include <chrono>
#include <cstdlib>
#include <mutex>
#include <set>
#include <string>
#include <thread>

#include "rd_log.h"
#include "sglink/ffi_bridge.h"
#include "sglink/link.h"

#ifndef _WIN32
#include <arpa/inet.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

namespace crossdesk::sglink {
namespace {

std::atomic<bool> g_running{false};
std::thread g_thread;

#ifndef _WIN32
std::string LocalName() {
  const char* host = std::getenv("HOSTNAME");
  return host != nullptr && *host != '\0' ? host : "sglink-pc";
}

void RunDiscovery(unsigned port) {
  const int fd = ::socket(AF_INET, SOCK_DGRAM, 0);
  if (fd < 0) {
    LOG_WARN("SgLink discovery: socket() failed");
    return;
  }
  int reuse = 1;
  ::setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse));
  int broadcast = 1;
  ::setsockopt(fd, SOL_SOCKET, SO_BROADCAST, &broadcast, sizeof(broadcast));
  sockaddr_in local{};
  local.sin_family = AF_INET;
  local.sin_port = htons(static_cast<uint16_t>(port));
  local.sin_addr.s_addr = htonl(INADDR_ANY);
  if (::bind(fd, reinterpret_cast<sockaddr*>(&local), sizeof(local)) != 0) {
    LOG_WARN("SgLink discovery: bind udp/{} failed", port);
    ::close(fd);
    return;
  }
  const int flags = ::fcntl(fd, F_GETFL, 0);
  ::fcntl(fd, F_SETFL, flags | O_NONBLOCK);

  sockaddr_in target{};
  target.sin_family = AF_INET;
  target.sin_port = htons(static_cast<uint16_t>(port));
  target.sin_addr.s_addr = htonl(INADDR_BROADCAST);

  const std::string device_id = LocalDeviceId();
  const std::string payload = DiscoveryEncode(0 /* PC */, device_id, LocalName(),
                                              static_cast<uint16_t>(port));
  std::set<std::string> seen;
  unsigned link_port = 0;
  if (const char* listen_env = std::getenv("SGLINK_LINK_LISTEN");
      listen_env != nullptr && std::string(listen_env) == "1") {
    link_port = port;
    if (const char* configured = std::getenv("SGLINK_LINK_PORT")) {
      const int parsed = std::atoi(configured);
      if (parsed > 0 && parsed < 65536) link_port = static_cast<unsigned>(parsed);
    }
    StartLinkListener(static_cast<int>(link_port));
  }
  if (link_port != 0) {
    LOG_INFO("SgLink discovery: broadcasting as {} on udp/{} (interconnect tcp/{})", device_id,
             port, link_port);
  } else {
    LOG_INFO("SgLink discovery: broadcasting as {} on udp/{}", device_id, port);
  }
  auto last_announce = std::chrono::steady_clock::now() - std::chrono::seconds(10);
  while (g_running.load()) {
    const auto now = std::chrono::steady_clock::now();
    if (!payload.empty() && now - last_announce >= std::chrono::seconds(3)) {
      ::sendto(fd, payload.data(), payload.size(), 0, reinterpret_cast<sockaddr*>(&target),
               sizeof(target));
      last_announce = now;
    }
    char buffer[2048];
    for (int i = 0; i < 8; ++i) {
      sockaddr_in from{};
      socklen_t from_len = sizeof(from);
      const ssize_t len = ::recvfrom(fd, buffer, sizeof(buffer), 0,
                                     reinterpret_cast<sockaddr*>(&from), &from_len);
      if (len <= 0) break;
      uint32_t role = 0;
      uint16_t peer_port = 0;
      std::string peer_id;
      std::string peer_name;
      if (!DiscoveryDecode(std::string(buffer, static_cast<size_t>(len)), &role, &peer_id,
                           &peer_name, &peer_port)) {
        continue;
      }
      if (peer_id == device_id) continue;
      if (seen.insert(peer_id).second) {
        char addr_text[INET_ADDRSTRLEN] = {0};
        ::inet_ntop(AF_INET, &from.sin_addr, addr_text, sizeof(addr_text));
        LOG_INFO("SgLink discovery: found {} '{}' (role={}, port={}, addr={})", peer_id,
                 peer_name, role == 0 ? "pc" : "phone", peer_port, addr_text);
        const char* autolink = std::getenv("SGLINK_AUTOLINK");
        const char* listen_mode = std::getenv("SGLINK_LINK_LISTEN");
        const bool listen_dial = listen_mode != nullptr && std::string(listen_mode) == "1";
        if (!listen_dial && role == 1 && peer_port > 0 && autolink != nullptr &&
            std::string(autolink) == "1") {
          LOG_INFO("SgLink discovery: auto-connecting to phone {}:{}", addr_text, peer_port);
          ConnectToPeer(addr_text, peer_port);
        }
      }
    }
    std::this_thread::sleep_for(std::chrono::milliseconds(100));
  }
  ::close(fd);
}
#endif

}  // namespace

void StartDiscoveryService() {
#ifndef _WIN32
  const char* enabled = std::getenv("SGLINK_DISCOVERY");
  if (enabled == nullptr || std::string(enabled) != "1") return;
  if (g_running.exchange(true)) return;
  unsigned port = 1716;
  if (const char* configured = std::getenv("SGLINK_DISCOVERY_PORT")) {
    const int parsed = std::atoi(configured);
    if (parsed > 0 && parsed < 65536) port = static_cast<unsigned>(parsed);
  }
  g_thread = std::thread([port] { RunDiscovery(port); });
  g_thread.detach();
#else
  LOG_INFO("SgLink discovery: Windows implementation pending");
#endif
}

void StopDiscoveryService() { g_running.store(false); }

}  // namespace crossdesk::sglink
