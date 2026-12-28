# 用 GitHub Actions 构建 SgLink 全平台（免费额度说明）

## 1. 免费吗？

GitHub Actions 对 **公开仓库免费、无限分钟**（标准 runner）：

| 仓库类型 / 计划 | 免费额度 | 计费倍率 |
|---|---|---|
| **Public 仓库** | **免费不限分钟**（标准 runner） | Linux ×1 / Windows ×2 / macOS ×10 |
| Private + Free | 2,000 分钟/月 + 500MB 存储 | 同上（macOS 很耗额度） |
| Private + Pro | 3,000 分钟/月 | 同上 |
| Private + Team | 3,000 分钟/月 | 同上 |

> 结论：**把仓库设为 Public，Linux/Windows/macOS/Android 全部免费跑**；
> 若私有，Windows 一个 job 约 10 分钟按 20 分钟计，macOS 10 分钟按 100 分钟计，很快耗尽。
> 以 GitHub 当前页面（Settings → Billing）为准。

## 2. 怎么用（主仓库在 Gitee 的情况下）

### 方式 A：GitHub 建镜像仓库（推荐）

```bash
# 在 GitHub 新建空仓库（Public，比如 weixy0719/sglink）
cd sglink
git remote add github https://github.com/<你的账号>/sglink.git
git push github dsh-1.0:main
```

之后每次更新，一条命令同步：

```bash
git push github dsh-1.0:main --force
```

镜像仓库里 **`.github/workflows/` 已就绪**，推送即触发。

### 方式 B：Gitee → GitHub 定时同步

Gitee 仓库设置里有「仓库镜像管理」可配置推送到 GitHub（需 GitHub token）。

## 3. 已内置的工作流

| 文件 | runner | 内容 | 触发 |
|---|---|---|---|
| `.github/workflows/linux-ci.yml` | ubuntu-22.04 | fmt/clippy/测试 + NAPI 冒烟 +（手动时）Linux 客户端 Docker 构建 | push / PR / 手动 |
| `.github/workflows/windows-build.yml` | windows-2022 | Rust DLL + xmake 编译 exe → `sglink-win-x64.zip` | 手动 / tag |
| `.github/workflows/android-apk.yml` | ubuntu-22.04 | Android SDK/NDK + Rust 双目标 → `sglink-android-arm64.apk` | 手动 / tag |
| `.github/workflows/macos-ios.yml` | macos-14 | iOS 静态库 + xcframework + Swift 模拟器编译 → `SgLinkCore.xcframework` | 手动 / tag |

> HarmonyOS HAP 不在 GitHub Actions 内（需要 DevEco Studio，无 Linux 版）；在 Windows/macOS 本机构建。

## 4. 运行与下载产物

1. GitHub 仓库 → **Actions** 标签页 → 选左侧工作流 → 右侧 **Run workflow**
2. 跑完在对应 run 页面底部 **Artifacts** 下载：
   - `sglink-win-x64.zip`
   - `sglink-android-apk`（内含 `sglink-android-arm64.apk`）
   - `SgLinkCore.xcframework`
   - `linux-client`（手动触发时）

## 5. 注意点

- **不需要任何 Secrets**：目前流程不涉及签名证书（APK 用 CI 内临时 debug keystore；iOS 只出静态库/xcframework）
- 首次跑会下载依赖（cargo 缓存后更快）；macOS runner 免费但计费倍率高（私有仓库注意）
- macOS 工作流里 xcframework 的模拟器切片名是 `ios-arm64_x86_64-simulator`（Xcode 15+ 合并切片）；
  若 Xcode 版本不同，按 `find ... -name '*.a'` 输出调整 `-L` 路径
- Android 工作流复用 `scripts/build-android-apk.sh`（需要 bash；ubuntu runner 天然支持）
- Windows 工作流复用 `scripts/build-windows.ps1` 的等价步骤（在 workflow 内联）

## 6. 如果不想用 GitHub

- **Gitee Go**：`.workflow/sglink-ci.yml` 已有 Linux Rust 检查；可在 Gitee Go 里加 Windows/Android 执行机
- **自建 runner**：GitHub Actions 支持 self-hosted（Windows 机器注册为 runner 即可跑 Windows 构建，且不耗免费分钟）
