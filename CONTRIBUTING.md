# 贡献指南（Contributing to SgLink）

感谢参与 SgLink。本项目遵循《开发规范》（[docs/dev/开发规范.md](docs/dev/开发规范.md)），提交前请先通读。

## 1. 开发环境

| 组件 | 版本（2026-12 基线） |
|---|---|
| Rust | 1.100.1+（`rust-toolchain.toml` 固定） |
| Android | SDK 36 / NDK r30（`scripts/build-android-rust.sh`） |
| 其他 | Xcode（macOS 构建）、MSVC（Windows 构建）、Docker（服务端） |

依赖版本以《开源组件清单》为准，不允许"本地装了个旧版也能跑"。

## 2. 构建与测试

```bash
# Rust workspace（24 个共享 crate + apps/android/rust）
cargo build --workspace --locked
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# 规范 + 文档链接自检
./scripts/check-conventions.sh --strict
python3 scripts/check-doc-links.py

# 一键门禁（等价于以上）
./scripts/verify-all.sh --strict
```

跨平台编译与协议 golden vector 测试由 CI 负责；本地至少保证自己改动的目标平台能编过。
Android APK 构建见 `./scripts/build-android-rust.sh`；桌面安装包见 `scripts/package-macos.sh` / `scripts/package-windows.ps1`。

## 3. 提交规范（Conventional Commits）

```
feat(scope): 新增...
fix(scope): 修复...
docs(scope): 文档...
refactor(scope): 重构...
perf(scope): 性能...
test(scope): 测试...
build(scope)/ci(scope)/chore(scope): ...
```

- 正文说明"为什么"与影响范围；关联 issue/PRD 编号。
- 一个 commit 只做一件事；PR ≤400 行改动，大改拆多个 PR。
- 提交前必须跑过第 2 节本地门禁。

## 4. 新增依赖

1. 在《开源组件清单》登记（版本 / 发布日期 / 许可 / 用途），版本必须来自官方渠道核实。
2. 至少比较 2 个候选，说明选择理由（维护活跃度、许可、体积、平台支持）。
3. 更新 `Cargo.lock`/`pubspec.lock`/`pnpm-lock.yaml` 并提交。
4. 禁止引入 GPL/AGPL 不兼容（NC/专有）依赖；黑名单见《开源组件清单》第 3 节。

## 5. 复用外部代码

- 只允许 AGPL-3.0 兼容的代码；在 `LICENSE-files-inventory.md` 登记来源、版本、许可、修改点。
- 保留原版权头；MPL 文件改动单独标注。
- 引用 demo（RustDesk/CrossDesk/NectarLink）代码前先看《技术框架》8.3 与《参考项目》。

## 6. 测试要求

- 新逻辑必须有单测；协议/加密/状态机必须有 golden vector 或属性测试。
- Bug 修复必须先加回归测试。
- 平台相关代码需要至少一个目标平台的 smoke 证据（日志/录屏/截图）。

## 7. PR 检查清单

- [ ] 关联 PRD 条款 / ADR
- [ ] 包结构与依赖方向未被破坏
- [ ] 无 `unwrap`/阻塞调用/敏感信息日志
- [ ] 新逻辑有测试；协议变更有 golden vector
- [ ] 依赖变更已登记、许可合规
- [ ] 文档 / CHANGELOG 已更新
- [ ] CI 全绿、1 名 reviewer 通过

## 8. 安全与行为准则

- 漏洞请勿公开提 issue，按 [SECURITY.md](SECURITY.md) 私下报告。
- 参与本项目即表示同意遵守 [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)（M0 补齐，先按 Contributor Covenant 2.1 执行）。
