// SPDX-License-Identifier: AGPL-3.0-or-later
//! Optional connection-code handshake over a paired relay connection.
//!
//! The L3 relay is a byte pipe: after pairing, the peers can speak whatever
//! protocol they like. These helpers run the same `Hello` → `AuthChallenge` →
//! `AuthResponse` exchange that `sglink-interconnect`'s
//! `Link::handshake_with_code` / `Link::handshake_responder_with_code` run over
//! a synchronous stream, but as [`LinkMessage`] frames over the async relay
//! connection. On success the returned [`Link`] carries the peer's hello; the
//! connection is then ready for `Media` / `Input` / `Chat` messages.

use sglink_identity::{ClientAuthState, ServerAuthState};
use sglink_interconnect::InterconnectHello;
use sglink_interconnect::channel::{AUTH_CONTEXT, Link, LinkMessage};

use crate::error::LinkError;
use crate::relay::RelayConnection;

impl RelayConnection {
    /// Initiator side of the connection-code-authenticated handshake.
    ///
    /// Sends our `Hello`, reads the peer's `Hello`, waits for the responder's
    /// `AuthChallenge`, checks that it binds these two device ids and
    /// [`AUTH_CONTEXT`] and proves knowledge of `connection_code`, then sends
    /// our `AuthResponse`.
    ///
    /// A wrong code fails with [`LinkError::Auth`] (specifically
    /// `AuthError::InvalidChallengeProof`) before any response is sent.
    ///
    /// # Errors
    ///
    /// [`LinkError::Protocol`] for an unexpected message order or a version
    /// mismatch, [`LinkError::Auth`] when the code is invalid or the responder
    /// cannot prove it knows the code, plus the transport errors of
    /// [`RelayConnection::send_message`] / [`RelayConnection::recv_message`].
    pub async fn handshake_initiator_with_code(
        &mut self,
        local_hello: &InterconnectHello,
        connection_code: &str,
    ) -> Result<Link, LinkError> {
        self.send_message(&LinkMessage::Hello(local_hello.clone()))
            .await?;
        let peer = self.read_hello().await?;
        let challenge = match self.recv_message().await? {
            Some(LinkMessage::AuthChallenge(challenge)) => challenge,
            Some(_) => return Err(LinkError::Protocol("expected auth challenge".to_string())),
            None => {
                return Err(LinkError::Protocol(
                    "peer closed before auth challenge".to_string(),
                ));
            }
        };
        if !challenge.binds(&local_hello.device_id, &peer.device_id, AUTH_CONTEXT) {
            return Err(LinkError::Protocol(
                "auth challenge does not match the handshake".to_string(),
            ));
        }
        let client = ClientAuthState::new(connection_code, challenge)?;
        self.send_message(&LinkMessage::AuthResponse(client.respond()))
            .await?;
        Ok(Link {
            local: local_hello.role,
            peer_role: peer.role,
            peer,
        })
    }

    /// Responder side of the connection-code-authenticated handshake.
    ///
    /// Reads the initiator's `Hello`, sends ours, issues a fresh single-use
    /// `AuthChallenge` bound to both hello device ids and [`AUTH_CONTEXT`],
    /// then verifies the initiator's `AuthResponse` in constant time.
    ///
    /// # Errors
    ///
    /// [`LinkError::Protocol`] for an unexpected message order or a version
    /// mismatch, [`LinkError::Auth`] for an invalid code or a bad / replayed
    /// response, plus the transport errors of
    /// [`RelayConnection::send_message`] / [`RelayConnection::recv_message`].
    pub async fn handshake_responder_with_code(
        &mut self,
        local_hello: &InterconnectHello,
        connection_code: &str,
    ) -> Result<Link, LinkError> {
        let peer = self.read_hello().await?;
        self.send_message(&LinkMessage::Hello(local_hello.clone()))
            .await?;
        let mut server = ServerAuthState::new(
            connection_code,
            peer.device_id.as_str(),
            local_hello.device_id.as_str(),
            AUTH_CONTEXT,
        )?;
        self.send_message(&LinkMessage::AuthChallenge(server.challenge().clone()))
            .await?;
        let response = match self.recv_message().await? {
            Some(LinkMessage::AuthResponse(response)) => response,
            Some(_) => return Err(LinkError::Protocol("expected auth response".to_string())),
            None => {
                return Err(LinkError::Protocol(
                    "peer closed before auth response".to_string(),
                ));
            }
        };
        server.verify_response(&response)?;
        Ok(Link {
            local: local_hello.role,
            peer_role: peer.role,
            peer,
        })
    }

    /// Read and validate the peer's `Hello` frame.
    async fn read_hello(&mut self) -> Result<InterconnectHello, LinkError> {
        match self.recv_message().await? {
            Some(LinkMessage::Hello(hello)) => {
                if hello.version != InterconnectHello::VERSION {
                    return Err(LinkError::Protocol(format!(
                        "unsupported interconnect version {}",
                        hello.version
                    )));
                }
                Ok(hello)
            }
            Some(_) => Err(LinkError::Protocol("expected hello".to_string())),
            None => Err(LinkError::Protocol(
                "peer closed during handshake".to_string(),
            )),
        }
    }
}
