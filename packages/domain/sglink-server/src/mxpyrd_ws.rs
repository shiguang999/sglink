// SPDX-License-Identifier: AGPL-3.0-or-later
//! `GET /mxpyrd`：mxpyrd 原生帧的 **WebSocket 载具**（给浏览器用）。
//!
//! 浏览器不能开裸 TCP，所以把 9585/TCP 上「首字节 `0x00` 分流」的那套 mxpyrd 字节流
//! 换一个载具：**一条 WS 二进制消息 = 该字节流的任意一段**（可以是一条完整帧，也可以
//! 是半条）。帧格式与 TCP 上完全一致（`4 字节大端长度前缀 + JSON`），relay 阶段就是
//! 裸字节。这样服务端一行协议代码都不用改，浏览器侧按同样的规则拼包即可。
//!
//! 服务端仍是同一个 [`MxpyrdRelay`] 房间表：桌面端走裸 TCP、浏览器走这里，
//! 两边可以正常配对。会话计入 `RelayLoad`（`status.n`），与裸 TCP/旧 WS 中继共享。
//!
//! 协议细节与调研见 `docs/ai/调研-Web端L3迁移mxpyrd.md`。

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt as _, StreamExt as _};
use sglink_relay::mxpyrd::{ByteStream, MxpyrdRelay, RelayLoad};
use tokio::sync::{mpsc, watch};

use crate::api;
use crate::state::AppState;

/// 每个方向最多缓存多少条消息（≈ 2 MiB 背压）。
const WS_CHANNEL_CAPACITY: usize = 64;

/// 挂到 9585 的 `/mxpyrd` 路由（与信令、旧 `/relay` 同一 listener）。
pub(crate) fn router() -> Router<AppState> {
    Router::new().route("/mxpyrd", get(mxpyrd_ws))
}

async fn mxpyrd_ws(ws: WebSocketUpgrade, State(state): State<AppState>) -> Response {
    let Some(runtime) = state.mxpyrd.as_ref() else {
        return api::error_response(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "mxpyrd_unavailable",
            "the native mxpyrd relay is not enabled on this server (start sglink-server with --bind-relay-tcp same)",
        );
    };
    if !state.legacy_relay {
        // `/mxpyrd` 是原生协议，与旧 `/relay` 的开关无关：显式说明，避免误解。
        eprintln!(
            "[sglink-server] /mxpyrd stays available although --legacy-relay off disables the old /relay"
        );
    }
    let relay = Arc::clone(runtime.relay());
    let load = state.relay_load();
    ws.on_upgrade(move |socket| serve(socket, relay, load))
}

/// 一条 WS 连接：读任务 → 阻塞适配器 → mxpyrd 状态机 → 写任务。
async fn serve(socket: WebSocket, relay: Arc<MxpyrdRelay>, load: Option<Arc<RelayLoad>>) {
    let _guard = crate::relay::RelayLoadGuard::acquire(load.as_ref());

    let (mut sink, mut stream) = socket.split();
    let (to_stream_tx, to_stream_rx) = mpsc::channel::<Vec<u8>>(WS_CHANNEL_CAPACITY);
    let (from_stream_tx, mut from_stream_rx) = mpsc::channel::<Vec<u8>>(WS_CHANNEL_CAPACITY);
    let (closed_tx, mut closed_rx) = watch::channel(false);

    // 读任务：WS 消息 → 适配器读半。
    let reader = tokio::spawn(async move {
        while let Some(message) = stream.next().await {
            match message {
                Ok(Message::Binary(bytes)) => {
                    if to_stream_tx.send(bytes.to_vec()).await.is_err() {
                        break;
                    }
                }
                Ok(Message::Text(text)) => {
                    if to_stream_tx.send(text.as_bytes().to_vec()).await.is_err() {
                        break;
                    }
                }
                Ok(Message::Close(_)) => break,
                Ok(_) => {}
                Err(error) => {
                    eprintln!("[mxpyrd-ws] read failed: {error}");
                    break;
                }
            }
        }
        // 丢掉发送端 → 适配器读半看到 EOF。
    });

    // 写任务：适配器写半 → WS 二进制消息。
    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                message = from_stream_rx.recv() => {
                    let Some(bytes) = message else { break };
                    if sink.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                changed = closed_rx.changed() => {
                    if changed.is_err() || *closed_rx.borrow() { break; }
                }
            }
        }
        let _ = sink.send(Message::Close(None)).await;
    });

    let duplex = WsDuplex {
        read: Some(to_stream_rx),
        write: from_stream_tx,
        closed: closed_tx,
        pending: Vec::new(),
        offset: 0,
    };
    let relay_for_task = Arc::clone(&relay);
    let join = tokio::task::spawn_blocking(move || relay_for_task.handle_stream(duplex, None));
    let _ = join.await;

    // 状态机退出：让写任务收尾。
    let _ = reader.await;
    let _ = writer.await;
}

/// 把「WS 消息通道」伪装成阻塞 `Read + Write`，喂给同步的 mxpyrd 状态机。
#[derive(Debug)]
struct WsDuplex {
    /// 收到的 WS 消息（`None` = 只写半：`duplicate()` 出来的副本）。
    read: Option<mpsc::Receiver<Vec<u8>>>,
    /// 要发出去的 WS 消息。
    write: mpsc::Sender<Vec<u8>>,
    /// 关闭信号（写半与副本共享）。
    closed: watch::Sender<bool>,
    /// 未消费完的当前消息。
    pending: Vec<u8>,
    /// 当前消息已消费到的位置。
    offset: usize,
}

impl Read for WsDuplex {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.offset < self.pending.len() {
                let available = &self.pending[self.offset..];
                let count = available.len().min(out.len());
                out[..count].copy_from_slice(&available[..count]);
                self.offset += count;
                return Ok(count);
            }
            let Some(receiver) = self.read.as_mut() else {
                return Ok(0);
            };
            match receiver.blocking_recv() {
                Some(bytes) => {
                    self.pending = bytes;
                    self.offset = 0;
                    if self.pending.is_empty() {
                        continue;
                    }
                }
                None => return Ok(0),
            }
        }
    }
}

impl Write for WsDuplex {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // 一条 WS 消息对应一次 `write`（mxpyrd 的帧写与中继块的 `io::copy` 都是如此）。
        self.write
            .blocking_send(bytes.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the WebSocket closed"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ByteStream for WsDuplex {
    fn duplicate(&self) -> io::Result<Box<dyn ByteStream>> {
        // 只有写半需要复制（状态机会把写半分给读/写两侧共享）。
        Ok(Box::new(Self {
            read: None,
            write: self.write.clone(),
            closed: self.closed.clone(),
            pending: Vec::new(),
            offset: 0,
        }))
    }

    fn shutdown(&self) {
        let _ = self.closed.send(true);
    }

    fn set_read_timeout(&self, _timeout: Option<Duration>) {}
}
