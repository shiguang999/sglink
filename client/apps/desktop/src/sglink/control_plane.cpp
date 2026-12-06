// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink control-plane reporter (Rust identity -> HTTP/JSON registration).

#include "sglink/control_plane.h"

#include <atomic>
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

std::string DeviceId() {
  const std::string id = LocalDeviceId();
  return id;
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
  unsigned heartbeat_seconds = 30;
  if (const char* seconds = std::getenv("SGLINK_HEARTBEAT_SECONDS")) {
    const int parsed = std::atoi(seconds);
    if (parsed > 0) heartbeat_seconds = static_cast<unsigned>(parsed);
  }
  const std::string device_id = EnsureDefaultIdentity();
  const std::string public_key = LocalPublicKeyHex();

  g_thread = std::thread([base_url, device_id, public_key, heartbeat_seconds] {
    while (g_running.load()) {
      ReportOnce(base_url, device_id, public_key);
      for (unsigned i = 0; i < heartbeat_seconds * 10 && g_running.load(); ++i) {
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
