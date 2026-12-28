# SgLink 项目 Agent 协作规则

本文件对本仓库内的助手会话生效（与 `docs/dev/开发规范.md` 配套）。

## 1. 系统配置变更必须确认（强规则）

执行任何**会修改本机系统级配置**的命令前，必须向用户展示「准确命令 + 影响对象 + 回滚方式」，并等待用户明确同意：

- 操作系统配置：`defaults write`、`launchctl`、`systemsetup`、`networksetup`、`/etc`、`/Library`、`~/.config` 系统级文件、防火墙/共享设置
- 服务/守护进程：`brew services`、`systemctl`、自启动项、cron/launchd
- 网络与安全：路由/DNS/hosts/代理、证书信任（Keychain）、防火墙规则
- 工具链/系统软件：系统级安装卸载、默认工具链切换、全局环境变量/shell rc
- 凭据：钥匙串、全局 git config、SSH 配置
- 容器宿主：Docker daemon 配置、Docker Desktop 重启、容器网络/端口策略
- DSH/Agent 配置：插件、bundle、权限/审批策略、profile、全局技能、key 轨长期记忆

**不需要确认**：只读诊断命令、本仓库工作目录内的源码/文档/配置编辑、构建、测试、格式化、提交。

例外：用户已针对**该具体操作**明确授权时可直接执行；用户说“权限全部放开”仅覆盖非系统级操作。

## 2. 代码与提交

- 只使用最新稳定版依赖；禁止 pre-release；安全公告 7 天内响应。
- 复制第三方代码必须在 `LICENSE-files-inventory.md` 与本文件所在仓库的 PR 说明里登记来源/版本/许可/修改点，保留版权头，最小 diff。
- 同一能力只保留一套主实现；架构决策写入 `docs/dev/adr/`。
- 提交前跑 `./scripts/verify-all.sh`（fmt/clippy/test/控制面/NAPI 冒烟）。

## 3. 分支与发布

- 主干分支：`dsh-1.0`（Gitee `weixy0719/sglink`），可直接提交。
- 发布前更新 `CHANGELOG.md` 与对应 `docs/` 文档。

## 4. 验证优先

- 声称“完成/修复”前必须给出可复核证据（日志、测试输出、接口返回、截图）。
- 未验证的事项明确标注“未验证”，不写成完成。
