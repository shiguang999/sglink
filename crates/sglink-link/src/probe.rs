// SPDX-License-Identifier: AGPL-3.0-or-later
//! Adapter between the L3 relay client and the `sglink-connect` fallback engine.
//!
//! [`TcpRelayProbe`] implements [`sglink_connect::Probe`]: the engine calls it
//! for every level in the plan, it fails immediately for non-L3 levels and
//! opens the relay WebSocket for [`Level::TcpRelay`]. The established
//! [`RelayConnection`] is stored in a shared slot and taken out by the caller
//! once the engine reports [`Level::TcpRelay`] as the final level.

use std::fmt;
use std::sync::Arc;

use sglink_connect::{Level, Probe, ProbeError, ProbeFuture};
use tokio::sync::Mutex;

use crate::relay::{RelayClient, RelayConnection};

/// A [`Probe`] that establishes the L3 self-hosted TCP relay connection.
///
/// Both peers need the same single-use token: request it once with
/// [`RelayClient::request_token`] and pass it to both probes (in production it
/// is shared over the `/ws` signaling channel).
pub struct TcpRelayProbe {
    client: RelayClient,
    token: String,
    connection: Arc<Mutex<Option<RelayConnection>>>,
}

impl fmt::Debug for TcpRelayProbe {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Do not print the token.
        formatter
            .debug_struct("TcpRelayProbe")
            .field("client", &self.client)
            .field(
                "has_connection",
                &self
                    .connection
                    .try_lock()
                    .map(|guard| guard.is_some())
                    .unwrap_or(false),
            )
            .finish_non_exhaustive()
    }
}

impl TcpRelayProbe {
    /// Build a probe that connects with `token` when asked for
    /// [`Level::TcpRelay`].
    pub fn new(client: RelayClient, token: impl Into<String>) -> Self {
        Self {
            client,
            token: token.into(),
            connection: Arc::new(Mutex::new(None)),
        }
    }

    /// The shared slot that receives the established connection.
    pub fn connection_slot(&self) -> Arc<Mutex<Option<RelayConnection>>> {
        Arc::clone(&self.connection)
    }

    /// Take the connection established by the last successful probe, if any.
    pub async fn take_connection(&self) -> Option<RelayConnection> {
        self.connection.lock().await.take()
    }
}

impl Probe for TcpRelayProbe {
    fn probe(&self, level: Level) -> ProbeFuture<'_> {
        Box::pin(async move {
            if level != Level::TcpRelay {
                return Err(ProbeError::new(format!(
                    "TcpRelayProbe only handles the TCP relay level (got {level})"
                )));
            }
            let connection = self
                .client
                .connect_with_token(&self.token)
                .await
                .map_err(|error| ProbeError::new(error.to_string()))?;
            *self.connection.lock().await = Some(connection);
            Ok(())
        })
    }
}
