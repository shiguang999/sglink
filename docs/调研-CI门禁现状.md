<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# CI 门禁说明（workspace 当前门禁）

> 2026-12-26 · 对应 `.github/workflows/` 更新（旧 M1/CrossDesk workflow 停用保留 + 新增 `workspace-ci.yml`）。
> 本文只说明 CI 的**现状、覆盖范围与未验证项**；门禁命令本身以 `scripts/verify-all.sh` 与 `scripts/check-conventions.sh` 为准。

## 1. 现状一览

| workflow | 状态 | 说明 |
|---|---|---|
| `workspace-ci.yml` | **当前** | 唯一的当前门禁：ubuntu-latest 跑 fmt / clippy / test / `check-conventions.sh --strict` |
| `linux-ci.yml` | legacy，已停用 | 旧 M1/CrossDesk Linux CI（fmt/clippy/test + NAPI 冒烟 + control 冒烟 + Docker 构建 `client/`）。job 级 `if: false` 永不运行，保留历史 |
| `android-apk.yml` | legacy，已停用 | 旧 CrossDesk/M1 双 ABI APK（xmake/NDK + `scripts/build-android-apk.sh`）。`if: false` |
| `macos-app.yml` | legacy，已停用 | 旧 CrossDesk macOS 桌面构建（xmake `client/`）。`if: false` |
| `macos-ios.yml` | legacy，已停用 | 旧 iOS xcframework + Swift 模拟器示例。`if: false` |
| `windows-build.yml` | legacy，已停用 | 旧 Windows 构建（xmake `client/` + `SgLink-Legacy.exe` 壳）。`if: false` |

停用方式：5 个旧 workflow **不删除**，在 job 上加 `if: false`（不管 `push` tag 还是手动 `workflow_dispatch` 都不会执行），并在文件头加 `LEGACY / 已停用` 注释指向本说明。YAML 仍合法，`if: false` 是 job 级条件，不会让工作流解析失败。需要恢复某条旧流水线时：去掉对应的 `if: false` 并验证其脚本仍可用（它们依赖的 `client/`、旧脚本是 legacy，可能已漂移）。

> 主仓库在 Gitee；`.github/workflows/` 只在 GitHub 镜像仓库（启用 GitHub Actions）时才会运行。`.workflow/sglink-ci.yml` 是 Gitee 侧的另一套历史配置，本轮未改。

## 1.1 已实跑（2026-12-26，重要）

`workspace-ci.yml` 在 GitHub Actions **真实运行过一次并全绿**：

| 项 | 值 |
|---|---|
| run id | **51925849365**（commit `9d5050f`，`push` 到 `dsh-1.0`） |
| job | `workspace gate (ubuntu, rust 1.100.1)` — **completed success** |
| 耗时 | 09:06:18Z → 09:15:43Z（**9 分 25 秒**） |
| 步骤 | checkout ✅ → toolchain 1.100.1 ✅ → cache ✅ → Linux 系统依赖 ✅ → 脚本可执行 ✅ → **cargo fmt ✅** → **cargo clippy ✅** → **cargo test ✅**（716 tests）→ **check conventions (strict) ✅** |
| 含义 | **Linux 平台全量验证通过**（此前只有 macOS 本机）；也验证了 `workspace-ci.yml` 的 apt 依赖清单可用 |

### 1.2 三平台全绿（2026-12-26，S17）

run **51955535866**（commit `7ff900c`）**macOS + Windows + Ubuntu 三个 job 全部 success**（各 13 步：fmt / clippy / test / conventions --strict）：

| job | 耗时 | 结论 |
|---|---|---|
| workspace gate (ubuntu, rust 1.100.1) | 13:38:19Z → 13:42:14Z（3m55s） | ✅ |
| workspace gate (windows-latest) | 13:38:15Z → 13:48:43Z（10m28s） | ✅ |
| workspace gate (macos-latest) | 13:38:17Z → 13:50:09Z（11m52s） | ✅ |

**CI 暴露并修复的真实问题**（本机 macOS 单平台看不到）：
1. `crates/platform/sglink-ffi` 的 `cfg(windows) win_link_abi`：`into_raw_socket() as u64` 触发 `unnecessary_cast`（Windows 上 RawSocket 就是 u64）→ 改为直接返回。
2. `crates/frozen/sglink-p2p/tests/quic_over_punch.rs`：用 `0.0.0.0` 地址打洞，Windows 上不可路由（macOS 恰好走 loopback）→ 复用 `reachable()` 映射 127.0.0.1。
3. `crates/frozen/sglink-p2p/tests/punch_local.rs`：CI 网络下 `send_to` 返回 HostUnreachable → 容忍发送错误（断言不变）。
4. `crates/core/sglink-stream/src/source.rs` 的 `min_interval` 单测：CI 冷启动调度慢，150ms 只抓 2 帧 → 改为等 ≥3 帧或 3s 超时。
5. 三个 `sglink-ui` LinkService 集成测试固定端口在 CI 上 TIME_WAIT/占用 → 改临时端口。
6. `scripts/check-conventions.sh` **macOS 自带 bash 3.2** 把全角字符并入变量名（`$legacy_present（` → unbound variable）→ 12 处 `$var` 改 `${var}`。

旧 `linux-ci.yml` 在停用前（commit `45719cb`/`df6c25d`/`90c127d`）连续失败，属旧 M1/CrossDesk 脚本失效，已随 `if: false` 停用。

## 2. `workspace-ci.yml` 设计

触发：`push` 到 `dsh-1.0` / `main`、任意 `pull_request`、`workflow_dispatch`。权限 `contents: read`；同 ref 的新运行取消上一轮（`concurrency`）。

唯一 job `workspace-gate`（ubuntu-latest，timeout 120 分钟）：

| 步骤 | 命令 / 动作 |
|---|---|
| checkout | `actions/checkout@v4` |
| Rust 工具链 | 不覆盖版本：由仓库 `rust-toolchain.toml` 决定（`channel = "1.100.1"`，components rustfmt/clippy/rust-src）；步内 `rustup show` 触发 rustup 自动安装并打印版本 |
| 缓存 | `Swatinem/rust-cache@v2`（cargo registry/git + target） |
| Linux 系统依赖 | `apt-get install`：见 §3 |
| 脚本可执行位 | `chmod +x` + `bash -n` 两个校验脚本（防 checkout 丢可执行位） |
| 1 | `cargo fmt --all -- --check` |
| 2 | `cargo clippy --workspace --all-targets -- -D warnings` |
| 3 | `cargo test --workspace` |
| 4 | `./scripts/check-conventions.sh --strict` |

**与 `scripts/verify-all.sh` 的关系**：门禁步骤与 `./scripts/verify-all.sh --strict` 完全等价（fmt → clippy → test → conventions `--strict`），但拆成独立 step 便于在 Actions 页面一眼看出失败环节。区别：CI 直接调各命令；`verify-all.sh` 是本地一键入口（默认非 strict；`--with-legacy-smoke` 的 control/NAPI 冒烟**不**进 CI）。若两者在将来漂移，以 `verify-all.sh` 的顺序为准并同步本 workflow。

**`--strict` 前提**：`check-conventions.sh --strict` 把任何 WARN 都视为失败（文档命名、SPDX、截图编号、`tests/support`、crate README 等任一警告都会红灯）。本机验证时工作区为 **ERROR 0 / WARN 0**、`--strict` 退出 0；若其他并行工作引入 WARN，CI 会如实红灯——先清 WARN 再合入，不要改回非 strict 绕过。说明文档命名为 `调研-CI门禁现状.md`（`调研-*` 前缀符合 §4.5；曾用 `CI-门禁说明.md` 会触发「未归入类别前缀」WARN，故改名）。

## 3. Linux 依赖评估（为什么装这些包）

依赖是按 `Cargo.lock` 在本机用 `cargo tree -p sglink-ui --offline` + 直接读 crates 源码核对得到的（macOS 本机，**未在 Ubuntu 上实跑**）：

| 依赖来源 | Linux 构建需求 | 对应 apt 包 |
|---|---|---|
| `openh264-sys2 0.9.10`（`openh264` 的 `source` feature，被 `sglink-media` / `sglink-ui` / `sglink-android` 依赖） | C 编译器 + nasm 汇编（失败会回退，但默认尝试） | `build-essential`、`nasm` |
| `opusic-sys 0.7.9`（`opus` bundled，`sglink-audio`） | cmake + C 编译器；不需要系统 libopus | `cmake`、`build-essential` |
| `libspa-sys` / `pipewire-sys 0.10.1`（`xcap 0.11.0` 的 Linux 目标**无条件**依赖，用于 xcap 的 PipeWire 录屏路径） | `system-deps` 探测 `libspa-0.2` / `libpipewire-0.3` 的 `.pc` 与头文件；`bindgen` 需要 `libclang` | `libpipewire-0.3-dev`、`libspa-0.2-dev`、`clang`、`libclang-dev`、`pkg-config` |
| `alsa-sys 0.4`（`cpal 0.18.2` Linux 后端，`sglink-audio`） | `pkg-config` 探测 `alsa` | `libasound2-dev`、`pkg-config` |
| `winit 0.30`（Slint `backend-winit`）/ `i-slint-backend-winit` / `glutin` | X11 走 `x11rb` + `x11-dl`（dlopen），Wayland 走 `wayland-backend/dlopen`，xkbcommon 走 `xkbcommon-dl`（dlopen）；编译期需要头文件/链接存根，运行期才需要显示服务器 | `libx11-dev`、`libxcb1-dev`、`libxkbcommon-dev`、`libxkbcommon-x11-dev`、`libxcursor-dev`、`libxrandr-dev`、`libxi-dev`、`libxinerama-dev`、`libxtst-dev`、`libgl1-mesa-dev`、`libegl1-mesa-dev`、`libegl1` |
| Slint 文本/字体（`fontconfig`/`freetype`/`fribidi`/`harfbuzz`/`dbus-1` 等传递依赖） | 头文件 + `pkg-config` | `libfontconfig1-dev`、`libfreetype6-dev`、`libfribidi-dev`、`libharfbuzz-dev`、`libdbus-1-dev` |
| `enigo`（输入注入）：默认 `x11rb` feature | 纯 Rust x11rb 协议实现；不需要 `libxtst` 头文件（仍装 `libxtst-dev` 以防 `x11-dl` 运行时 dlopen） | 见上 |

说明：
- 安装不用 `|| true`，缺库或 apt 源失败会让 job 失败，避免“带着缺库继续跑”。
- 不需要 `libudev`（当前 `sglink-ble` 是纯 Rust 广播编解码，不依赖 bluez/btleplug）。
- 不需要系统 `libopus`/系统 `openh264`（两者都是 bundled 源码构建）。
- 不安装/不启动 Xvfb、PipeWire daemon、ALSA 声卡、GPU 驱动：job 只跑构建与测试，**不需要**显示器、声卡、dbus 会话。真实 GUI 启动、屏幕采集、音频设备的冒烟**不在** CI 覆盖范围（见 §4）。

## 4. 覆盖 / 不覆盖

**覆盖**（Linux x86_64，debug 测试）：`cargo fmt` 格式、`clippy --workspace --all-targets -D warnings`、`cargo test --workspace`（workspace 25 个成员：24 个 `crates/<group>/sglink-*` + `apps/android/rust` 的 `sglink-android` 宿主单测）、`check-conventions.sh --strict`。

**不覆盖**（保持现状，不在本次 CI 范围内）：
- GitHub 上实际执行结果（本机为 macOS，**未实测** Ubuntu runner / apt 安装 / 完整 `cargo test`；需首次 push/PR 后看 Actions 结果）。
- GUI 运行、X11/Wayland 真实采集、音频设备枚举/播放、输入注入的集成测试（需显示器/声卡/dbus；部分音频 I/O 测试本就 `#[ignore]`）。
- macOS / Windows 构建与各自平台后端、macOS 可选 `vt-probe` feature、Android 真机/NDK/APK 构建（旧 APK workflow 已停用，新 Android 工程门禁未接入）。
- web / Node / NAPI 冒烟、control plane HTTP 冒烟（旧 M1 `--with-legacy-smoke`，不进 CI）。
- 旧 M1/CrossDesk 5 条 workflow（已禁用，不运行）。

**可选后续**：`macos-latest` 的 media/audio job（macOS 本机已跑通全量，暂未加进 CI 以控制耗时与 runner 成本）；Android Rust 的宿主单测已包含在 `cargo test --workspace` 内（`sglink-android` 是 workspace 成员），NDK/APK 构建未接入；`cargo deny` / `audit`。

## 5. 本机已验证 / 未验证

- **已验证**（2026-12-26，macOS 本机）：全部 6 个 workflow 通过 YAML 1.2 解析（npm `yaml` 的 `core` schema；Ruby Psych 是 YAML 1.1，会把 `on:` 读成 `true:`，不用于结构校验）；5 个旧 workflow 的 job 均带 `if: false`；`workspace-ci.yml` 触发（push 仅 `dsh-1.0`/`main` + `pull_request` + `workflow_dispatch`）/权限/步骤结构正确；`bash -n scripts/check-conventions.sh scripts/verify-all.sh` 通过；`./scripts/check-conventions.sh --strict` 退出 0（ERROR 0 / WARN 0）；`cargo fmt --all -- --check` 通过。
- **未验证**：GitHub Actions 真实运行（Ubuntu 依赖安装、`cargo clippy`/`cargo test --workspace` 在 Linux 上通过、`--strict` 在 CI 的退出码、Ubuntu runner 上 rustup 按 `rust-toolchain.toml` 自动安装 1.100.1 是否成功）—— 本机不能实测 GitHub runner，`act` 不可用；首次 push/PR 后以 Actions 结果为准。

## 6. 维护注意

- 改门禁顺序/命令时同步：`scripts/verify-all.sh`、`.github/workflows/workspace-ci.yml`、本文 §2。
- 新增系统级 crate 依赖（如 Linux 下新的 `-sys` / `pkg-config` / `bindgen` 依赖）时，更新 `workspace-ci.yml` 的 apt 列表与本文 §3。
- `--strict` 红灯先看 `docs/调研-目录清理清单.md` 与 `./scripts/check-conventions.sh` 的 WARN 列表，不要把 CI 改回非 strict 绕过。
