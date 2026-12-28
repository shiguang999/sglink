<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# apps/desktop — 桌面安装包资源

`packages/ui/sglink-ui` 编译出的 `sglink-ui` 二进制的**安装包资源**（不是 workspace member，
不参与 `cargo build`）。

| 路径 | 用途 |
|---|---|
| `windows/sglink.nsi` | NSIS 3 安装脚本（per-user 安装到 `%LOCALAPPDATA%\SgLink`，开始菜单/可选桌面快捷方式/卸载项） |

配套打包脚本（在仓库 `scripts/`）：

- `scripts/package-macos.sh` — `SgLink.app` + `.dmg` + `.zip`（ad-hoc 签名）
- `scripts/package-windows.ps1` — 组装 stage → 调 `makensis` 出 `SgLink-Setup-<ver>-windows-x64.exe` + 便携 zip

不要直接双击编译 `sglink.nsi`：它依赖打包脚本传入的 `/DVERSION /DVI_VERSION /DSTAGE /DOUTFILE
[/DICON]` 宏。安装布局、日志位置、未验证项见 [`docs/ai/计划-v8-安装包.md`](../../docs/ai/计划-v8-安装包.md)。

CI：`.github/workflows/release.yml`（tag `v*` 或手动触发）。
