# ADR-0002：Android 被控端进首版并接受杀软误报

- **状态**：已接受
- **日期**：2026-12-05
- **决策人**：项目 owner（用户确认："B：首版就做并接受误报"）
- **关联**：《技术框架 v1.1》0.1、5.5、8.5；《技术验证清单》S10

## 背景

PRD FR-3 要求"PC→手机"方向可用。Android 是唯一能做被控的手机平台（鸿蒙手机无公开输入注入 API，iOS 不允许）。但"MediaProjection（录屏）+ AccessibilityService（无障碍注入）"这一权限组合是远控木马的典型启发式特征：RustDesk 每次发版都被 Microsoft Defender / Sophos / OPPO(Avast) 报 PUP（[#12514](https://github.com/rustdesk/rustdesk/issues/12514)、[#13810](https://github.com/rustdesk/rustdesk/issues/13810)），无根治方案。用户确认首版即做，接受误报。

## 候选方案

| 方案 | 优点 | 缺点 |
|---|---|---|
| A. 首版不做 Android 被控 | 无审核/报毒风险 | PRD 方向缺失；Android 用户无法被协助 |
| B. 首版做，minimal 权限 + 双 flavor + 申诉（本决策） | 满足 PRD；误报可控可解释 | 需持续申诉；商店分发受限 |
| C. 首版做，照抄 RustDesk 权限集 | 功能最全 | 误报率高，商店/用户信任风险大 |

## 决策

采用 **B**：Android 被控端进 M1；权限严格采用 mxpyrd 式最小集（仅 `INTERNET`、`ACCESS_NETWORK_STATE`、`FOREGROUND_SERVICE`、`FOREGROUND_SERVICE_MEDIA_PROJECTION`、`POST_NOTIFICATIONS`、`WAKE_LOCK` + 无障碍服务声明）；不申请开机自启/悬浮窗/全盘存储/电池豁免；提供 `controller-only` 与 `full` 两个 flavor；每版做 VirusTotal 扫描与厂商申诉。

## 理由

1. 实测 mxpyrd v2.1.0（同为"录屏+无障碍"被控）权限集仅 6 项，未见报毒记录；差异主要在开机自启/悬浮窗/全盘存储/电池豁免四类高危权限与流行度/滥用史，而非开源与否。
2. 用户已明确接受误报，产品目标定为"压低误报 + 可申诉"，而非"零误报"。
3. 双 flavor 让公开渠道只分发主控端，被控端走官网/企业分发，兼顾合规与功能。

## 后果

- 正面：满足 PRD 方向；误报可量化、可申诉；不阻塞首版。
- 代价：被控端可能无法上架部分商店；需长期维护申诉材料；待机耗电需监控（无障碍常驻）。
- 需同步：`docs/ai/archive/技术框架-v1.md` 8.5、`docs/ai/archive/技术验证清单.md` S10、即将建立的 `docs/platform/android.md`。
- 重新评估触发条件：出现 trojan/spyware 级命名或国内商店直接拒收且申诉无果；或厂商远程协助 API 开放可替代。