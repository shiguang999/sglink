// SPDX-License-Identifier: AGPL-3.0-or-later
//! 在已配对的中继连接上进行可选的连接码握手。
//!
//! L3 中继是一条字节管道：配对之后，双方可以任意通信。
//! 这些辅助函数运行与 `sglink-interconnect` 的
//! `Link::handshake_with_code` / `Link::handshake_responder_with_code`
//! 相同的 `Hello` → `AuthChallenge` → `AuthResponse` 交换——只是
//! 它在同步流上运行，这里则是通过异步中继连接传递的 [`LinkMessage`] 帧。
//! 成功时返回的 [`Link`] 携带对端的 hello；此后连接
//! 就可以收发 `Media` / `Input` / `Chat` 消息了。

use sglink_identity::{ClientAuthState, ServerAuthState};
use sglink_interconnect::InterconnectHello;
use sglink_interconnect::channel::{AUTH_CONTEXT, Link, LinkMessage};

use crate::error::LinkError;
use crate::relay::RelayConnection;

impl RelayConnection {
    /// 连接码认证握手的发起方一侧。
    ///
    /// 发送我们的 `Hello`，读取对端的 `Hello`，等待应答方的
    /// `AuthChallenge`，检查它绑定了这两个设备 ID 与
    /// [`AUTH_CONTEXT`] 并证明知道 `connection_code`，然后发送
    /// 我们的 `AuthResponse`。
    ///
    /// 连接码错误时会以 [`LinkError::Auth`] 失败（具体为
    /// `AuthError::InvalidChallengeProof`），此时尚未发送任何响应。
    ///
    /// # 错误
    ///
    /// 消息顺序意外或版本不匹配时为 [`LinkError::Protocol`]；
    /// 连接码无效、或应答方无法证明知道连接码时为
    /// [`LinkError::Auth`]；此外还有
    /// [`RelayConnection::send_message`] / [`RelayConnection::recv_message`] 的传输错误。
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

    /// 连接码认证握手的应答方一侧。
    ///
    /// 读取发起方的 `Hello`，发送我们的 `Hello`，签发一个绑定双方 hello
    /// 设备 ID 与 [`AUTH_CONTEXT`] 的新的一次性 `AuthChallenge`，
    /// 然后以常量时间校验发起方的 `AuthResponse`。
    ///
    /// # 错误
    ///
    /// 消息顺序意外或版本不匹配时为 [`LinkError::Protocol`]；
    /// 连接码无效或响应有问题/重放时为
    /// [`LinkError::Auth`]；此外还有
    /// [`RelayConnection::send_message`] / [`RelayConnection::recv_message`] 的传输错误。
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

    /// 读取并校验对端的 `Hello` 帧。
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
