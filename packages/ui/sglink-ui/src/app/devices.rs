// SPDX-License-Identifier: AGPL-3.0-or-later
//! 「我的设备」与「屏幕墙」：真实设备档案的回调与 UI 模型刷新。

use crate::{DeviceRecord, IpRecentCard, MainWindow, ScreenWallTile};
use sglink_ui::devices::{self, DeviceArchive};
use sglink_ui::remote_flow;
use sglink_ui::settings::NetworkSettings;
use slint::ComponentHandle as _;
use slint::Model as _;

use super::remote::{ConnectContext, connect_from_input};

/// 注册「我的设备」的筛选/搜索/连接/管理与「屏幕墙」的卡片/筛选/占位工具回调。
pub(super) fn register_callbacks(
    window: &MainWindow,
    device_archive: DeviceArchive,
    connect_context: ConnectContext,
) {
    // 「我的设备」页：真实档案的筛选 / 搜索 / 连接 / 管理提示。
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_filter_changed(move |filter| {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_device_filter(filter);
                refresh_devices(&ui, &archive);
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_search_changed(move |_query| {
            if let Some(ui) = window_weak.upgrade() {
                refresh_devices(&ui, &archive);
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_device_connect(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(record) = ui.get_device_records().row_data(row) else {
                return;
            };
            let device_id = record.device_id.to_string();
            ui.set_remote_id_input(device_id.as_str().into());
            ui.set_remote_tab(0);
            ui.set_device_notice(format!("已填入设备 ID：{device_id}（{}）", record.name).into());
            // 与「连接」按钮完全相同的流程：缺 6 位连接码时切到 ID 连接页并提示补码，
            // 用户填写后点「连接」（或重新点设备「连接」）即可继续。
            connect_from_input(&ui, &connect_context);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_device_more(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(record) = ui.get_device_records().row_data(row) else {
                return;
            };
            // ⋯ 打开设备菜单（重命名 / 改分组 / 信任切换 / 删除），
            // 具体写入由 device-more-action / device-more-submit 落到档案。
            ui.set_device_more_name(record.name.clone());
            ui.set_device_more_id(record.device_id.clone());
            ui.set_device_more_group(record.group.clone());
            ui.set_device_more_trusted(record.trusted);
            ui.set_device_more_stage(0);
            ui.set_device_more_draft("".into());
            ui.set_device_more_error("".into());
            ui.set_device_more_open(true);
        });
    }
    // 设备「…」菜单：关闭 / 动作 / 提交（v0.2.1 起接线；之前 Slint 声明了回调但 Rust 没接，
    // 点「关闭」没反应 → 弹窗关不掉）。
    {
        let window_weak = window.as_weak();
        window.on_device_more_close(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_device_more_open(false);
                ui.set_device_more_stage(0);
                ui.set_device_more_error("".into());
                ui.set_device_more_draft("".into());
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_more_action(move |action| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let id = ui.get_device_more_id().to_string();
            match action {
                0 | 1 => {
                    // 重命名 / 改分组 → 进入输入 stage（draft 预填当前名称/分组）
                    ui.set_device_more_stage(if action == 0 { 1 } else { 2 });
                    ui.set_device_more_draft(if action == 0 {
                        ui.get_device_more_name()
                    } else {
                        ui.get_device_more_group()
                    });
                    ui.set_device_more_error("".into());
                }
                2 => {
                    // 信任切换
                    let trusted = !ui.get_device_more_trusted();
                    match archive.set_device_trusted(&id, trusted) {
                        Ok((_, now_trusted)) => {
                            ui.set_device_more_trusted(now_trusted);
                            refresh_devices(&ui, &archive);
                        }
                        Err(error) => ui.set_device_more_error(error.into()),
                    }
                }
                3 => {
                    ui.set_device_more_stage(3);
                    ui.set_device_more_error("".into());
                }
                4 => match archive.remove_device(&id) {
                    Ok(_) => {
                        ui.set_device_more_open(false);
                        ui.set_device_more_stage(0);
                        refresh_devices(&ui, &archive);
                    }
                    Err(error) => ui.set_device_more_error(error.into()),
                },
                _ => {}
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_device_more_submit(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let id = ui.get_device_more_id().to_string();
            let draft = ui.get_device_more_draft().to_string();
            let stage = ui.get_device_more_stage();
            let result = if stage == 1 {
                archive.rename_device(&id, &draft).map(|(_, name)| name)
            } else if stage == 2 {
                archive
                    .set_device_group(&id, &draft)
                    .map(|(_, group)| group)
            } else {
                return;
            };
            match result {
                Ok(value) => {
                    if stage == 1 {
                        ui.set_device_more_name(value.into());
                    } else {
                        ui.set_device_more_group(value.into());
                    }
                    ui.set_device_more_stage(0);
                    ui.set_device_more_error("".into());
                    refresh_devices(&ui, &archive);
                }
                Err(error) => ui.set_device_more_error(error.into()),
            }
        });
    }
    // 「添加设备」表单：关闭 / 提交
    {
        let window_weak = window.as_weak();
        window.on_add_device_close(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_add_device_open(false);
                ui.set_add_device_error("".into());
            }
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_add_device_submit(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let input = devices::NewDevice {
                name: ui.get_add_device_name().to_string(),
                id: ui.get_add_device_id().to_string(),
                group: ui.get_add_device_group().to_string(),
                trusted: ui.get_add_device_trusted(),
            };
            match archive.add_device(&input) {
                Ok(view) => {
                    ui.set_add_device_open(false);
                    ui.set_add_device_error("".into());
                    ui.set_device_notice(
                        format!("已添加设备：{}（{}）", view.name, view.id).into(),
                    );
                    refresh_devices(&ui, &archive);
                }
                Err(error) => ui.set_add_device_error(error.into()),
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_add_device(move || {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            // 打开「添加设备」表单（字段留空；信任默认开）。
            ui.set_add_device_name("".into());
            ui.set_add_device_id("".into());
            ui.set_add_device_group("".into());
            ui.set_add_device_trusted(devices::DEFAULT_TRUSTED);
            ui.set_add_device_error("".into());
            ui.set_add_device_open(true);
        });
    }

    // 屏幕墙：真实档案卡片 → 点击填入 ID 并复用 `connect_from_input`；
    // 筛选（全部 / 已信任）由 Rust 重算 `screen-wall-tiles`；其余工具按钮先做提示。
    {
        let window_weak = window.as_weak();
        let connect_context = connect_context.clone();
        window.on_screen_wall_tile_open(move |index| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let Ok(row) = usize::try_from(index) else {
                return;
            };
            let Some(tile) = ui.get_screen_wall_tiles().row_data(row) else {
                return;
            };
            let Some(device_id) = remote_flow::canonical_device_id(&tile.device_id) else {
                ui.set_screen_wall_notice(
                    format!(
                        "设备「{}」的 ID 无法用于连接（{}）",
                        tile.name, tile.device_id
                    )
                    .into(),
                );
                return;
            };
            ui.set_remote_id_input(device_id.as_str().into());
            ui.set_remote_tab(0);
            ui.set_screen_wall_notice(
                format!("已填入设备 ID：{device_id}（{}）", tile.name).into(),
            );
            // 与「我的设备 → 连接」「连接」按钮完全相同的流程：缺 6 位连接码时切到 ID
            // 连接页并提示补码，用户填写后点「连接」即可继续。
            connect_from_input(&ui, &connect_context);
        });
    }
    {
        let window_weak = window.as_weak();
        let archive = device_archive.clone();
        window.on_screen_wall_filter(move |filter| {
            let Some(ui) = window_weak.upgrade() else {
                return;
            };
            let filter = devices::normalize_wall_filter(filter);
            ui.set_screen_wall_filter_index(filter);
            refresh_devices(&ui, &archive);
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_screen_wall_compact(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_screen_wall_notice(
                    "精简模式：屏幕墙目前只显示档案卡片，暂不支持切换（会话列表接入后生效）".into(),
                );
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_screen_wall_fullscreen(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_screen_wall_notice(
                    "全屏：屏幕墙暂无实时会话可全屏（连接设备后生效）".into(),
                );
            }
        });
    }
    {
        let window_weak = window.as_weak();
        window.on_screen_wall_select(move || {
            if let Some(ui) = window_weak.upgrade() {
                ui.set_screen_wall_notice(
                    "多选：屏幕墙暂不支持批量操作；点击卡片可直接填写设备 ID 并发起连接".into(),
                );
            }
        });
    }
}

/// 刷新「IP 连接」页的真实近期地址（来自 `settings.json` 的 `recent_lan`）。
pub(super) fn refresh_lan_recent(ui: &MainWindow, settings: &NetworkSettings) {
    let now = devices::current_unix();
    let cards: Vec<IpRecentCard> = settings
        .recent_lan
        .iter()
        .map(|item| IpRecentCard {
            address: item.address.as_str().into(),
            time_label: devices::format_last_seen(Some(item.last_connected_at), now).into(),
        })
        .collect();
    ui.set_ip_recent_cards(std::rc::Rc::new(slint::VecModel::from(cards)).into());
}

/// 用真实设备档案重算「我的设备」列表：过滤/搜索 → Slint `DeviceRecord` 模型，
/// 同时更新档案总数、已信任数、档案路径与加载错误（空态显示用），并联动刷新
/// 「屏幕墙」（[`refresh_screen_wall`]）。
///
/// `device-records` 只是当前过滤/搜索的命中结果；`device-total-count` 与
/// `trusted-device-count` 始终来自整份档案（不受过滤影响）。
pub(super) fn refresh_devices(ui: &MainWindow, archive: &DeviceArchive) {
    let filter = ui.get_device_filter();
    let query = ui.get_device_search_query().to_string();
    let page = archive.page(filter, query.as_str(), devices::current_unix());
    let records: Vec<DeviceRecord> = page
        .items
        .iter()
        .map(|item| DeviceRecord {
            name: item.name.as_str().into(),
            device_id: item.display_id.as_str().into(),
            group: item.group_label.as_str().into(),
            last_seen: item.last_seen.as_str().into(),
            trusted: item.trusted,
            kind: item.kind,
        })
        .collect();
    ui.set_device_records(std::rc::Rc::new(slint::VecModel::from(records)).into());
    ui.set_device_total_count(i32::try_from(page.total).unwrap_or(i32::MAX));
    ui.set_trusted_device_count(i32::try_from(page.trusted).unwrap_or(i32::MAX));
    ui.set_device_store_path(archive.display_path().into());
    ui.set_device_load_error(archive.load_error().unwrap_or("").into());
    refresh_screen_wall(ui, archive);
}

/// 用真实设备档案重算「屏幕墙」模型与文案：筛选后的卡片 → Slint
/// `ScreenWallTile` 模型，指标只陈述档案事实（台数 / 已信任 / 从未连接）。
///
/// 在线 / 链路 / 时延 / 只读等会话字段不在档案里，因此不写入模型：卡片只显示
/// 档案名称、展示 ID、分组、信任标记与占位画面（`tint` 由头像类型决定）。
fn refresh_screen_wall(ui: &MainWindow, archive: &DeviceArchive) {
    let filter = devices::normalize_wall_filter(ui.get_screen_wall_filter_index());
    let page = archive.wall(filter, devices::current_unix());
    let tiles: Vec<ScreenWallTile> = page
        .tiles
        .iter()
        .map(|tile| ScreenWallTile {
            name: tile.name.as_str().into(),
            device_id: tile.display_id.as_str().into(),
            group: tile.group_label.as_str().into(),
            trusted: tile.trusted,
            kind: tile.kind,
            tint: wall_tint(tile.tint),
        })
        .collect();
    ui.set_screen_wall_tiles(std::rc::Rc::new(slint::VecModel::from(tiles)).into());
    ui.set_screen_wall_filter_index(page.filter);
    ui.set_screen_wall_filter_label(
        devices::WALL_FILTER_LABELS[usize::from(page.filter == devices::WALL_FILTER_TRUSTED)]
            .into(),
    );
    ui.set_screen_wall_status(page.status.as_str().into());
    ui.set_screen_wall_metrics(page.metrics.as_str().into());
}

/// 屏幕墙占位画面色调（按头像类型）：手机 / 桌面 / 笔记本 / 平板。
fn wall_tint(tint: i32) -> slint::Color {
    match tint {
        1 => slint::Color::from_rgb_u8(0xDB, 0xEA, 0xFE),
        2 => slint::Color::from_rgb_u8(0xE0, 0xE7, 0xFF),
        3 => slint::Color::from_rgb_u8(0xD1, 0xFA, 0xE5),
        _ => slint::Color::from_rgb_u8(0xFE, 0xF3, 0xC7),
    }
}
