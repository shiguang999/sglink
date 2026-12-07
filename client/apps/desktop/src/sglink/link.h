// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink interconnect link (PC side): TCP + Rust channel handshake/events.
#ifndef SGLINK_DESKTOP_LINK_H_
#define SGLINK_DESKTOP_LINK_H_

namespace crossdesk::sglink {

/// Start an outbound interconnect link when `SGLINK_LINK_PEER=host:port` is set.
///
/// Connects over TCP, performs the Rust handshake, sends a clipboard and a
/// notification event, then logs received events (battery/notification/...).
void StartInterconnectLink();

/// Stop the link thread (best effort).
void StopInterconnectLink();

}  // namespace crossdesk::sglink

#endif  // SGLINK_DESKTOP_LINK_H_
