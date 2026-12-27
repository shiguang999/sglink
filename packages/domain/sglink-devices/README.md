# sglink-devices

「我的设备」本机设备档案（WP3）：别名/名称、设备 ID、分组、信任、最近连接、公钥指纹、备注。

- 纯 Rust + `serde` / `serde_json` / `thiserror`，同步文件 I/O，不依赖 GUI、async runtime 或 `dirs`。
- 不硬编码 home：调用方传文件路径或 config dir；`default_path()` 按环境变量给出默认位置。
- 本地档案；账号与云同步仍后置（S4）。UI / FFI 接线不在本 WP 内。

## 存储位置与格式

默认路径：`<config_dir>/devices.json`，用 `default_path()` 或 `devices_path(config_dir)` 取得。
`default_config_dir()` 的优先级与桌面壳 `sglink-ui::identity_store::config_dir` 一致：

```
$SGLINK_CONFIG_DIR → $XDG_CONFIG_HOME/sglink → $HOME/.config/sglink → %APPDATA%\SgLink → ./.sglink
```

也可以直接传文件路径：`DeviceStore::load(path)`；或传 config dir：`DeviceStore::load_from_dir(dir)`。

文件格式（`STORE_VERSION = 1`）：

```json
{
  "version": 1,
  "devices": [
    {
      "id": "621359144",
      "name": "我的手机 · Pixel 8",
      "group": "办公",
      "trusted": true,
      "last_connected": 1766000300,
      "fingerprint": "sha256:deadbeef",
      "note": "主力机",
      "created_at": 1700000000,
      "updated_at": 1766000300
    }
  ]
}
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `id` | `String` | 规范设备 ID：小写、去掉全部空白（`621 359 144` → `621359144`）；也接受任意字符串 ID。空 ID 拒绝。 |
| `name` | `String` | 显示名/别名；空白时回退为设备 ID。`alias` 为反序列化别名。 |
| `group` | `String` | 分组；空字符串 = 未分组。 |
| `trusted` | `bool` | 是否信任（默认 `false`）。 |
| `last_connected` | `Option<u64>` | 最近连接时间（Unix 秒）；从未连接为 `null`/缺省。`last_seen` 为反序列化别名。 |
| `fingerprint` | `Option<String>` | 公钥指纹，不透明字符串（不校验格式）；空白归一为 `None`。 |
| `note` | `String` | 备注；首尾空白会去除。 |
| `created_at` / `updated_at` | `Option<u64>` | 首次添加/最近修改时间（Unix 秒）。 |

文件写入时省略空的 `group`/`note` 与为 `None` 的可选字段；`devices` 按 ID 升序（`BTreeMap`），便于 diff。

## 行为约定

### 加载（`load` / `load_from_dir`）

- **文件不存在** → 空档案，store 绑定该路径（随后 `save()` 会创建父目录和文件）。
- **损坏 JSON** → 返回 `DeviceError::Corrupt`；**不自动备份、不自动重写**。`load` 不修改文件，
  调用方可以把坏文件移走后重试，避免静默丢失用户列表。空文件、非对象顶层（如 `[]`）、
  `devices` 非数组都算损坏。
- 记录缺 ID → `DeviceError::InvalidRecord { index, .. }`（`index` 从 1 起）；两条记录规范化后
  ID 相同 → `DeviceError::DuplicateId`。
- 版本：缺省 `version` 按当前版本处理（方便手写/旧文件）；`version == 0` 或大于 `STORE_VERSION`
  → `DeviceError::UnsupportedVersion`，且**先检查版本再解析记录**（未来版本的新记录形状不会
  被误报为损坏）。
- 向后兼容：缺字段用默认值；接受旧别名 `device_id`、`alias`、`last_seen`；未知字段忽略
  （再次保存时会丢弃未知字段）。加载时记录会被规范化（ID/名称/分组/备注/指纹）。
- 接受带 UTF-8 BOM 的文件（Windows 记事本编辑过的情况）。

### 保存（`save` / `save_to` / `save_to_dir`）

- **原子写**：在目标同目录用 `create_new(true)` 分配唯一临时文件
  （`.devices.json.<pid>.<seq>.tmp`）→ 写入 → `sync_all()` → `rename` 覆盖目标。
  读者只会看到旧的完整文件或新的完整文件，不会看到半截 JSON；并发保存的临时文件互不冲突。
- 失败时清理临时文件，旧目标保持不变（目录只读、目标是目录等场景均有测试）。
- 自动创建缺失的父目录。
- **CRUD 只改内存**；改完调用 `save()`（绑定路径）或 `save_to(path)` 才落盘。
  `load` 绑定路径；`new()` 创建的 store 未绑定，可用 `set_path(path)` 或直接 `save_to(path)`。
  `save_to` 不改变已绑定路径。
- 无文件锁：多个进程同时写是 last-writer-wins（不会产生半截文件，但后写会覆盖先写）。

### 规范化、搜索与筛选

- ID：去掉全部空白并小写；`get`/`contains`/`update`/`remove` 等查询参数同样规范化。
- 名称：`trim`；空白回退为 ID。分组/备注/指纹：`trim`，空白分组 = 未分组，空白指纹 = `None`。
- `list()`：按 `last_connected` 降序（最近连接在前，从未连接 `None` 在最后）；并列时按名称
  不区分大小写升序，再按 ID 升序，顺序确定。
- `search(query)`：仅匹配名称与 ID 的子串；大小写不敏感、忽略空白（`PIXEL   8` 可匹配
  `Pixel 8`；`621 359 144` 可匹配 `621359144`）；空/全空白查询返回全部（按 `list` 排序）。
  不搜索分组、备注、指纹。
- `filter_by_group(group)`：分组名 `trim` 后精确匹配（区分大小写）；空串选中未分组记录。
- `trusted()`：仅已信任记录。`filter(query, group, trusted)`：文本 + 分组 + 信任组合筛选，
  `group: None` 不过滤，`Some("")` 选未分组，`trusted: None` 不过滤。
- `groups()`：非空分组去重升序；`group_counts()`：各非空分组计数；`ungrouped_count()`；
  `trusted_count()`；`len()`/`is_empty()`。这些直接对应原型顶部「N 台 · M 已信任」与分组 chips。
- `format_device_id(id)` / `record.display_id()`：9 位字母数字 ID 显示为 `621 359 144` /
  `BD9 360 3B6`（大写）；其他 ID 原样返回。仅用于展示，存储仍是规范 ID。

## API 速览

```rust
use sglink_devices::{DeviceRecord, DeviceStore, DeviceUpdate};

let mut store = DeviceStore::load(path)?; // 不存在 → 空；绑定 path
store.add(
    DeviceRecord::new("621 359 144", "我的手机 · Pixel 8")
        .with_group("办公")
        .with_trusted(true)
        .with_last_connected(1_766_000_300)
        .with_fingerprint("sha256:deadbeef")
        .with_note("主力机"),
)?;
store.upsert(DeviceRecord::new("870123456", "办公室电脑"))?; // 存在则整条替换（保留 created_at）
store.rename("621359144", "我的手机")?;
store.set_group("621359144", "家里")?;
store.set_trusted("621359144", true)?;
store.set_note("621359144", "备注")?;
store.set_fingerprint("621359144", Some("sha256:deadbeef"))?;
store.update(
    "621359144",
    DeviceUpdate::new().name("新名字").group("办公").trusted(true),
)?;
store.record_connection("621359144", 1_766_000_300)?; // 更新最近连接；不存在则建最小记录
store.save()?; // 原子写

let all = store.list(); // 最近连接优先
let hits = store.search("pixel"); // 名称 / ID
let office = store.filter_by_group("办公"); // 空串 = 未分组
let trusted = store.trusted();
let groups = store.groups();
let record = store.get("621 359 144"); // 查询参数同样规范化
let removed = store.remove("621359144")?;
```

错误类型 `DeviceError` 覆盖：`Io`、`Corrupt`、`UnsupportedVersion`、`InvalidRecord`、
`DuplicateId`、`InvalidId`、`AlreadyExists`、`NotFound`、`NoPath`、`Serialize`。

## 验证

```bash
cargo test -p sglink-devices
cargo clippy -p sglink-devices --all-targets -- -D warnings
cargo fmt -p sglink-devices -- --check
```

测试分布：

- `src/record.rs` 单测：规范化、别名/缺省字段 serde 兼容、展示 ID、搜索归一化、`DeviceUpdate`。
- `src/path.rs` 单测：路径拼接/默认文件名。
- `tests/store.rs`：CRUD、重复/空 ID、`upsert` 保留 `created_at`、`update`/清空字段、
  `record_connection`、搜索（大小写/空白）、分组筛选/`groups`/计数、排序与并列。
- `tests/persistence.rs`：缺失文件、父目录创建、全字段往返、旧别名/缺版本/未知字段、
  损坏 JSON 不改文件、空 ID/重复 ID、未来版本、原子写无临时残留、目标为目录时失败清理、
  只读目录失败保留旧文件（Unix；root 自动跳过断言）、未绑定 `save`、空档案、UTF-8 BOM。

## 遗留 / 边界

- 未接 UI、FFI、账号/云同步；`sglink-ui` 的「我的设备」页仍由 WP5 另行接线。
- 损坏文件只报错，不自动备份恢复（按任务二选一）；如需恢复，由调用方移动文件后重建。
- 分组精确匹配、区分大小写（`trim` 后）；`filter_by_group` 不接受 `Option`，未分组用空串。
- 指纹不校验格式；`last_connected` 由调用方传入 Unix 秒（可用 `now_unix()`）。
- 无跨进程锁；多进程同时写为 last-writer-wins。
- 不加密档案文件（设备 ID/别名/备注为本地配置数据，不含密钥）。
