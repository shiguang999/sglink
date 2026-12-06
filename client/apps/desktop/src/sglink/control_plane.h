// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink control-plane reporter: register this device and send heartbeats.
#ifndef SGLINK_DESKTOP_CONTROL_PLANE_H_
#define SGLINK_DESKTOP_CONTROL_PLANE_H_

#include <string>

namespace crossdesk::sglink {

/// Start the control-plane reporter when `SGLINK_CONTROL_URL` is set.
///
/// Registers the Rust-managed device identity with the control plane and then
/// re-registers periodically (`SGLINK_HEARTBEAT_SECONDS`, default 30) so the
/// control plane can report online devices. Failures are logged and retried;
/// the UI never blocks on the network.
void StartControlPlaneReporter();

/// Ask the reporter thread to stop (best effort, called on shutdown).
void StopControlPlaneReporter();

/// Report a session audit event (session_start/session_end) when configured.
void ReportSessionAudit(const std::string &kind, const std::string &subject,
                        const std::string &detail);

/// Whether the revocation downlink has been fetched at least once.
bool RevocationCacheReady();

/// Cached revocation state for a ticket id (valid after RevocationCacheReady()).
bool IsTicketRevokedCached(const std::string &ticket_id);

/// Query a ticket's revocation state on the control plane.
/// Returns 1 revoked, 0 not revoked, -1 unknown/error.
int CheckTicketRevoked(const std::string &control_url, const std::string &ticket_id);

}  // namespace crossdesk::sglink

#endif  // SGLINK_DESKTOP_CONTROL_PLANE_H_
