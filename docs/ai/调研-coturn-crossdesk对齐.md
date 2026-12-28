# 调研：coturn（STUN/TURN）与 crossdesk 逐项对齐 + Docker 化实测

> 任务：**task-66 / WP19b**。日期：**2026-12-27**。
> 基准参考（C++，未改动）：`desk-gitea-demo/crossdesk/crossdesk-server/src/turn_credentials.{h,cpp}`、
> `ice_server_config_issuer.{h,cpp}`、`signal_server.cpp` 的 ICE 下发 handler，以及
> `crossdesk-server/docs/{NATIVE_EN.md,DEPLOYMENT_EN.md}` 里的 coturn 部署段。
> 本文产出对应改动：`packages/domain/sglink-server/src/turn.rs`（+ 单测/集成测试）、
> `deploy/coturn/{compose.coturn.yaml,README.md,turnserver.conf.example}`、本文件。
> 相关：[连接与端口方案-v7-四级回落.md](../deploy/连接与端口方案-v7-四级回落.md) ·
> [调研-真实STUN-TURN-联调.md](调研-真实STUN-TURN-联调.md) ·
> [调研-coturn-multiplex-peer-实测.md](调研-coturn-multiplex-peer-实测.md) ·
> [deploy/coturn/README.md](../../deploy/coturn/README.md)

## 0. 结论（先看）

**与 crossdesk 的架构取向完全一致**：`sglink-server` 只负责**签发短期 TURN 凭据**（coturn REST
`use-auth-secret`：`username=<expiry>:<name>`、`password=base64(HMAC-SHA1(secret, username))`）
并**下发 ICE server 列表**；**真正的 STUN/TURN 全部由 coturn 提供**，SgLink 不实现 TURN 协议。

| 项 | 结论 | 证据 |
|---|---|---|
| HMAC-SHA1 凭据算法 | ✅ 与 crossdesk **逐字节一致**（`base64(HMAC-SHA1(secret, "<expiry>:<name>"))`，标准 base64 带 padding） | 已知向量双向验证；本服务签发的凭据被真实 coturn 接受（§5.4） |
| ICE server 下发的**多 server / URL 校验 / `turns:` 拒绝 / 默认端口 3478 / 8+8 上限 / 规范化去重** | 本次**补齐**，落在 `turn.rs` 的 `parse_ice_url` / `IceServerConfig` / `validate_ice_urls`；以**新增字段** `ice_servers`、`turn`、`warnings` 下发，旧字段 `urls` 保持原样 | §2、§3、§4 |
| `ICE list` 里 `stun:` 的**配置入口** | ❌ **仍缺**：`config.rs` 的 `parse_turn_urls` 只接受 `turn:`/`turns:`，填 `stun:` 会在启动时报错 → `ice_servers` 目前只能装 TURN 端点。属**写范围外**（见 §7 F1，附一行修法） | §5.1 实测报错 |
| `turns:` | 校验层**拒绝**（crossdesk 同）；但旧 `urls` 字段仍原样透传（兼容），`warnings` 里明示 | §2、§3 |
| TTL 范围 | 我们 `1..=3600`（`MAX_TURN_TTL_SECS`）vs crossdesk `60..86400`；默认 600 相同 | §1、§6 D3 |
| coturn Docker 化 | ✅ 新增 `deploy/coturn/compose.coturn.yaml`，三套端口方案（v7 9585+池 / multiplex 9585+9586 / crossdesk 3478+池），healthcheck 用镜像自带 `turnutils_stunclient` | §5.3 |
| 真实 TURN 实测 | ✅ 分配 relay + 收发全通：crossdesk 方案（3478）、v7 multiplex（9585/9586）、v7 池（9585，经 compose 起容器 + **本服务签发的凭据**）三组均 5/5 包、0 丢包 | §5.2–§5.4 |

## 1. 审计 A：`TurnCredentialIssuer::IssueAt`（crossdesk）vs `mint_credentials`（SgLink）

crossdesk 源码（`turn_credentials.cpp`）：

```cpp
credentials.expires_at = now_seconds + ttl_seconds_;
credentials.username   = std::to_string(credentials.expires_at) + ":" + user_id;
HMAC(EVP_sha1(), shared_secret_.data(), shared_secret_.size(),
     (const unsigned char*)credentials.username.data(), credentials.username.size(), digest, &digest_size);
credentials.password = Base64Encode(digest, digest_size);   // EVP_EncodeBlock，标准字母表带 padding
```

| # | 项 | crossdesk | SgLink（`packages/domain/sglink-server/src/turn.rs`） | 判定 |
|---|---|---|---|---|
| 1 | 摘要算法 | HMAC-SHA1 | HMAC-SHA1（`hmac::Hmac<Sha1>`） | **一致** |
| 2 | 被签名串 | `username` 原文（`<expiry>:<user_id>`），不含 secret 前缀 | 同 | **一致** |
| 3 | 编码 | `EVP_EncodeBlock` = 标准 base64，带 `=` padding | `base64::engine::general_purpose::STANDARD` | **一致** |
| 4 | username 格式 | `<expiry_unix>:<user_id>` | `<expiry_unix>:<name>` | **一致**（第二部分语义见 #5） |
| 5 | username 的「名字」部分 | `<recipient>:<16 字节随机 hex>`（每次签发唯一，便于审计/区分会话） | 调用方 `name`（默认 `sglink-<8 字节 hex>`；`device_id` 可指定） | **差异（设计取舍）**：SgLink 让凭据带设备名，可读性更好；随机性由默认 name 提供。coturn 只解析第一个 `:` 前的 expiry，两种都合法 |
| 6 | expiry 类型/算术 | `int64_t`，`now+ttl` 溢出检查 | `u64`，`saturating_add`；`try_mint_credentials` 用 `checked_add` + `> i64::MAX` 拒绝 | **等价**（我们的严格版覆盖了 crossdesk 的溢出分支） |
| 7 | 时间源 | `system_clock::now()` 秒 | 调用方传 `unix_secs()`（便于测试注入） | **一致**（可测试性更好） |
| 8 | TTL 校验 | 构造器要求 `ttl != 0`；`IceServerConfigIssuer` 再加 `60..=86400` | HTTP 层 `1..=MAX_TURN_TTL_SECS(3600)`；`try_mint_credentials` 拒绝 0 | **差异**（见 §6 D3） |
| 9 | 错误分支 | 空 secret / 空 user_id / now<0 / 溢出 / 端口 0 / TTL 0 → 抛 `invalid_argument`；HMAC/编码失败 → `runtime_error` | 新增 `TurnCredentialError{EmptySecret,EmptyName,ZeroTtl,InvalidIssueTime}` + `try_mint_credentials`；HMAC 永不失败（任意长度 key） | **补齐**（原先只有 HTTP 层校验，纯函数无守卫） |
| 10 | 返回结构 | `TurnCredentials{host, port, username, password, expires_at}` | `TurnCredentials{username, password, urls, ttl, expires_at}`（host/port 由 URL 列表表达） | **等价**（形状不同，见 §2 #10） |
| 11 | 密码外泄面 | 仅返回给调用方 | 同；`Debug` 未实现（不打印） | **一致** |
| 12 | 每次签发是否唯一 | 是（随机 id 进入 username） | username 默认 `sglink-<hex>` 也唯一；显式 `name` 时可重复（同设备重连） | **符合预期**（同设备复用同一 name 便于 coturn 日志关联） |

## 2. 审计 B：ICE server 配置下发（crossdesk `IceServerConfigIssuer` vs SgLink）

crossdesk：数组形配置（最多 16 组），每组 `urls`（字符串或数组）+ 可选 `shared_secret`；
URL 正则 `^(stun|turn):(\[ipv6\]|host)(:port)?(\?transport=(udp|tcp))?$`；单组最多 32 条、总长 ≤512、
`turns:` 明确拒绝（libnice 后端不支持 TURN/TLS）、`stun:` 不允许 `?transport=`、缺省端口 **3478**、
host 小写化后按 `scheme:host:port?transport=` 去重、STUN≤8 / TURN≤8、同组多个 TURN 必须同 secret；
下发形状 `{"ice":{"version":1,"id":<hex>,"expires_at":...,"servers":[{"urls":[...],"username":...,"credential":...,"expires_at":...}]},"turn":{host,port,username,password,expires_at}}`。

| # | 项 | crossdesk | SgLink 改前 | SgLink 改后（本次） | 判定 |
|---|---|---|---|---|---|
| 1 | 多 ICE server | ✅ 16 组 × 32 URL | ⚠️ 只有扁平 `SGLINK_TURN_URLS`（逗号分隔）原样回给客户端 | ✅ `ice_servers` 按 RTCIceServer 分组（STUN 组无凭据 / TURN 组带凭据），多 URL 共存 | **补齐** |
| 2 | URL 语法校验 | ✅ 正则 + 端口/长度/IPv6 括号规则 | ❌ 只查前缀 `turn:`/`turns:` 且长度 ≤512（`config.rs`） | ✅ `parse_ice_url`：`stun:`/`turn:`、`[ipv6][:port]`、`?transport=udp|tcp`、端口 1–65535、host 字符集、host+port ≤255、URL ≤512 | **补齐** |
| 3 | `turns:` | ❌ 直接拒绝（抛错） | ✅ 允许（配置与下发都放行） | ✅ **ICE 校验拒绝**（`warnings` 明示），旧 `urls` 仍透传（兼容） | **对齐（软拒绝）** |
| 4 | 缺省端口 | **3478** | 无默认（URL 必须写端口；内置默认 `turn:9585?transport=udp` 是「只写端口」的简写） | ✅ 缺省 **3478**；**同时**保留 SgLink 历史简写 `turn:<port>`（host 由客户端按信令主机填）。该简写**不进 `ice_servers`**（浏览器必须有 host），只在旧 `urls` 透传 + `warnings` 说明，见 §6 D1 | **对齐 + 保留扩展** |
| 5 | `stun:` + `?transport=` | ❌ 拒绝 | 无校验 | ✅ 拒绝 | **补齐** |
| 6 | 规范化/去重 | host 小写、补默认端口、TURN 补 `transport=udp`、按 canonical 去重 | ❌ 无 | ✅ `IceUrl::canonical()` 去重（大小写/缺省端口/缺省 transport 视为同一条） | **补齐** |
| 7 | 数量上限 | 32 URL/组、8 STUN、8 TURN、16 组 | ❌ 无上限 | ✅ `MAX_ICE_URLS=32`、`MAX_STUN_ENDPOINTS=8`、`MAX_TURN_ENDPOINTS=8` | **对齐** |
| 8 | per-entry `shared_secret` | ✅ 每组可覆盖 secret | ❌ 单一 `SGLINK_TURN_SECRET` | 保持单一 secret（SgLink 部署模型只有一个 coturn 集群）；文档说明 | **有意差异**（见 §6 D4） |
| 9 | 校验时机 | 构造器抛错 → 服务起不来 | 启动时不校验 | ⚠️ 启动时**逐条校验并跳过**，写入 `warnings` 并 `eprintln!`，另提供严格版 `validate_ice_urls()` 给 CI/脚本 | **有意差异**（见 §6 D2） |
| 10 | 下发形状 | `ice.servers[]` + 扁平 `turn` | 扁平 `username/password/urls/ttl/expires_at` | ✅ 旧字段**全保留** + 新增 `ice_servers[]`（每条含 `urls/username/credential/expires_at`）+ `turn{host,port,username,password,expires_at}` + `warnings[]` | **只加不减** |
| 11 | 只给 Web 端去掉 TURN | ✅ `IsWebControllerId` → 仅 stun | 无角色区分 | 未改（SgLink 的 Web 端也允许走 TURN） | **不适用/保留** |
| 12 | 客户端 URL 端口 | 3478 | 9585（v7，实测必须写控制端口） | 不变（URL 语义），文档强调 | **部署差异**（见 §6 D5） |

### 2.1 差异汇总（一致 / 缺 / 多）

| 分类 | 条目 | 处理 |
|---|---|---|
| **一致** | HMAC-SHA1 + 标准 base64、`username=<expiry>:<name>`、签名串=username 原文、`use-auth-secret`/`static-auth-secret` 语义、TTL 默认 600、`turns:` 不支持、缺省端口 3478、8+8 端点上限、URL 512 长度上限 | 无需改动；本服务签发凭据被真实 coturn 接受（§5.4） |
| **缺（已补）** | 多 ICE server 分组下发、`stun:`/`turn:` 语法校验、`turns:` 拒绝、端口/IPv6/长度校验、大小写+缺省值规范化去重、数量上限、纯函数错误分支（空 secret/name/ttl 0/溢出） | `turn.rs` 新增 `parse_ice_url`/`IceServerConfig`/`IceUrl`/`try_mint_credentials`，HTTP 增 `ice_servers`/`turn`/`warnings`（§3） |
| **缺（本轮未补，写范围外）** | **CLI/env 入口不接受 `stun:`**（`config.rs::parse_turn_urls`）→ 无法从环境变量配置 STUN 端点 | §7 F1 给出修法，待 lead 授权后改 `config.rs` |
| **多（有意保留）** | `turn:<port>` 无 host 简写（crossdesk 无）、坏配置「跳过+告警」而非启动失败、单一 `SGLINK_TURN_SECRET`（crossdesk 支持 per-entry secret）、TTL 1–3600（crossdesk 60–86400）、`turns:` 在旧 `urls` 仍透传、HTTP 层限速/name 白名单（crossdesk 无） | 逐条理由见 §6 D1–D7 |

## 3. 本次改动（只改 `turn.rs` + 测试）

`packages/domain/sglink-server/src/turn.rs`：

1. **新增 ICE URL 解析/校验**（crossdesk 语法）：
   `DEFAULT_ICE_PORT=3478`、`MAX_ICE_URL_LEN=512`、`MAX_ICE_URLS=32`、`MAX_STUN_ENDPOINTS=8`、
   `MAX_TURN_ENDPOINTS=8`、`parse_ice_url()`、`IceUrl{scheme,host,port,transport}`、
   `IceScheme`/`IceTransport`、`IceUrl::canonical()/to_url()`（IPv6 括号往返、host 小写、TURN 默认 `udp`）。
2. **新增 `IceServerConfig`**：`from_urls()`（宽松：跳过坏条目 + 记 `warnings`，带总数/STUN/TURN 上限；
   无 host 的 `turn:<port>` / `stun:<port>` 简写也跳过并告警）、
   `validate_ice_urls()`（严格：返回首个错误，等价 crossdesk 抛错语义）、`groups()`（RTCIceServer 分组：
   STUN 组无凭据 / TURN 组带凭据）、`first_turn_host()`、`warnings()`、`endpoints()`。
3. **新增 `try_mint_credentials()` + `TurnCredentialError`**：补齐 crossdesk 的空 secret / 空 name / TTL 0 /
   时间溢出分支；HTTP handler 改用它（防御性，正常路径不变）。
4. **`TurnRuntime` 增加 `ice: IceServerConfig`**（启动时解析 `SGLINK_TURN_URLS`，坏条目 `eprintln!` 告警）。
5. **`POST /api/turn-credentials` 响应只加不减**：新增 `ice_servers`（RTCIceServer 形状）、`turn`（crossdesk 扁平对象，
   仅当有带主机的 TURN URL 时出现）、`warnings`（有被拒条目时出现）。原有 `ok/username/password/urls/ttl/expires_at` 逐字节不变。
6. **已有 API/函数签名未变**（`turn_password`、`mint_credentials`、`is_expired` 保持原样），只有新增。

## 4. 测试

### 4.1 单元测试（`turn.rs`，新增 6 个）

| 测试 | 覆盖 |
|---|---|
| `ice_urls_parse_with_crossdesk_defaults` | 显式端口/transport、缺省 3478、host 小写、TURN 缺省 `udp`、IPv6 括号与 zone id、`turn:9585` 简写、内置 `DEFAULT_TURN_URL` 可解析 |
| `ice_urls_reject_unsupported_and_malformed_shapes` | `turns:`、非 stun/turn scheme、空 authority、端口 0/65536/非数字、非法 transport、坏 IPv6、含空格 host、`stun:`+transport、URL/host 超长 |
| `ice_server_config_dedupes_groups_and_reports_rejections` | 大小写/缺省 transport 去重、`turns:`/垃圾 URL/无 host 的 `turn:9585` 进 warnings、STUN 组无凭据 / TURN 组带凭据与 `expires_at` |
| `ice_endpoint_and_url_caps_are_enforced` | 8 TURN / 8 STUN / 32 URL 上限 |
| `validate_ice_urls_is_the_strict_form` | 严格版对 `turns:`/端口 0/垃圾/超量返回 `Err` |
| `try_mint_credentials_mirrors_crossdesk_error_branches` | 空 secret / 空 name / TTL 0 / `u64::MAX` 溢出；正常路径产出与已知向量一致 |

保留原 4 个测试（HMAC 已知向量、过期边界与饱和 TTL、限速滑窗、name 字符集）不变。

### 4.2 集成测试（`packages/domain/sglink-server/tests/v2.rs`，新增 1 个，纯新增）

`turn_credentials_expose_crossdesk_aligned_ice_servers`：
- `test_options()` 的 `turn:127.0.0.1:9585?transport=udp` + `turns:...`：
  旧 `urls` 两条原样；`ice_servers` 只有 TURN 一条且 `username/credential/expires_at` 与顶层一致；
  `turn.host=127.0.0.1`、`turn.port=9585`；`warnings` 明示 `turns:` 被拒。
- 多 server：`stun:`（缺 `SGLINK_TURN_URLS` 的 stun 需绕过 config 解析——见 §7 F1，本测试直接用 `ServerOptions` 构造）
  + 两个 TURN（udp/tcp）+ 大小写重复 → 2 组，STUN 组无凭据、TURN 组 2 条 URL，无 warnings。
  > 注：这条路径走 `RunningServer::start_with(ServerOptions)`，**不经过** `config.rs` 的 CLI/env URL 解析，
  > 因此能先证明 `turn.rs` 的 STUN 分组能力；CLI/env 入口的 `stun:` 支持仍待 §7 F1。

### 4.3 验收命令与结果

```bash
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-server        # 全绿（见下）
cargo clippy -p sglink-server --all-targets -- -D warnings
cargo fmt -p sglink-server -- --check
```

```text
# cargo test -p sglink-server   （2026-12-27 实跑）
tests/lib.rs   test result: ok. 13 passed; 0 failed    # 10 个 turn::tests::* + 3 个其它单测
tests/main.rs  test result: ok.  0 passed; 0 failed
tests/config   test result: ok.  7 passed; 0 failed
tests/server   test result: ok.  9 passed; 0 failed
tests/v2       test result: ok. 10 passed; 0 failed
tests/web      test result: ok.  2 passed; 0 failed
doc-tests      test result: ok.  0 passed; 0 failed
# 合计 41 passed / 0 failed
# cargo clippy -p sglink-server --all-targets -- -D warnings  → Finished（无告警）
# cargo fmt -p sglink-server -- --check                        → 无 diff
```

## 5. coturn Docker 化与实测（2026-12-27，远端 `192.168.1.100`）

> 远端 Docker：`export DOCKER_HOST=tcp://192.168.1.100:2375`（Docker 29.10.2 / Docker Desktop 4；
> 宿主为 Windows 内核 → 报错文本是「Only one usage of each socket address」，与 Linux `EADDRINUSE` 等价）。
> 镜像 `coturn/coturn:4.19.2`（Debian 13 trixie，自带 `turnserver/turnadmin/turnutils_{uclient,peer,stunclient}`）。
> 所有测试容器已删除，未触碰宿主上其它容器。

### 5.1 通用参数

```bash
SECRET=sglink-coturn-align-20261227           # 一次性测试 secret，容器已删除
docker run -d --name sglink-coturn-test --restart=no \
  -p 3478:3478/udp -p 3478:3478/tcp -p 50000-50020:50000-50020/udp \
  coturn/coturn:4.19.2 \
  --log-file=stdout --cli=no --no-multicast-peers --fingerprint \
  --use-auth-secret --static-auth-secret="$SECRET" --realm=sglink.test \
  --external-ip=192.168.1.100 --listening-port=3478 \
  --min-port=50000 --max-port=50020 --relay-threads=2 --verbose
```

凭据按 crossdesk 算法生成（Python 独立实现，用于交叉验证）：

```python
import hmac, hashlib, base64, time
secret = b"sglink-coturn-align-20261227"
user = f"{int(time.time())+1800}:align-test".encode()
print(user.decode(), base64.b64encode(hmac.new(secret, user, hashlib.sha1).digest()).decode())
# → 1798348111:align-test  lNxK2rvE4/zSMdJENqYyNU2wsYs=
```

> ⚠️ 实测发现：`SGLINK_TURN_URLS='stun:...,turn:...'` 启动 `sglink-server` 会直接报
> `URL "stun:192.168.1.100:3478" must start with turn: or turns:` —— 这是 `config.rs::parse_turn_urls`
> 的限制（写范围外，§7 F1）。故端到端只用 `turn:` URL。

### 5.2 方案 C（crossdesk：3478 + 端口池）—— 通过

```bash
docker exec sglink-coturn-test sh -c 'nohup turnutils_peer -L 0.0.0.0 -p 13000 -v >/tmp/peer.log 2>&1 &'
# 另一个容器里当客户端，走宿主发布端口（真实 NAT 路径）
docker run --rm --entrypoint turnutils_uclient coturn/coturn:4.19.2 \
  -u '1798348111:align-test' -w 'lNxK2rvE4/zSMdJENqYyNU2wsYs=' \
  -p 3478 -e 172.17.0.2 -r 13000 -n 5 -m 1 -c --no-even-port -v 192.168.1.100
```

```text
INFO IPv4. Received relay addr: 192.168.1.100:50016
INFO start_mclient: tot_send_msgs=5, tot_recv_msgs=5
INFO Total lost packets 0 (0.000000%), total send dropped 1 (16.666667%)
INFO Average round trip delay 5.800000 ms; min = 0 ms, max = 19 ms
```

coturn 侧（鉴权 + 分配 + 通道绑定全 success）：

```text
INFO allocation new, realm=<sglink.test>, username=<1798348111:align-test>, lifetime=777
INFO realm <sglink.test> user <1798348111:align-test>: incoming packet ALLOCATE processed, success
INFO realm <sglink.test> user <1798348111:align-test>: incoming packet REFRESH processed, success
INFO realm <sglink.test> user <1798348111:align-test>: incoming packet CREATE_PERMISSION processed, success
INFO realm <sglink.test> user <1798348111:align-test>: incoming packet CHANNEL_BIND processed, success
```

STUN Binding（3478/UDP）：`INFO IPv4. UDP reflexive addr: 172.17.0.1:39980`（容器网关，NAT 改写源端口，符合预期）。

**错误凭据必须被拒**（证明真的走了 `use-auth-secret`，不是匿名放行）：

```bash
docker run --rm --entrypoint turnutils_uclient coturn/coturn:4.19.2 -u '1798348111:align-test' -w 'wrong-password' ...
```

```text
ERROR credentials of user <1798348111:align-test> are wrong (message integrity does not match any auth secret)
INFO realm <sglink.test> user <1798348111:align-test>: incoming packet message processed, error 401: Unauthorized
```

### 5.3 方案 B（SgLink v7 multiplex：9585 控制 + 9586 中继）—— 通过

```bash
docker run -d --name sglink-coturn-test-v7 -p 9585:9585/udp -p 9586:9586/udp coturn/coturn:4.19.2 \
  --log-file=stdout --cli=no --no-multicast-peers --fingerprint --no-tcp \
  --use-auth-secret --static-auth-secret="$SECRET" --realm=sglink.test \
  --external-ip=192.168.1.100 --listening-port=9585 \
  --multiplex-peer --multiplex-peer-port=9586 --relay-threads=1 --verbose
```

```text
INFO multiplex-peer: 1 thread(s), port range 9586-9587 (IPv4+IPv6 per thread)
INFO multiplex-peer: thread 0 IPv4 socket bound to 172.17.0.3:9586
INFO multiplex-peer: thread 0 IPv6 socket bound to ::1:9587        ← 未打补丁：v4/v6 不同号
INFO IPv4. Received relay addr: 192.168.1.100:9586
INFO start_mclient: tot_send_msgs=5, tot_recv_msgs=5
INFO Total lost packets 0 (0.000000%)
```

（`turnutils_uclient ... -p 9585 -e 172.17.0.3 -r 13000 -n 5 -m 1 -c --no-even-port -v 192.168.1.100`；
与既有结论一致：stock 镜像 IPv6 会多占 9587，同号需 `coturn-multiplex-peer-same-port.patch`；
`relay-threads=1` 下单实例双 relay-only 仍会 400，属于已知限制。）

### 5.4 方案 A（v7 池：compose 起容器 + **本服务签发的凭据** + 健康检查）—— 通过

先用本次改动的 `sglink-server` 签发凭据（默认 TTL 600）：

```bash
SGLINK_TURN_SECRET=sglink-coturn-align-20261227 \
SGLINK_TURN_URLS='turn:192.168.1.100:3478?transport=udp' \
./target/debug/sglink-server --role signal --bind-signal 127.0.0.1:19585 --db /tmp/sglink-turn-e2e.db &
curl -s -X POST http://127.0.0.1:19585/api/turn-credentials \
  -H 'content-type: application/json' -d '{"name":"e2e-align","ttl_secs":600}'
```

```json
{
  "ok": true,
  "username": "1798347354:e2e-align",
  "password": "Yxy1dTtmKULHKrUcsW1mIuRLBCc=",
  "urls": ["turn:192.168.1.100:3478?transport=udp"],
  "ttl": 600,
  "expires_at": 1798347354,
  "ice_servers": [
    {
      "urls": ["turn:192.168.1.100:3478?transport=udp"],
      "username": "1798347354:e2e-align",
      "credential": "Yxy1dTtmKULHKrUcsW1mIuRLBCc=",
      "expires_at": 1798347354
    }
  ],
  "turn": {
    "host": "192.168.1.100",
    "port": 3478,
    "username": "1798347354:e2e-align",
    "password": "Yxy1dTtmKULHKrUcsW1mIuRLBCc=",
    "expires_at": 1798347354
  }
}
```

用这份**本服务签发**的凭据连 coturn（同一 secret）→ 分配成功、5/5 往返：

```text
INFO IPv4. Received relay addr: 192.168.1.100:50008
INFO start_mclient: tot_send_msgs=5, tot_recv_msgs=5
INFO Total lost packets 0 (0.000000%)
# coturn:
INFO allocation refreshed, realm=<sglink.test>, username=<1798347354:e2e-align>, lifetime=600
INFO realm <sglink.test> user <1798347354:e2e-align>: incoming packet CREATE_PERMISSION processed, success
```

→ 直接证明 **SgLink 的 HMAC-SHA1 实现与 crossdesk/coturn REST 完全兼容**（服务端签、coturn 验）。

随后用新 compose 文件（v7 profile）在本机远端起实际部署形态：

```bash
SGLINK_TURN_SECRET=sglink-coturn-align-20261227 \
SGLINK_TURN_EXTERNAL_IP=192.168.1.100 \
SGLINK_TURN_MIN_PORT=50000 SGLINK_TURN_MAX_PORT=50020 \
  docker compose -f deploy/coturn/compose.coturn.yaml --profile v7 up -d
```

```text
Container sglink-coturn  Started
$ docker ps → sglink-coturn  Up 11 seconds (healthy)
$ docker inspect → status=healthy
# healthcheck 日志（exit 0）：
2026-12-27T04:47:22.161+0000 INFO IPv4. UDP reflexive addr: 127.0.0.1:40486
# 容器日志：
WARNING Cannot find config file: turnserver.conf. Default and command-line settings will be used.
INFO ... Discovering relay addresses / Total relay threads ...
```

```bash
docker exec sglink-coturn sh -c 'nohup turnutils_peer -L 0.0.0.0 -p 13000 -v >/tmp/peer.log 2>&1 &'
docker run --rm --entrypoint turnutils_uclient coturn/coturn:4.19.2 \
  -u "$USER" -w "$PASS" -p 9585 -e 172.24.0.2 -r 13000 -n 5 -m 1 -c --no-even-port -v 192.168.1.100
```

```text
INFO IPv4. Received relay addr: 192.168.1.100:50019
INFO IPv4. Received relay addr: 192.168.1.100:50009
INFO start_mclient: tot_send_msgs=5, tot_recv_msgs=5
INFO Total lost packets 0 (0.000000%), total send dropped 1 (16.666667%)
```

另一容器经 9585/UDP 做 STUN Binding：`INFO IPv4. UDP reflexive addr: 172.24.0.1:58125`（同样 NAT 改写，预期）。
最后 `docker compose ... --profile v7 down` 清理容器与网络，`docker ps -a --filter name=sglink-coturn` 为空。

**默认（无 host）配置的降级行为**（避免把不可用的 URL 塞给浏览器）：

```bash
SGLINK_TURN_SECRET=<secret> ./target/debug/sglink-server --role signal --bind-signal 127.0.0.1:19586 --db /tmp/e2e.db &
curl -s -X POST http://127.0.0.1:19586/api/turn-credentials -d '{}' -H 'content-type: application/json'
```

```text
[sglink-server] turn: ICE URL "turn:9585?transport=udp" has no host; SgLink clients resolve it from
                the signaling host, so it is not advertised in `ice_servers`
{ "ok": true, "username": "1798347728:sglink-25919641d3561aee", ...,
  "urls": ["turn:9585?transport=udp"], "ice_servers": [],
  "warnings": ["ICE URL \"turn:9585?transport=udp\" has no host; ..."] }
```

→ 旧客户端仍能用 `urls`（自带 host 替换逻辑）；新客户端看到 `ice_servers: []` + 警告，运维据此把
`SGLINK_TURN_URLS` 改成带主机名的实际地址（如 `turn:relay.example.com:9585?transport=udp`）。

**实测踩到的坑（已写进 README）**：

1. 首次 `up` 失败：`ports are not available: ... bind: Only one usage of each socket address ... 0.0.0.0:50101`
   —— 宿主上 50101/UDP 已被别的容器占用 → 通过 `SGLINK_TURN_MIN_PORT/MAX_PORT` 缩到 50000–50020 即成功
   （模板默认 50000–50199，部署时必须按宿主占用情况调整）。
2. 不写 `--external-ip` 时客户端会拿到 `172.x` 容器地址（不可达）；单 IP 形式 + 1:1 发布中继端口即可用，
   NAT 改写端口时用 `<PUBLIC>/<LOCAL>` 两段式（crossdesk 文档同款）。
3. `--no-tls` 只是不开 TURN/TLS 监听，镜像仍会对 `//turn_server_cert.pem` 打 WARNING，属噪音。

## 6. 与 crossdesk 的其余差异（有意保留，需要 lead 知情）

| # | 差异 | crossdesk | SgLink | 理由 / 影响 |
|---|---|---|---|---|
| D1 | URL 简写 | 必须带 host（否则正则不匹配） | 额外接受 `turn:<port>`「只写端口」，host 由客户端按信令主机填（`sglink-flow::turn_url_has_host`、Web 端 `resolveTurnUrl`）；该简写**不进 `ice_servers`**，只在 `urls` 里透传并在 `warnings` 说明 | 历史默认值 `turn:9585?transport=udp` 依赖它；保留以兼容 v7 配置。校验/规范化对两种形态都覆盖 |
| D2 | 坏配置处理 | 抛错 → 服务启动失败 | 启动时跳过坏条目 + `eprintln!` + 响应 `warnings`；严格版 `validate_ice_urls()` 供 CI/脚本 | `SGLINK_TURN_URLS` 是运行期可改的运维开关；一个拼错不该让信令整体起不来。**代价**：配置错误不会阻断启动，需看日志/`warnings` |
| D3 | TTL 范围 | 60–86400（`IceServerConfigIssuer` 构造器） | 1–3600（`MAX_TURN_TTL_SECS`） | 复用现有常量与既有测试（容忍 1s 便于测试）；L4 是最后一级回落，短凭据足够。若要与 crossdesk 完全一致需改 `config.rs` 常量 + 测试 |
| D4 | 多 secret | 每组可不同 `shared_secret` | 单 `SGLINK_TURN_SECRET` | SgLink 部署模型是一个 coturn 集群/一个 secret；多集群可后续按 entry 扩展 |
| D5 | 控制端口 | 3478 | v7 默认 9585（复用 STUN 端口，省一个端口） | 实测证明两者都可用；compose 提供 `crossdesk` profile 走 3478 |
| D6 | `turns:` | 拒绝（且无透传） | ICE 校验拒绝，但旧 `urls` 仍透传 | 「只加不减」：老客户端/浏览器可能仍按 `urls` 配 `turns:`；新客户端应改用 `ice_servers`。后续可评估是否彻底移除 |
| D7 | username 组成 | `<recipient>:<random16>` | `<user name>`（默认 `sglink-<hex>`） | 可读性/设备关联更好；coturn 只解析 expiry 前的部分 |

## 7. 遗留 / 后续（按优先级）

**F1（必须在下一轮补，写范围外）：`config.rs::parse_turn_urls` 不接受 `stun:`。**
现状：`SGLINK_TURN_URLS` 只允许 `turn:`/`turns:`，因此 **CLI/env 入口无法配置 STUN 端点**，`ice_servers` 也就装不进 STUN 组
（集成测试用 `ServerOptions` 直接构造绕开了 CLI 解析）。建议一行级修法（`packages/domain/sglink-server/src/config.rs`）：

```rust
// 允许 stun:（crossdesk 的 ICE 列表同时承载 STUN/TURN）
if !(url.starts_with("turn:") || url.starts_with("stun:")) {
    return Err(ConfigError(format!(
        "invalid {key} value {value:?}: URL {url:?} must start with `turn:` or `stun:`"
    )));
}
```

并按 crossdesk 语义撤销 `turns:` 的放行（改为报错或至少告警），同步 `docs/deploy/连接与端口方案-v7-四级回落.md`、
`deploy/.env.server.example`、"`SGLINK_TURN_URLS` 逗号分隔 turn:/turns: URL" 文案。

**F2 客户端接入 `ice_servers`**：`apps/web-v7/app.js` 与 `packages/core/sglink-flow`/`sglink-rtc` 目前仍只用扁平
`urls`；建议后续改为优先读 `ice_servers`（W3C 形状，可直接 `new RTCPeerConnection({iceServers})`），
兼容期回退 `urls`。

**F3 TTL 对齐（可选）**：若要 crossdesk 的 60–86400，需改 `MAX_TURN_TTL_SECS` 与 `v2.rs` 的 3601 用例。

**F4 真实公网/浏览器验证**：本轮只在局域网宿主 + Docker 发布端口验证（`external-ip` 已生效，客户端拿到宿主 IP 的 relay 候选），
**未在公网云主机/浏览器 relay-only 场景验证**；`denied-peer-ip` 加固、安全组放行、多会话压测仍待补。

**F5 multiplex 同号补丁**：`compose.coturn.yaml` 的 multiplex profile 用官方镜像（v4 9586 / v6 9587）；
要同号 9586 需自建补丁镜像（`COTURN_IMAGE=<自建镜像>`），且升级 4.19.2 后需 rebase 补丁。

## 8. 复现清单（命令即证据）

```bash
# 1) 代码/测试
export PATH="$HOME/.cargo/bin:$PATH" CARGO_HOME=/tmp/cargo-home
cargo test -p sglink-server
cargo clippy -p sglink-server --all-targets -- -D warnings
cargo fmt -p sglink-server -- --check

# 2) 起 coturn（任选 profile；本例 v7）
SGLINK_TURN_SECRET=<与 server 同源> SGLINK_TURN_EXTERNAL_IP=<公网IP> \
SGLINK_TURN_MIN_PORT=50000 SGLINK_TURN_MAX_PORT=50020 \
  docker compose -f deploy/coturn/compose.coturn.yaml --profile v7 up -d
docker inspect sglink-coturn --format '{{.State.Health.Status}}'    # healthy
docker exec sglink-coturn turnutils_stunclient -p 9585 127.0.0.1    # exit 0

# 3) 本服务签发凭据 → 真实 TURN 收发
SGLINK_TURN_SECRET=<同上> SGLINK_TURN_URLS='turn:<公网IP>:9585?transport=udp' \
  ./target/debug/sglink-server --role signal --bind-signal 127.0.0.1:19585 --db /tmp/e2e.db &
curl -s -X POST http://127.0.0.1:19585/api/turn-credentials \
  -H 'content-type: application/json' -d '{"name":"e2e","ttl_secs":600}'
# 用返回的 username/password：
docker exec sglink-coturn sh -c 'nohup turnutils_peer -L 0.0.0.0 -p 13000 -v >/tmp/peer.log 2>&1 &'
docker run --rm --entrypoint turnutils_uclient coturn/coturn:4.19.2 \
  -u "<username>" -w "<password>" -p 9585 -e <容器IP> -r 13000 -n 5 -m 1 -c --no-even-port -v <公网IP>

# 4) 清理
docker compose -f deploy/coturn/compose.coturn.yaml --profile v7 down
kill %1
```
