# 云存档增量上传与下载改进实现文档及验收标准

本文档基于 `feature/cloud-game-archive` 分支当前实现（`crates/maltoria-saves/src/remote/` 与 `apps/whisky-gpui/src/views/save_remote*`），针对增量同步耗时、小文件请求数过高、下载无块级复用以及云端只追加不可清理等问题，给出分阶段的技术实现方案与量化验收标准。

## 1. 现状瓶颈定位

经逐模块核查，当前远端备份（协议 1 / 协议 2）的主要耗时与体验瓶颈如下：

1. **逐请求创建 `curl` 子进程（零连接复用）**
   - `crates/maltoria-saves/src/remote/cloud.rs` 的 `call_with_range` 与 `crates/maltoria-saves/src/remote.rs` 的 `Dav::call` 对每一次 HTTP 请求均执行 `Command::new(curl)`，上传对象时还会先落盘 `NamedTempFile`。
   - 每次请求都需要重新完成进程派生、DNS、TCP 与 TLS 握手，在高延迟或代理环境下开销占主导。
2. **Google Drive 单块写入请求链路过长且强制全量回读**
   - `crates/maltoria-saves/src/remote/google_drive.rs` 中，每个新块需经历 `contains_block`（`files.list`）→ `allocate`（`generateIds`）→ `upload`（`POST`）→ `row_by_id` → `list` → `media`（全量下载刚上传的字节）。
   - `upload` 已请求 `fields=...,sha256Checksum`，但 `put` 丢弃了上传响应体，未利用服务端返回的校验和。
   - `list` 硬编码 `pageSize=100`（Drive API 支持上限为 1000），且 `contains_block` 逐块发查询请求。
3. **下载端完全串行且无块级本地复用**
   - `crates/maltoria-saves/src/remote.rs` 的 `retrieve_selection` 仅按整文件 SHA-256 调 `repo.verify_object(h, e.size)` 判断跳过；只要大存档文件改动 1 字节，即通过 `ChunkReader` 逐块串行拉取整文件的全部数据块。
4. **不可变远端元数据无本地缓存**
   - 启动前接续检查（`latest_for_game`）与跨设备浏览（`continuations`）每次都会重新从远端拉取 `history` 收据与 `GameRecord`；随着历史版本增多，启动延迟线性上升。
5. **小文件未合包 & 手动另存停留在协议 1**
   - Visual Novel 常见数十至数百个 1 KiB–64 KiB 零散存档文件，当前按文件独立分块上传（`REMOTE.md` 实测 32 个小文件首次需 173 次请求，改 1 份仍需 49 次请求）。
   - `apps/whisky-gpui/src/views/save_remote.rs` 中的手动「另存一份」仍调用 `publish_with_progress` / `publish_batch_with_progress`（固定 4 MiB 无压缩的协议 1）。
6. **云端只追加（append-only），无空间统计与清理能力**
   - `cloud.rs` 中 `allowed_google_save_request` 明确禁止 `DELETE`，Google Drive 隐藏的 `appDataFolder` 对用户不可见，长期使用后空间只增不减且无法按游戏/旧版本释放。

## 2. 分阶段实现方案

分为三个优先级阶段：**P0（零协议破坏、最小改动快速见效）**、**P1（传输层连接复用与协议 2 统一）**、**P2（协议 3 小文件合包与云端安全清理）**。P0 与 P1 完全兼容现有 `v1` / `v2_` 云端数据，无需迁移历史备份。

### P0-1：Google Drive 预取块索引与上传响应校验和复用

**涉及文件**：`crates/maltoria-saves/src/remote/google_drive.rs`、`crates/maltoria-saves/src/remote.rs`

1. **调高分页并支持任务级元数据预取**
   - 将 `GoogleDrive::list` 的 `pageSize` 从 `100` 调整为 `1000`（`page.files.len() > 1000` 作为上限校验，`LIST_CAP` 同步提升至 `2 * 1024 * 1024`）。
   - 在 `GoogleDrive` 结构中增加单次任务范围的内存索引：
     ```rust
     struct DataIndex {
         // logical_name -> Vec<FileRow>（保留副本列表以维持多副本一致性检查）
         entries: BTreeMap<String, Vec<FileRow>>,
     }
     ```
   - 新增 `GoogleDrive::prefetch_data_index(&self) -> io::Result<()>`：在 `Remote::publish_selected` 进入 Phase 2（调用 `self.init()?` 之后）触发一次分页查询 `trashed = false and name contains 'maltoria-remote-v1--data--'`，将所有已有数据块元数据装入内存。
   - **回退规则**：若对象总数超过 `MAX_ITEMS` 或查询异常，放弃预取并回退到现有按块 `visit` 逻辑，不阻断上传。
2. **查重走内存索引**
   - `GoogleDrive::contains_block(&self, key, bytes)` 优先查询 `DataIndex`：
     - 命中且所有副本 `size == bytes.len()` 且 `sha256Checksum == Some(digest)`：直接返回 `Ok(true)`（0 次网络请求）。
     - 命中但某副本缺失 `sha256Checksum`：仅对该副本调 `media()` 核对字节。
     - 命中且存在任一副本长度或摘要不匹配：保持原有行为，直接报错 `Google Drive block digest mismatch`（不静默忽略损坏副本）。
     - 未命中：返回 `Ok(false)`，直接进入上传。
3. **复用上传响应中的 `sha256Checksum`，消除冗余全量回读**
   - `GoogleDrive::put` 在 `upload()` 返回 `200` / `201` 时，解析响应体为 `FileRow`：
     - 校验 `row.id == id`、`verify_row(&row, &name)? == bytes.len()`、`row.checksum.as_deref() == Some(digest)`。
     - 全部通过时，直接更新 `recent` 与内存 `DataIndex`，返回 `Ok(())`，**跳过 `row_by_id` 与 `media()` 全量回读**。
     - 若响应为 `409`、`5xx`、网络中断或 `row.checksum` 为 `None`，完整保留现有的 `row_by_id` + `list` + `media()` 回读核对路径。
   - WebDAV 同步去除重复回读：`Dav::put` 已完成 `PUT tmp` → `GET tmp` 校验 → `MOVE Overwrite: F` 原子提交；当 `MOVE` 返回 `201`/`204` 时，`Remote::put` 不再对同一对象做第二次全量 `GET` 回读（仅当 `MOVE` 返回 `412` 并发冲突时回读核对胜出方字节）。

### P0-2：下载端并发拉块与块级本地复用

**涉及文件**：`crates/maltoria-saves/src/remote.rs`、`crates/maltoria-saves/src/remote/blocks.rs`

1. **构建块级本地复用索引（纯客户端，不改远端格式）**
   - 在 `Remote::retrieve_selection` 中，当目标快照中的某个文件 `e` 在本地仓库未命中整文件（`repo.verify_object(h, e.size).is_err()`）且 `rec.version == 2`（FastCDC 分块）时：
     - 收集该游戏同一 `set_id` 在本地已存在的最近一份快照对应的仓库对象文件（以及调用方可选传入的当前游戏目录只读候选路径），只对**大小 > 64 KiB** 的候选文件跑一次 `blocks::scan(..., incremental = true)`，按原始块 `Part.digest` 与压缩后 `Block.key()` 建立临时只读索引：
       ```rust
       struct LocalBlockRef {
           path: PathBuf,
           offset: u64,
           raw_len: u32,
           raw_digest: String,
       }
       ```
     - **注意键匹配**：协议 2 的 `Block::Content(stored_key, raw, stored)` 中，当 `stored < raw` 时 `stored_key` 是 Zstd 压缩后的哈希；需在索引中对候选块执行与 `Part::encode` 相同的 Zstd 3 级压缩（或仅当 `stored == raw` 时直接比对原始块哈希，当 `stored < raw` 时对候选原始块按 `Part::encode` 计算 `stored_key`）来确认命中。
     - 命中本地块时，直接 `seek + read_exact` 读取原始字节并校验 `sha(raw) == raw_digest`，跳过云端下载；最终整文件落盘前仍由 `guard.put_object` 做完整文件 SHA-256 校验，确保绝不会引入损坏数据。
2. **下载端有限并发**
   - 将 `retrieve_selection` 中的串行 `ChunkReader` 改为分批并发拉取：
     - 对单个大文件（多于 1 个需远端拉取的块）或跨文件缺失块，按传输类型设置并发度：未限速的 Google Drive / OneDrive / WebDAV 使用 `lanes = 4`（限速或本地文件夹保持 `1`）。
     - 使用 `std::thread::scope` 并发下载并解压窗口内的 `lanes` 个块（内存上限受 `lanes * MAX_BLOCK_SIZE (1 MiB) = 4 MiB` 严格约束），主线程按原顺序写入 `guard.put_object` 的临时文件并计算整文件 SHA-256。
   - **锁粒度优化**：`retrieve_selection` 当前在开始拉取网络数据前就持有了 `repo.lock()`，导致慢速下载期间全程阻塞本地备份。改为：
     1. 短锁阶段读取本地现有快照与 owner 校验表，释放锁；
     2. 无锁阶段将缺失对象流式下载到 `staging/` 临时文件并校验整文件哈希；
     3. 再次短锁校验 owner 未变化，将已校验的临时对象提交入库并发布快照。

### P0-3：不可变远端元数据本地只读缓存

**涉及文件**：`crates/maltoria-saves/src/remote.rs`、`crates/maltoria-saves/src/repository.rs`

1. **缓存范围与位置**
   - 在 `repository-v1/remote-cache-v1/` 下按内容 SHA-256 缓存两类不可变 JSON：
     - `history/<version.digest>.json`（对应 `LibraryRecord`）
     - `game/<summary.digest>.json`（对应 `GameRecord`）
   - 仅当读出内容经过 `sha(&bytes) == expected_digest` 与结构校验通过后才写入缓存（原子临时文件 + rename）。
2. **读取路径与容量上限**
   - `Remote::history` 与 `Remote::verified_manifest`（或提供带 `repo: &Repository` 的重载 `latest_for_game_cached` / `continuations_cached`）先查本地缓存并重新校验 SHA-256，命中直接返回，不发网络请求。
   - 缓存总容量软上限设为 `32 MiB`（超过时按 mtime 清理最旧条目），且 `retention` / 清理维护页允许一键清空该缓存目录（随时可从远端重建，不影响任何存档数据）。

### P1-1：连接复用 HTTPS 传输层（替代逐请求 `spawn curl`）

**涉及文件**：`crates/maltoria-saves/Cargo.toml`、`crates/maltoria-saves/src/remote/cloud.rs`、`crates/maltoria-saves/src/remote.rs`

1. **选型约束**
   - 引入支持连接池（Keep-Alive / HTTP/2）、自定义 TLS（使用系统根证书 `rustls-platform-verifier` 或 native-tls）、显式关闭自动重定向、支持读取系统代理环境变量的纯 Rust 客户端（推荐 `ureq` 3.x 或 `reqwest` blocking；鉴于 `maltoria-saves` 全链路为同步阻塞 I/O，`ureq` 依赖树更小且无需拉起 tokio 运行时，若需要 HTTP/2 多路复用则选 `reqwest`）。
   - 每个 `Session`（或 `Remote`）持有一个长期复用的连接池实例。
2. **必须 100% 保留的安全边界**
   - `max_redirects = 0`（绝不自动跟随重定向）。
   - 严格校验 `https`、无嵌入凭据、无非预期端口、Host 白名单（`www.googleapis.com`、`oauth2.googleapis.com`、`graph.microsoft.com`、`onedrive_content_origin`）。
   - `request_unauthed` 访问 OneDrive CDN 下载链接时绝不附带 `Authorization` 头。
   - 响应体严格按 `cap` 流式截断（超出立即中止连接并报错），不读取整个未知长度响应到内存。
   - 保留 `Retry-After` 解析、429/503 退避逻辑、以及 WebDAV / Cloud 的限速（令牌桶节流读取器/写入器）和 `AtomicBool` 取消检查。
   - 上传不再为每个块创建磁盘 `NamedTempFile`，直接从内存切片流式发送。

### P1-2：手动「另存一份」统一升级到协议 2

**涉及文件**：`crates/maltoria-saves/src/remote.rs`、`apps/whisky-gpui/src/views/save_remote.rs`

- `publish_selected` 中不再用 `staged.is_some()` 决定协议版本，而是默认对所有新上传（含手动选择快照、整库批次上传、引导备份与退出自动备份）统一使用协议 2（FastCDC 2020 + Zstd 3 级压缩 + `v2_` 收据前缀）。
- 保留对旧版协议 1 历史收据的完整只读兼容（`versions` / `inspect` / `retrieve_selection` 不变）。

### P2-1：协议 3 小文件合包（Pack / Bundle）

**涉及文件**：`crates/maltoria-saves/src/remote/blocks.rs`、`crates/maltoria-saves/src/remote.rs`

> 仅在 P0/P1 上线后，若小文件密集型游戏仍有明显延迟，再推进本阶段。

1. **格式设计（`version = 3`，历史前缀 `v3_`）**
   - 扩展 `Block` 枚举：
     ```rust
     enum Block {
         Fixed(String),
         Content(String, u32, u32),
         // (pack_key, offset_in_pack, stored_len, raw_len)
         Packed(String, u32, u32, u32),
     }
     ```
   - 单个存档中所有原始大小 `< 128 KiB` 且未命中远端已有块的零散小文件，按路径字典序拼接后按 `2 MiB` 上限切分为若干 Pack 对象，每个小文件在 Pack 内独立 Zstd 压缩（变小才用），Pack 整体作为一个 `data/<pack_sha256>` 对象上传。
   - 下载时按 `pack_key` 分组：同一 Pack 只需下载一次即可解出该 Pack 内的所有小文件。
   - 客户端兼容：v3 客户端完整兼容读 v1 / v2 / v3；旧客户端自动忽略 `v3_` 前缀收据，不会误解析。

### P2-2：云端空间统计与安全清理（GC）

**涉及文件**：`crates/maltoria-saves/src/remote/cloud.rs`、`google_drive.rs`、`onedrive.rs`、`remote.rs`、`apps/whisky-gpui/src/views/global_saves.rs`

1. **云端用量统计（只读，可先于删除独立上线）**
   - 新增 `Remote::usage(&self) -> io::Result<RemoteUsage>`：汇总 `history` 数量、各游戏版本数、`data` 对象总数与总字节数，在「存档 → 维护」与「云端与外部备份」页面展示。
2. **可控删除与防并发误删策略**
   - 开放受限的 `DELETE` 能力：
     - `cloud.rs`：`allowed_google_save_request` 仅对 `DELETE /drive/v3/files/{id}` 放行，且 `GoogleDrive::delete` 删除前必须核验 `spaces == ["appDataFolder"]` 且文件名以 `maltoria-remote-v1--` 开头。
     - OneDrive / WebDAV / 外部目录仅允许删除 `maltoria-remote-v1/` 下的合法收据与数据对象。
   - **两阶段安全 GC（防多设备并发误删）**：
     1. 用户在 UI 显式选择删除指定历史版本或保留最近 N 份（需二次确认，不可自动静默执行），先删除对应的 `history` 收据。
     2. 孤儿块扫描：拉取全部现存 `history` 与对应 `GameRecord`，构建全量可达 `data` 块集合；仅将**不在可达集合中**且**云端创建时间早于 `now - 24h`（安全宽限期，避开其他设备正在上传中的未提交块）**的 `data` 对象列为可回收候选项，展示预计释放空间，用户确认后再执行删除。

## 3. 不可退让的安全与正确性红线

所有阶段的改动都必须持续满足 `docs/save-management/AUDIT.md` 与 `REMOTE.md` 的以下不变量：

- **禁止静默覆盖**：远端对象依然是内容寻址不可变写入；任何同名但内容/摘要不一致的副本必须报错中止，不得覆盖。
- **整文件端到端校验**：无论走块级本地复用还是并发下载，写入本地仓库前必须通过完整文件 SHA-256 与长度校验。
- **上传期间不持仓库写锁**：下载重构后同样必须释放 `repo.lock()` 再做网络 I/O，不得阻塞其他本地操作。
- **凭据与权限最小化**：Google 仍严格限定 `drive.appdata` 范围，OneDrive 仍限定 `Files.ReadWrite.AppFolder`；Access/Refresh Token 绝不写入缓存、清单或日志。
- **不自动删云端、不自动写游戏目录**：`retrieve_selection` 只导入本地仓库；云端 GC 必须由用户显式预览并确认。

## 4. 验收标准与测试矩阵

### 4.1 自动化回归命令（必须全部通过）

```sh
cargo test --locked --manifest-path crates/maltoria-saves/Cargo.toml
cargo test --locked --manifest-path apps/whisky-gpui/Cargo.toml
python3 scripts/i18n.py check
python3 -m unittest discover -s scripts -p test_i18n.py -v
```

### 4.2 分阶段量化验收指标

| 阶段 | 验收项 | 目标指标 / 必须通过的断言 | 验证方式 |
| --- | --- | --- | --- |
| **P0-1** | Google Drive 未改动块查重请求数 | 100 个已存在块再次发布时，`GET /drive/v3/files`（list）请求总数 `<= 2`（原为 `>= 100`） | `google_drive.rs` `MemoryDrive` 单元测试记录请求计数 |
| **P0-1** | Google Drive 新块上传回读消除 | 上传响应包含匹配 `sha256Checksum` 时，单个新块 `GET alt=media` 次数为 `0`；响应缺失 `sha256Checksum` 或返回 `409/503` 时仍执行完整回读且正确检测篡改副本 | `google_drive.rs` 新增双分支单测（带/不带 checksum + 损坏副本注入） |
| **P0-1** | WebDAV 重复回读消除 | 正常 `MOVE 201/204` 时单个新块回读次数从 `2` 降为 `1`；`MOVE 412` 时仍执行最终 `GET` 核对 | `remote_tests.rs` 回环 DAV 计数断言 |
| **P0-2** | 大文件小改动增量下载（块级复用） | 合成 `8 MiB` 不可压缩文件仅修改头部 `4 KiB`，本地已有旧版本对象时，`retrieve_selection` 远端 `GET` 数据量 `< 1 MiB`（原为 `8 MiB`），且恢复后逐字节完全一致 | `remote_tests.rs` 新增 `incremental_retrieve_reuses_local_fastcdc_blocks` |
| **P0-2** | 下载并发与损坏拦截 | 4 路并发下载期间注入任意 1 块字节篡改或超时，整体返回错误且不在本地仓库发布不完整快照；正常下载期间主线程可获取只读状态且不死锁 | `remote_tests.rs` 故障注入测试 |
| **P0-3** | 不可变元数据本地缓存 | 远端存在 50 条历史记录时，第二次调用 `latest_for_game` / `continuations` 对已见历史与 `GameRecord` 的远端 `GET` 次数为 `0`；本地缓存文件被篡改时自动失效并回源重拉 | `remote_tests.rs` 新增 `remote_metadata_cache_hits_and_rejects_corruption` |
| **P1-1** | 传输层连接复用与安全回归 | 32 个小文件探针（`loopback_small_file_request_cost`）墙钟时间下降 `>= 50%`；所有原有安全单测（禁止重定向、拒绝非白名单域、不向 CDN 发送 Bearer、超长响应截断、`Retry-After`、取消中断）100% 通过 | `cloud.rs` + `remote_tests.rs` 全量测试 + 计时对比 |
| **P1-2** | 手动另存协议 2 兼容 | 手动上传生成 `v2_` 收据并启用 FastCDC + Zstd；旧 `v1` 收据仍可无损列表、预览与导入 | `remote_tests.rs` 跨协议互操作测试 |
| **P2-1** | 小文件合包请求数 | 32 个 1–2 B 小文件首次发布总请求数 `<= 15`（原为 173），改 1 份后再次发布总请求数 `<= 10`（原为 49）；旧版 v1/v2 仍可完整取回 | `remote_tests.rs` 更新小文件探针基线 |
| **P2-2** | 云端统计与安全 GC | 删除旧历史后执行 GC：被其他版本引用的共享块 100% 保留；创建时间在 24 小时宽限期内的孤儿块不被删除；超过宽限期的孤儿块被删除且统计空间准确下降；剩余全部历史版本可完整拉取校验通过 | `google_drive.rs`、`onedrive.rs`、`remote_tests.rs` GC 集成测试 |

### 4.3 真实云盘人工验收清单（发布前门禁）

自动单测全部使用内存桩与回环服务器，合并发布前需在真实测试账号下完成以下人工验收（macOS + Linux 双向至少各跑一次）：

1. **Google Drive（`appDataFolder`）**：
   - 使用包含 1 个大存档（`> 10 MiB`）+ 50 个小文件的合成游戏，记录首次上传耗时、仅修改 1 个小文件及大文件末尾 `4 KiB` 后的二次上传耗时与网络流量。
   - 在第二台设备执行接续恢复，验证仅拉取变更块且文件哈希逐字节一致。
   - 断网/强杀进程中断上传后重试，确认旧历史未损坏、已传块被复用。
2. **OneDrive Personal（`approot`）**：
   - 重复上述上传、增量更新与跨设备下载步骤，确认 `cTag` 分片缓存失效正常、不会误读旧列表。
3. **WebDAV（真实 HTTPS 服务）**：
   - 验证限速（1 MiB/s）与不限速两种模式均正常完成且可中途取消，取消后无残留锁阻塞本地备份。
4. **P2-2 上线后专项验收**：
   - 在 Google Drive 网页版「设置 → 管理应用」核对 Maltoria 隐藏数据占用空间与 App 内展示一致；执行一次历史删除 + 宽限期外 GC 后，确认网页版显示的隐藏数据体积同步下降且剩余版本仍可正常恢复。
