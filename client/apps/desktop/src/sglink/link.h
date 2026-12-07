// SPDX-License-Identifier: AGPL-3.0-or-later
// SgLink interconnect link (PC side): TCP + Rust channel handshake/events.
#ifndef SGLINK_DESKTOP_LINK_H_
#define SGLINK_DESKTOP_LINK_H_

#include <string>

namespace crossdesk::sglink {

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
