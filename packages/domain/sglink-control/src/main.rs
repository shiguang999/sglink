// SPDX-License-Identifier: AGPL-3.0-or-later
//! SgLink 控制面 HTTP 服务。
//!
//! 环境变量：
//! - `SGLINK_CONTROL_ADDR` 监听地址（默认 `127.0.0.1:9191`）
//! - `SGLINK_CONTROL_DATA` JSON 快照路径（默认 `./sglink-control.json`）

use std::net::SocketAddr;
use std::path::PathBuf;

use sglink_control::{AppState, router};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr: SocketAddr = std::env::var("SGLINK_CONTROL_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:9191".to_string())
        .parse()?;
    let data_file =
        std::env::var("SGLINK_CONTROL_DATA").unwrap_or_else(|_| "sglink-control.json".to_string());
    let state = AppState::new(Some(PathBuf::from(&data_file)))?;
    let app = router(state);
    let listener = TcpListener::bind(addr).await?;
    println!("sglink-control listening on http://{addr} (data={data_file})");
    axum::serve(listener, app).await?;
    Ok(())
}
