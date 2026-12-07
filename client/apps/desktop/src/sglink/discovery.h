// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink LAN discovery: broadcast PC presence and log discovered phones/PCs.
#ifndef SGLINK_DESKTOP_DISCOVERY_H_
#define SGLINK_DESKTOP_DISCOVERY_H_

namespace crossdesk::sglink {

/// Start the LAN discovery thread when `SGLINK_DISCOVERY=1`.
///
/// Broadcasts a `DiscoveryAnnouncement` (role=PC, device id + port) every 3s on
/// UDP 1716 and logs newly discovered peers once each. No-op on Windows yet.
void StartDiscoveryService();

/// Stop the discovery thread (best effort).
void StopDiscoveryService();

}  // namespace crossdesk::sglink

#endif  // SGLINK_DESKTOP_DISCOVERY_H_
