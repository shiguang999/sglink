// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink control-plane reporter (Rust identity -> HTTP/JSON registration).

#include "sglink/control_plane.h"

#include <algorithm>
#include <atomic>
#include <mutex>
#include <unordered_set>
#include <chrono>
#include <cstdlib>
#include <string>
#include <thread>

#include <httplib.h>
#include <nlohmann/json.hpp>

#include "rd_log.h"
#include "sglink/ffi_bridge.h"

namespace crossdesk::sglink {
namespace {

std::atomic<bool> g_running{false};
std::thread g_thread;
std::mutex g_revocation_mutex;
std::unordered_set<std::string> g_revoked_tickets;
std::unordered_set<std::string> g_revoked_devices;
std::atomic<bool> g_revocation_ready{false};
unsigned long long g_revocation_since = 0;

std::string DeviceId() {
  const std::string id = LocalDeviceId();
  return id;
}

void FetchRevocations(const std::string& base_url) {
  httplib::Client client(base_url);
  client.set_connection_timeout(2, 0);
  client.set_read_timeout(2, 0);
  const std::string path = "/v1/revocations?since=" + std::to_string(g_revocation_since);
  auto result = client.Get(path.c_str());
  if (!result || result->status != 200) return;
  try {
    const auto body = nlohmann::json::parse(result->body);
    const auto now = body.value("now", 0ULL);
    std::lock_guard<std::mutex> lock(g_revocation_mutex);
    for (const auto& entry : body.value("tickets", nlohmann::json::array())) {
      if (entry.is_array() && !entry.empty() && entry[0].is_string()) {
        g_revoked_tickets.insert(entry[0].get<std::string>());
      }
    }
    for (const auto& entry : body.value("devices", nlohmann::json::array())) {
      if (entry.is_array() && !entry.empty() && entry[0].is_string()) {
        g_revoked_devices.insert(entry[0].get<std::string>());
      }
    }
    if (now > g_revocation_since) g_revocation_since = now;
    g_revocation_ready.store(true);
  } catch (const std::exception&) {
    // ignore malformed snapshots; next poll retries
  }
}

void ReportOnce(const std::string& base_url, const std::string& device_id,
                const std::string& public_key) {
  if (device_id.empty() || public_key.empty()) {
    LOG_WARN("SgLink control plane: identity unavailable, skip registration");
    return;
  }
  httplib::Client client(base_url);
  client.set_connection_timeout(3, 0);
  client.set_read_timeout(3, 0);
  client.set_write_timeout(3, 0);
  nlohmann::json payload = {
      {"device_id", device_id},
      {"public_key", public_key},
      {"name", "SgLink host"},
      {"kind", "both"},
  };
  auto result = client.Post("/v1/devices", payload.dump(), "application/json");
  if (!result) {
    LOG_WARN("SgLink control plane: request failed ({})",
             static_cast<int>(result.error()));
    return;
  }
  if (result->status >= 200 && result->status < 300) {
    LOG_INFO("SgLink control plane: registered {} ({} bytes)", device_id,
             result->body.size());
  } else {
    LOG_WARN("SgLink control plane: rejected status={} body={}", result->status,
             result->body.substr(0, 200));
  }
}

}  // namespace

void StartControlPlaneReporter() {
  const char* url = std::getenv("SGLINK_CONTROL_URL");
  if (url == nullptr || *url == '\0') return;
  if (g_running.exchange(true)) return;

  const std::string base_url = url;
  const std::string device_id = EnsureDefaultIdentity();
  const std::string public_key = LocalPublicKeyHex();

  g_thread = std::thread([base_url, device_id, public_key] {
    unsigned revocation_seconds = 15;
    if (const char* seconds = std::getenv("SGLINK_REVOCATION_SECONDS")) {
      const int parsed = std::atoi(seconds);
      if (parsed > 0) revocation_seconds = static_cast<unsigned>(parsed);
    }
    unsigned heartbeat_seconds = 30;
    if (const char* seconds = std::getenv("SGLINK_HEARTBEAT_SECONDS")) {
      const int parsed = std::atoi(seconds);
      if (parsed > 0) heartbeat_seconds = static_cast<unsigned>(parsed);
    }
    unsigned long long poll_count = 0;
    const unsigned long long heartbeat_ticks = std::max<unsigned long long>(1, static_cast<unsigned long long>(heartbeat_seconds) * 10);
    const unsigned long long revocation_ticks = std::max<unsigned long long>(1, static_cast<unsigned long long>(revocation_seconds) * 10);
    while (g_running.load()) {
      if (poll_count % heartbeat_ticks == 0) ReportOnce(base_url, device_id, public_key);
      if (poll_count % revocation_ticks == 0) FetchRevocations(base_url);
      ++poll_count;
      for (unsigned i = 0; i < 10 && g_running.load(); ++i) {
        std::this_thread::sleep_for(std::chrono::milliseconds(100));
      }
    }
  });
  g_thread.detach();
}

void StopControlPlaneReporter() { g_running.store(false); }

void ReportSessionAudit(const std::string& kind, const std::string& subject,
                        const std::string& detail) {
  const char* url = std::getenv("SGLINK_CONTROL_URL");
  if (url == nullptr || *url == '\0') return;
  httplib::Client client(url);
  client.set_connection_timeout(2, 0);
  client.set_read_timeout(2, 0);
  nlohmann::json payload = {{"kind", kind}, {"subject", subject}, {"detail", detail}};
  auto result = client.Post("/v1/audit", payload.dump(), "application/json");
  if (!result || result->status < 200 || result->status >= 300) {
    LOG_WARN("SgLink control plane: audit report failed ({}), kind={}", 
             result ? result->status : static_cast<int>(result.error()), kind);
  }
}

bool RevocationCacheReady() { return g_revocation_ready.load(); }

bool IsTicketRevokedCached(const std::string& ticket_id) {
  std::lock_guard<std::mutex> lock(g_revocation_mutex);
  return g_revoked_tickets.count(ticket_id) > 0;
}

int CheckTicketRevoked(const std::string& control_url, const std::string& ticket_id) {
  httplib::Client client(control_url);
  client.set_connection_timeout(2, 0);
  client.set_read_timeout(2, 0);
  auto result = client.Get(("/v1/tickets/" + ticket_id).c_str());
  if (!result || result->status != 200) return -1;
  try {
    const auto record = nlohmann::json::parse(result->body);
    return record.value("revoked", false) ? 1 : 0;
  } catch (const std::exception&) {
    return -1;
  }
}

}  // namespace crossdesk::sglink
