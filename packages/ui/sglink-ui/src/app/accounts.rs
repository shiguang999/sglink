// SPDX-License-Identifier: AGPL-3.0-or-later
//! 账号登录 / 注册 / 退出与账号设备同步：HTTP 全部在后台线程，结果回 UI 线程。

use crate::{AccountDevice, MainWindow};
use sglink_ui::account;
use sglink_ui::devices;
use sglink_ui::remote_flow;
use sglink_ui::settings::NetworkSettings;
use sglink_ui::{log_info, log_warn};
use slint::ComponentHandle as _;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 账号登录/注册/设备列表的共享上下文（全部 HTTP 在后台线程里做，结果回 UI 线程）。
#[derive(Clone)]
pub(super) struct AccountContext {
    window: slint::Weak<MainWindow>,
    /// 当前本地会话（`None` = 未登录）。
    state: Arc<Mutex<Option<account::StoredAccount>>>,
    /// `<config_dir>/account.json` 的路径。
    path: PathBuf,
    local_device_id: String,
    local_device_name: String,
    network_settings: Arc<Mutex<NetworkSettings>>,
    /// 同一时刻只跑一个账号请求（登录 / 同步设备）。
    busy: Arc<AtomicBool>,
}

/// 初始化账号上下文：恢复本地缓存会话、清理过期 token，已登录则后台校验并同步设备。
pub(super) fn init(
    window: &MainWindow,
    config_dir: PathBuf,
    local_device_id: String,
    network_settings: Arc<Mutex<NetworkSettings>>,
) -> AccountContext {
    // ---- 账号登录（真实 sglink-server v0.7.0 HTTP API；token 存 account.json 0600）----
    // 本地已有未过期会话 → 先用缓存显示（不阻塞启动），随后后台 /api/auth/me 校验并同步设备。
    let account_path = account::account_path(&config_dir);
    let account_state: Arc<Mutex<Option<account::StoredAccount>>> =
        Arc::new(Mutex::new(account::load_account(&account_path)));
    let account_context = AccountContext {
        window: window.as_weak(),
        state: account_state.clone(),
        path: account_path.clone(),
        local_device_id: local_device_id.clone(),
        local_device_name: local_host_name(),
        network_settings: network_settings.clone(),
        busy: Arc::new(AtomicBool::new(false)),
    };
    {
        let mut guard = account_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(stored) = guard.clone() {
            if stored.is_expired(devices::current_unix()) {
                log_info!("[账号] 本地会话已过期，清理 token（请重新登录）");
                let _ = account::clear_account(&account_path);
                *guard = None;
            } else {
                apply_account_to_ui(window, &stored);
            }
        }
    }
    if account_state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some()
    {
        // 校验 token + 上报本机设备 + 拉账号设备列表。
        spawn_account_sync(&account_context);
    } else {
        apply_signed_out_to_ui(window, "");
    }
    account_context
}

/// 注册账号表单提交、登录/注册切换、刷新账号设备、打开个人中心与退出登录的回调。
pub(super) fn register_callbacks(window: &MainWindow, account_context: AccountContext) {
    // 登录 / 注册提交（后台线程 HTTP；busy 期间拒绝重复提交）。
    {
        let ctx = account_context.clone();
        window.on_account_auth_submit(move || {
            let Some(ui) = ctx.window.upgrade() else {
                return;
            };
            let mode = ui.get_account_auth_mode();
            let identifier = ui.get_account_identifier().to_string();
            let email = ui.get_account_email_input().to_string();
            let username = ui.get_account_username_input().to_string();
            let password = ui.get_account_password_input().to_string();
            ui.set_account_auth_error("".into());
            ui.set_account_auth_notice("".into());
            if password.is_empty() {
                ui.set_account_auth_error("请输入密码".into());
                return;
            }
            if mode == 0 && identifier.trim().is_empty() {
                ui.set_account_auth_error("请输入邮箱或用户名".into());
                return;
            }
            if mode == 1 && (email.trim().is_empty() || username.trim().is_empty()) {
                ui.set_account_auth_error("注册需要邮箱与用户名".into());
                return;
            }
            if mode == 1 && password.len() < 8 {
                ui.set_account_auth_error("密码至少 8 位".into());
                return;
            }
            spawn_account_auth(&ctx, mode, identifier, email, username, password);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_account_auth_switch(move |mode| {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_account_auth_mode(if mode == 1 { 1 } else { 0 });
                ui.set_account_auth_error("".into());
                ui.set_account_auth_notice("".into());
            }
        });
    }
    {
        let ctx = account_context.clone();
        window.on_account_refresh_devices(move || {
            spawn_account_sync(&ctx);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_open_account_page(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_page(4);
            }
        });
    }
    // 个人中心：退出登录 = 调 POST /api/auth/logout（尽力而为）+ 清本地 token/状态。
    {
        let ctx = account_context.clone();
        window.on_sign_out(move || {
            spawn_account_logout(&ctx);
        });
    }
}

/// 本机主机名（注册账号设备时上报；取不到时用默认名）。
fn local_host_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "SgLink 电脑".to_string())
}

/// 当前账号 API 基地址（跟随「设置 → 网络」的服务器地址；`SGLINK_API_BASE` 可覆盖）。
fn account_api_base(network_settings: &Arc<Mutex<NetworkSettings>>) -> String {
    let server = network_settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .server_address
        .clone();
    account::effective_api_base(&server)
}

/// 把已登录会话写进 UI 属性。
fn apply_account_to_ui(ui: &MainWindow, account: &account::StoredAccount) {
    ui.set_account_logged_in(true);
    ui.set_account_name(account.display_name().into());
    ui.set_account_server(format!("已登录 · {}", account.api_base).into());
    ui.set_account_email(account.email.as_str().into());
    ui.set_account_user_id(account.user_id.to_string().into());
    ui.set_account_auth_busy(false);
    ui.set_account_auth_error("".into());
    ui.set_account_password_input("".into());
}

/// 把「未登录」写进 UI 属性，并清空账号设备模型。
fn apply_signed_out_to_ui(ui: &MainWindow, message: &str) {
    ui.set_account_logged_in(false);
    ui.set_account_name("未登录".into());
    ui.set_account_server("点此登录".into());
    ui.set_account_email("".into());
    ui.set_account_user_id("".into());
    ui.set_account_auth_busy(false);
    ui.set_account_password_input("".into());
    ui.set_account_devices(std::rc::Rc::new(slint::VecModel::from(Vec::new())).into());
    ui.set_account_devices_status("未登录 · 登录后同步账号设备".into());
    if !message.is_empty() {
        ui.set_account_auth_error(message.into());
    }
}

/// 把 `GET /api/devices` 的结果写入 Slint 模型（状态文案如实反映在线 / 失败）。
fn apply_account_devices_to_ui(ui: &MainWindow, devices: &[account::AccountDevice]) {
    let now = devices::current_unix();
    let rows: Vec<AccountDevice> = devices
        .iter()
        .map(|device| {
            let display_id = remote_flow::canonical_device_id(&device.device_id)
                .map(|canonical| remote_flow::display_device_id(&canonical))
                .unwrap_or_else(|| device.device_id.clone());
            AccountDevice {
                name: if device.name.trim().is_empty() {
                    display_id.clone().into()
                } else {
                    device.name.clone().into()
                },
                device_id: display_id.into(),
                platform: if device.platform.trim().is_empty() {
                    "未知平台".into()
                } else {
                    device.platform.clone().into()
                },
                online: device.online,
                last_seen: if device.last_seen_at == 0 {
                    "从未上报".into()
                } else {
                    devices::format_last_seen(Some(device.last_seen_at), now).into()
                },
            }
        })
        .collect();
    ui.set_account_devices_status(
        format!(
            "{} 台账号设备 · {} 台在线",
            rows.len(),
            rows.iter().filter(|row| row.online).count()
        )
        .into(),
    );
    ui.set_account_devices(std::rc::Rc::new(slint::VecModel::from(rows)).into());
}

/// 后台执行登录 / 注册（HTTP 可能阻塞 15 秒，不能放 UI 线程）；成功后上报本机并拉设备。
fn spawn_account_auth(
    context: &AccountContext,
    mode: i32,
    identifier: String,
    email: String,
    username: String,
    password: String,
) {
    if context.busy.swap(true, Ordering::SeqCst) {
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_error("正在处理上一个账号请求，请稍候".into());
        }
        return;
    }
    if let Some(ui) = context.window.upgrade() {
        ui.set_account_auth_busy(true);
        ui.set_account_auth_error("".into());
        ui.set_account_auth_notice("".into());
    }
    let ctx = context.clone();
    let api_base = account_api_base(&ctx.network_settings);
    let spawned = std::thread::Builder::new()
        .name("sglink-account-auth".to_string())
        .spawn(move || {
            let result = if mode == 1 {
                account::register(&api_base, &email, &username, &password)
            } else {
                account::login(&api_base, &identifier, &password)
            };
            let account = match result {
                Ok(account) => account,
                Err(error) => {
                    ctx.busy.store(false, Ordering::SeqCst);
                    log_warn!(
                        "[账号] {}失败：{error}",
                        if mode == 1 { "注册" } else { "登录" }
                    );
                    let window = ctx.window.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = window.upgrade() {
                            ui.set_account_auth_busy(false);
                            ui.set_account_auth_error(format!("{error}").into());
                        }
                    });
                    return;
                }
            };
            if let Err(error) = account::save_account(&ctx.path, &account) {
                log_warn!("[账号] {error}");
            }
            *ctx.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(account.clone());
            log_info!(
                "[账号] 已登录：{}（API {}；token 已保存，值不写日志）",
                account.display_name(),
                account.api_base
            );
            // 服务端不会在信令注册时自动建行：登录成功后立即用本机 ID 上报设备。
            if let Err(error) = account::upsert_device(
                &account.api_base,
                &account.token,
                &ctx.local_device_id,
                &ctx.local_device_name,
                std::env::consts::OS,
                env!("CARGO_PKG_VERSION"),
            ) {
                log_warn!("[账号] 上报本机设备失败：{error}");
            }
            let devices = account::fetch_devices(&account.api_base, &account.token);
            ctx.busy.store(false, Ordering::SeqCst);
            let window = ctx.window.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = window.upgrade() {
                    apply_account_to_ui(&ui, &account);
                    ui.set_account_auth_notice(if mode == 1 {
                        "注册成功，已自动登录".into()
                    } else {
                        "登录成功".into()
                    });
                    match devices {
                        Ok(list) => apply_account_devices_to_ui(&ui, &list),
                        Err(error) => ui.set_account_devices_status(
                            format!("设备列表加载失败：{error}").into(),
                        ),
                    }
                }
            });
        });
    if spawned.is_err() {
        context.busy.store(false, Ordering::SeqCst);
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_busy(false);
            ui.set_account_auth_error("无法启动账号请求线程".into());
        }
    }
}

/// 后台校验 token（`/api/auth/me`）、上报本机设备（`POST /api/devices`）并刷新设备列表。
fn spawn_account_sync(context: &AccountContext) {
    if context.busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let ctx = context.clone();
    let spawned = std::thread::Builder::new()
        .name("sglink-account-sync".to_string())
        .spawn(move || {
            let current = ctx
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let Some(mut account) = current else {
                ctx.busy.store(false, Ordering::SeqCst);
                return;
            };
            // 1) /me：校验 token 并刷新账号名；401 → 清会话。
            let me = account::fetch_me(&account.api_base, &account.token);
            let mut failure: Option<account::AccountError> = None;
            match me {
                Ok(user) => {
                    account.username = user.username;
                    account.email = user.email;
                    account.user_id = user.id;
                    *ctx.state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(account.clone());
                    if let Err(error) = account::save_account(&ctx.path, &account) {
                        log_warn!("[账号] {error}");
                    }
                }
                Err(error) => failure = Some(error),
            }
            if let Some(error) = failure {
                ctx.busy.store(false, Ordering::SeqCst);
                let session_invalid = matches!(error, account::AccountError::Unauthorized(_));
                if session_invalid {
                    *ctx.state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                    let _ = account::clear_account(&ctx.path);
                    log_warn!("[账号] 本地会话已失效，已清除：{error}");
                } else {
                    log_warn!("[账号] 校验登录态失败：{error}");
                }
                let window = ctx.window.clone();
                let text = if session_invalid {
                    "登录已失效，请重新登录".to_string()
                } else {
                    format!("账号校验失败：{error}")
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = window.upgrade() {
                        if session_invalid {
                            apply_signed_out_to_ui(&ui, &text);
                        } else {
                            ui.set_account_devices_status(text.into());
                        }
                    }
                });
                return;
            }
            // 2) 上报本机（刷新 last_seen / online；服务端不会自动创建设备行）。
            if let Err(error) = account::upsert_device(
                &account.api_base,
                &account.token,
                &ctx.local_device_id,
                &ctx.local_device_name,
                std::env::consts::OS,
                env!("CARGO_PKG_VERSION"),
            ) {
                log_warn!("[账号] 上报本机设备失败：{error}");
            }
            // 3) 拉账号设备列表。
            let devices_result = account::fetch_devices(&account.api_base, &account.token);
            ctx.busy.store(false, Ordering::SeqCst);
            let window = ctx.window.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = window.upgrade() {
                    match devices_result {
                        Ok(list) => {
                            apply_account_to_ui(&ui, &account);
                            apply_account_devices_to_ui(&ui, &list);
                        }
                        Err(error) => {
                            let session_invalid =
                                matches!(error, account::AccountError::Unauthorized(_));
                            if session_invalid {
                                apply_signed_out_to_ui(&ui, "登录已失效，请重新登录");
                            } else {
                                ui.set_account_devices_status(
                                    format!("设备列表加载失败：{error}").into(),
                                );
                            }
                        }
                    }
                }
            });
        });
    if spawned.is_err() {
        context.busy.store(false, Ordering::SeqCst);
    }
}

/// 后台退出登录：`POST /api/auth/logout`（尽力而为）→ 清本地 token / 会话状态。
fn spawn_account_logout(context: &AccountContext) {
    if context.busy.swap(true, Ordering::SeqCst) {
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_error("正在处理上一个账号请求，请稍候".into());
        }
        return;
    }
    let ctx = context.clone();
    let spawned = std::thread::Builder::new()
        .name("sglink-account-logout".to_string())
        .spawn(move || {
            let account = ctx
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(account) = account
                && let Err(error) = account::logout(&account.api_base, &account.token)
            {
                log_warn!("[账号] 退出登录请求失败（仍清除本地会话）：{error}");
            }
            if let Err(error) = account::clear_account(&ctx.path) {
                log_warn!("[账号] {error}");
            }
            ctx.busy.store(false, Ordering::SeqCst);
            let window = ctx.window.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = window.upgrade() {
                    apply_signed_out_to_ui(&ui, "");
                    ui.set_account_auth_notice("已退出登录".into());
                }
            });
        });
    if spawned.is_err() {
        context.busy.store(false, Ordering::SeqCst);
        if let Some(ui) = context.window.upgrade() {
            ui.set_account_auth_error("无法启动退出登录线程".into());
        }
    }
}
