# desk-gitea-demo 开源许可检查报告

- 检查日期：2026-12-22
- 检查目录：`/Volumes/HDD_1T/WorkSpace/my/sglink/desk-gitea-demo`
- 参照项目：SgLink 根 [Cargo.toml](/Volumes/HDD_1T/WorkSpace/my/sglink/Cargo.toml) 声明 `AGPL-3.0-or-later`
- 检查范围：7 个 Gitea 仓库组，共 13 个上游项目/子仓库；许可证文件、README/manifest 中的许可声明、文件头 SPDX、许可目录。
- 对照方式：对照 `gitdemo/` 上游克隆的 Git 对象（`git show HEAD:...`）和各上游 README；`desk-gitea-demo` 的 import 提交中除许可文件缺失外，代码内容基本一致（仅 Windows 脚本换行符差异）。
- 说明：本文是工程合规盘点，不构成法律意见。

## 结论

1. 13 个项目/子仓库在上游都有明确的开放许可来源，**没有发现纯粹的专有或“保留所有权利”项目**。
2. **不能自由使用的是 PiuLink 的独立自有组件（PolyForm Noncommercial 1.0.0）**：
   - 只允许非商业用途；商用需另行取得授权。
   - 它不是 OSI 开源许可，带有非商业限制，**不能并入 SgLink 的 AGPL-3.0-or-later 代码，也不能随 AGPL 产品分发**。
3. **PiuLink 的 Windows 麦克风驱动基于 Microsoft 示例，采用 MS-PL**：FSF 将 MS-PL 列为与 GNU GPL 不兼容（<https://gnu.org/licenses/license-list.html>）。不要把该驱动合入 AGPL 代码；如只作为独立驱动单独分发，需单独评估其义务。
4. 其余项目允许使用、修改和复用，但都是**带义务的许可**（保留许可证/版权/NOTICE、注明改动、提供对应源码、同许可分发等），并须与 AGPL 的源码提供义务一起履行。
5. **当前这批 Gitea 副本缺少 40 个许可/声明文件**（9 个项目受影响）：crossdesk 三个仓库、mxpyrd 四个仓库、nectarlink、piulink。许可证缺失不会让代码变成公有领域，但会让当前副本的合规证据不完整，**分发前必须从上游补回**。另外有 4 个子模块目录是空的，源码不完整。

## 逐项目许可矩阵

| 项目（desk-gitea-demo 下） | 许可证 | 能否修改/复用 | 主要条件 |
|---|---|---|---|
| DD-Remote | Apache-2.0 | ✅ 可以 | 保留 LICENSE + NOTICE；写明修改；保留第三方声明 |
| localsend | Apache-2.0 | ✅ 可以 | 保留 LICENSE、版权声明；写明修改 |
| crossdesk/crossdesk | GPL-3.0-only | ✅ 可以 | 合入部分仍受 GPLv3-only 约束；分发需提供源码并保留声明；可用 GPLv3 §13 与 AGPLv3 组合 |
| crossdesk/crossdesk-server | LGPL-3.0 | ✅ 可以（有义务） | 提供 LGPL 源码、许可证和重链接/替换手段；修改的库需按 LGPL 提供源码 |
| crossdesk/crossdesk-web-client | LGPL-3.0 | ✅ 可以（有义务） | 同上；作为独立 Web 前端使用时仍须附许可证与源码 |
| NectarLink core（6 个 crate） | MPL-2.0 | ✅ 可以 | 文件级 copyleft：修改的 MPL 文件继续 MPL 并公开对应源码；保留文件头 |
| NectarLink 桌面/Android/CLI/MCP 及其它 | GPL-3.0-or-later + App Store 附加许可 | ✅ 可以 | 按 GPL 提供源码/声明；保留 App Store 例外文本 |
| NectarLink docs | CC-BY-4.0 | ✅ 可以 | 注明作者和来源 |
| rustdesk/rustdesk | AGPL-3.0 | ✅ 可以 | 分发及网络提供服务时按 AGPL 提供对应源码 |
| rustdesk/rustdesk-server | AGPL-3.0 | ✅ 可以 | 同上 |
| mxpyrd 四个仓库 | GPL-3.0-only | ✅ 可以 | 分发需提供源码并保留声明 |
| PiuLink GPL 部分（engines/rust、piulink-android 等） | GPL-3.0-only | ✅ 可以 | 按 GPLv3 义务；保留上游 notices |
| PiuLink MIT 部分（部分 crate） | MIT | ✅ 可以 | 保留版权和许可文本 |
| PiuLink 独立自有组件 | **PolyForm Noncommercial 1.0.0** | ❌ 不可商用 / 不可并入 AGPL | 仅非商业用途；超越范围需单独授权 |
| PiuLink Windows 麦克风驱动 | **MS-PL** | ⚠️ 不要合入 AGPL | FSF 认为 MS-PL 与 GNU GPL 不兼容；单独分发需单独评估 |

### 各项目细节

#### DD-Remote — Apache-2.0
- 根 `LICENSE` 是 Apache License 2.0；`NOTICE` 含 Adapted code 说明与 bundled 第三方清单（Shizuku、WebRTC/Stream、Tailscale、Jetpack、Lucide、jsQR、NSIS 等）。
- 修改、商用、闭源再分发都允许；必须保留许可证和版权声明、附带 NOTICE、在改动文件中说明修改，并继续遵守随包第三方组件的许可。
- 文件头大量 SPDX 为 Apache-2.0（179+ 处）。`NOTICE` 的第三方项要一起保留。

#### LocalSend — Apache-2.0
- 根 `LICENSE` 是 Apache-2.0（附 Tien Nam Do 版权声明）。
- 可修改复用；保留许可证、版权、显著改动说明。包内 `packages/typed_isolates` 等目录另有 LICENSE，一并保留。

#### CrossDesk — 三仓库三许可
- `crossdesk/crossdesk`：GPL-3.0-only（README 明确写 `GPL-3.0-only`，`plugins/crossdesk/LICENSE` 也是 GPLv3）。
- `crossdesk/crossdesk-server`、`crossdesk/crossdesk-web-client`：LGPL-3.0。
- GPLv3-only 代码可以用 GPLv3 §13 与 AGPLv3 组合；组合后仍有 GPL 义务，不能把那部分改称 AGPL-only 或闭源。
- LGPL 部分：保留 LGPL、允许用户替换/重链接对应库（动态链接更容易满足）；修改的 LGPL 源文件需提供源码。
- 主程序还依赖 MiniRTC 子模块（LGPL-3.0，见 SgLink 内 `client/deps/submodules/minirtc/LICENSE`）等第三方组件；本 Gitea 副本子模块为空（见下）。

#### NectarLink — 混合许可
- 根 `LICENSE` 表格：core 库（nectarlink-core / protocol / adb / ffi / actions / feed-signature）= MPL-2.0；桌面/Android/CLI/MCP/未列出的部分 = GPL-3.0-or-later（带 `LICENSES/APP-STORE-EXCEPTION.md` 的 Store 附加许可）；docs = CC-BY-4.0；third_party 各自许可。
- 处理方式：MPL 按文件级合规，未修改文件保持原样，修改的 MPL 文件继续以 MPL-2.0 提供对应源码；应用层 GPL 按 GPL 合规。与 AGPL 组合没有方向性冲突。
- 文件头 SPDX 与 LICENSE 表基本一致（大量 GPL-3.0-or-later、core 约 300+ 处 MPL-2.0）。
- 商标：`TRADEMARKS.md` 明确规定 NectarLink 名称和 logo 不在软件许可范围内，改名/带新品牌分发，不要用原品牌。
- App Store 附加许可文本自注尚未经律师审阅；如果要走 App Store 分发，建议按原文条件执行。

#### PiuLink — 混合许可，有红线
根 [README](/Volumes/HDD_1T/WorkSpace/my/sglink/desk-gitea-demo/piulink/PiuLink-Community/README.md) 与上游 `LICENSE.md`（当前副本缺失，可在 `gitdemo` HEAD 取到）：

- **PolyForm Noncommercial 1.0.0**：PiuLink 独立自有程序与材料（rendezvous、host 管理程序、独立客户端前端、文档等；无更具体许可的部分）。仅非商业用途，不能商用，不能整合进 AGPL 代码库，需要商业授权。
- **GPL-3.0-only**：`engines/rust/` 串流引擎/隧道/web-session，`piulink-android/`（Moonlight 衍生，另有上游 notices），`assist/client-rust`、`assist/client-macos`，`apps/windows-client/rust-client` 等。可复用，按 GPL 履行。
- **MIT**（部分 Rust crate 的 `Cargo.toml` 明确写 `license = "MIT"`）：`packages/piulink-client-app`、`packages/piulink-host-core`、`packages/piulink-matte-ui`、`apps/linux-client/rust-client`、`apps/linux-host/rust-host`、`apps/windows-host/rust-host`、`apps/linux-suite/rust-suite`、`engines/rust/integration/portable/nix-shim`。可商用、可修改；保留版权和许可。
  - 这些 MIT 声明与根 LICENSE 中 PolyForm 的默认描述存在范围差异；LICENSE 规定具体声明优先。若要大段复用，建议向上游确认并以仓库 manifest 为准留档。
- **MS-PL**：`apps/windows-host/audio-driver/`（基于 Microsoft Windows Driver Samples 的修改）。FSF 认为与 GPL 不兼容，别合并进 AGPL 作品。
- 其他第三方依赖（Opus、OpenSSL、Gradle wrapper、Go 依赖等）按各自许可与 `compliance/THIRD_PARTY_NOTICES.md`。
- “参考”边界：借思路/架构通常不触发复制义务；复制、翻译、改写源代码片段按对应部分的许可证处理。

#### RustDesk 与 RustDesk Server — AGPL-3.0
- `rustdesk/LICENCE`、`rustdesk-server/LICENSE` 都是 GNU AGPLv3，代码版本分别为 1.5.5 / 1.1.17（本副本 `Cargo.toml`）。
- 允许修改、商用，但必须按 AGPL 提供完整对应源码（包括通过网络提供服务时）。SgLink 本身是 AGPL-3.0-or-later，方向兼容。
- RustDesk 的 `libs/enigo`、`libs/scrap` 的 Cargo.toml 单独标 MIT，按各自声明保留。
- `libs/hbb_common` 子模块在本副本为空。

#### mxpyrd 四仓库 — GPL-3.0-only
- `mxpyrd_android`、`mxpyrd_macos`、`mxpyrd_server`、`mxpyrd_windows` 上游根 `LICENSE` 都是 GPLv3；README 写明 GPL-3.0。
- 可修改复用；按 GPL 提供源码并保留声明。当前副本四个 LICENSE 都缺失。

## 当前副本的合规缺口

### 1. 缺失 40 个许可/声明文件（必须补回）

| 位置 | 数量 | 主要包括 |
|---|---:|---|
| crossdesk/crossdesk | 2 | `LICENSE`、`plugins/crossdesk/LICENSE` |
| crossdesk/crossdesk-server | 1 | `LICENSE` |
| crossdesk/crossdesk-web-client | 1 | `LICENSE` |
| mxpyrd/mxpyrd_android | 1 | `LICENSE` |
| mxpyrd/mxpyrd_macos | 1 | `LICENSE` |
| mxpyrd/mxpyrd_server | 1 | `LICENSE` |
| mxpyrd/mxpyrd_windows | 1 | `LICENSE` |
| nectarlink/nectarlink | 25 | 整个 `LICENSES/`：GPL/MPL/CC-BY 等正文、`APP-STORE-EXCEPTION.md` |
| piulink/PiuLink-Community | 7 | `LICENSE.md`、`licenses/` 下 PolyForm/GPL/第三方文本 |

- 这些文件在上游 `gitdemo` 的 Git 对象中仍可读到（如 `git -C gitdemo/crossdesk/crossdesk show HEAD:LICENSE`），可以把它们导出后补回。
- 仅从当前 `desk-gitea-demo` 工作区看，crossdesk 三个仓库和 mxpyrd 四个仓库没有任何根许可证文本；nectarlink、piulink 的根 LICENSE 仍在但引用/配套的许可正文缺失。**用这些副本分发前，先补齐。**

### 2. 子模块未导入（构建会缺代码）

| 目录 | 对应子模块 |
|---|---|
| crossdesk/crossdesk/deps/submodules/minirtc | MiniRTC |
| localsend/support/submodules/flutter | Flutter 子模块 |
| rustdesk/rustdesk/libs/hbb_common | hbb_common |
| rustdesk/rustdesk-server/libs/hbb_common | hbb_common |

四个目录都存在但为空（0 个文件），Gitea 导入没有带 gitlink。使用前需按上游 `.gitmodules` 拉回，并单独核对这些子模块的许可证。

### 3. 第三方依赖里还有需要单独看的项

- CrossDesk 客户端的 `apps/desktop/resources/windows/usbmmidd_v2/License.txt`（Amyuni USB Mobile Monitor，广告提示 + 商用版本提示）不是常见 BSD/MIT 正文，若随 Windows 包分发需审阅并保留其声明。
- 其余各项目 `LICENSES/`、`THIRD_PARTY_NOTICES`、`ThirdPartyLicenses.json`、`additional-notices.json` 中的第三方组件均保留各自许可；本次未逐个对全部依赖做逐文件审计，正式发布前建议跑一次 SBOM/许可证扫描。

## 可照此执行的处理原则

- 可以合入 SgLink 并修改复用：DD-Remote、LocalSend、RustDesk/RustDesk Server、CrossDesk 三仓库、mxpyrd 四仓库、NectarLink 全部、PiuLink 的 GPL/MIT 部分。
- 需要按许可证履行义务：保留许可/版权/NOTICE、注明修改、附第三方声明、提供对应源码；AGPL 项目还要满足网络使用场景的源码提供义务。
- 不能使用：PiuLink 的 PolyForm Noncommercial 独立组件；PiuLink MS-PL 麦克风驱动不要合入 AGPL 作品。

## 附：缺失文件清单（40）

```
crossdesk/crossdesk/LICENSE
crossdesk/crossdesk/plugins/crossdesk/LICENSE
crossdesk/crossdesk-server/LICENSE
crossdesk/crossdesk-web-client/LICENSE
mxpyrd/mxpyrd_android/LICENSE
mxpyrd/mxpyrd_macos/LICENSE
mxpyrd/mxpyrd_server/LICENSE
mxpyrd/mxpyrd_windows/LICENSE
nectarlink/nectarlink/LICENSES/AFL-2.1.txt
nectarlink/nectarlink/LICENSES/APP-STORE-EXCEPTION.md
nectarlink/nectarlink/LICENSES/Apache-2.0.txt
nectarlink/nectarlink/LICENSES/BSD-2-Clause.txt
nectarlink/nectarlink/LICENSES/BSD-3-Clause.txt
nectarlink/nectarlink/LICENSES/CC-BY-4.0.txt
nectarlink/nectarlink/LICENSES/CC0-1.0.txt
nectarlink/nectarlink/LICENSES/FTL.txt
nectarlink/nectarlink/LICENSES/GPL-3.0-or-later.txt
nectarlink/nectarlink/LICENSES/HPND-sell-variant.txt
nectarlink/nectarlink/LICENSES/HPND.txt
nectarlink/nectarlink/LICENSES/ICU-73.txt
nectarlink/nectarlink/LICENSES/IJG.txt
nectarlink/nectarlink/LICENSES/Imlib2.txt
nectarlink/nectarlink/LICENSES/LGPL-2.1-or-later.txt
nectarlink/nectarlink/LICENSES/LGPL-3.0-only.txt
nectarlink/nectarlink/LICENSES/Libpng.txt
nectarlink/nectarlink/LICENSES/Lucide-ISC.txt
nectarlink/nectarlink/LICENSES/MIT-open-group.txt
nectarlink/nectarlink/LICENSES/MIT.txt
nectarlink/nectarlink/LICENSES/MPL-2.0.txt
nectarlink/nectarlink/LICENSES/Unicode-3.0.txt
nectarlink/nectarlink/LICENSES/X11.txt
nectarlink/nectarlink/LICENSES/Zlib.txt
nectarlink/nectarlink/LICENSES/libpng-2.0.txt
piulink/PiuLink-Community/LICENSE.md
piulink/PiuLink-Community/licenses/Gradle-8.13.txt
piulink/PiuLink-Community/licenses/OpenSSL-1.1.1q.txt
piulink/PiuLink-Community/licenses/Opus-1.5.2.txt
piulink/PiuLink-Community/licenses/PiuLink-Notice.txt
piulink/PiuLink-Community/licenses/PolyForm-Noncommercial-1.0.0.txt
piulink/PiuLink-Community/licenses/Protobuf-3.25.5.txt
```
