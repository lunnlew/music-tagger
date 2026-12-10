# NAS 全量数据功能测试报告（只读，不写音频文件）

- 被测对象：`mt-server` v0.2.4，源码 HEAD `4a6f83f9`（2026-12-10 20:30），本轮**按 HEAD 重新编译**（21:17），只读模式启动
- 数据：NAS `\\192.168.6.172\usbshare1\backup-20261121\music`（NAS 换网段后 IP 从 192.168.3.10 变为 192.168.6.172）
- 约束：**排除最终写入**——不写标签、不嵌封面、不移动/删除文件；只验证「写文件」类接口是否被 403 拦住
- 方式：真实服务 + 全量扫描 + HTTP 接口级功能/边界/异常/并发/性能测试；结果明细见 `cases.csv`（240 条）
- 测试时间：2026-12-10 20:40–21:40

---

## 一、结论（先给结论）

**不建议直接上线；修复 2 个 P1 后可上线。**

| 结论项 | 判定 |
|---|---|
| 只读安全（不碰音频文件） | **通过**：9 个写文件接口全部 403；601 个抽样文件（333 个目录）测试前后 size/mtime **零变化** |
| 核心只读功能（库/扫描/查询/聚合/复核/导出/任务/锁/自动化） | **通过**：227 条严格通过 + 2 条口径修正 |
| 搜索 | **不通过**：含 `'` `/` `-` `.` 的普通关键词直接 500（P1） |
| 多根库 | **不通过**：只有第一个根能解析文件，其余根的封面/补标签/指纹/写盘全部失败（P1） |
| 全量规模稳定性 | **通过**：114,723 文件 / 70,772 音频 / 70,735 首，扫描 913 秒，`read_failed=0`，无 5xx、无 panic |
| 全量后台流水线（补标签/指纹/刮削） | **未完成**：全量回填速率 0.24–4 首/秒，需数小时～数天；已在 811 首多格式子集上验证链路 |

**上线前必须修**：D1（搜索 500）、D2（多根库路径解析）。
**可随版本修**：D3–D6（封面 500、补标签进度不收敛、配置校验、源清单校验）。

---

## 二、测试数据画像（真实全量）

| 指标 | 数值 |
|---|---|
| 扫描文件总数 | **114,723** |
| 音频文件 | **70,772** |
| 入库曲目 | **70,735**（`case_aliases=1`，重复路径 0） |
| 读取失败 | **0** |
| 扫描耗时 | **913.2 秒**（约 77.5 首/秒，含遍历 + 入库 + 文件名推断） |
| 格式分布 | mp3 42,909 / flac 22,707 / wav 3,223 / m4a 1,402 / wma 434 / ape 60 |
| 根目录散文件 | 60,903 首（NAS 音乐根下直接放了 9.4 万个文件） |
| 目录数 | 333 个一级目录 |
| 不可读标记 | 0 |

> 注：本轮全量扫描的二进制在 17:24 构建（早于 HEAD 19:40 的时长修复），因此 `duration_sec>0` 仅 120 首、`file_size>0` 仅 91 首；21:17 重编译后，在 811 首子集上复测，**无标签 WMA 已能读出时长（185–248 秒）**，修复有效。全量库的 size/duration 需要后台回填或重扫，见「遗留风险 R2」。

---

## 三、执行统计

| 项 | 数值 |
|---|---|
| 用例总数 | **240** |
| 严格通过 | **227**（另有 2 条为断言口径写错，修正后通过） |
| 失败（缺陷） | **11** |
| 通过（口径修正，原断言写错） | 2 |
| 涉及模块 | 22 个 |

### 模块覆盖

| 模块 | 用例 | 通过 | 模块 | 用例 | 通过 |
|---|---|---|---|---|---|
| 曲目查询 | 36 | 31 | 聚合 | 16 | 16 |
| 边界与异常 | 24 | 24 | 库管理 | 18 | 18 |
| 前端/SPA | 15 | 15 | 写入闸门 | 15 | 15 |
| 匹配与刮削 | 14 | 14 | 批量与整理 | 11 | 11 |
| 性能 | 11 | 11 | 后台流水线 | 11 | 8 |
| 配置 | 10 | 8 | 复核工作流 | 10 | 9 |
| 锁 | 9 | 9 | 导入导出 | 9 | 9 |
| 任务 | 7 | 7 | 自动化 | 7 | 7 |
| 封面 | 5 | 4 | 基础设施 | 4 | 4 |
| 通知/回收区/观测/监听 | 8 | 8 | | | |

### 关键通过项（抽样）

- 鉴权：无 token / 错 token → 401；连续错误登录第 6 次 → **429 限流**
- 分页边界：limit 1000→500、0→1、负数→1；offset 2,147,483,647 → 200 且 0 条；深翻页 60,000 → 203ms
- 注入：`sort=title; DROP TABLE track`、缺口 kind 注入 → 被白名单拦；注入后曲目表仍完好
- 并发：30 并发查询 30/30 成功（最大 268ms）；12 个不同接口并发无 5xx
- 写入门禁：写盘/改名采纳/封面写入/整理/回滚/删曲/回收区恢复 → **9/9 全部 403**；接受建议、批量、导入等「只写库」动作放行
- 复核链路：忽略 → 恢复 → 接受建议 → 库值更新且 `pending_write=true` → 版本链新增 1 条（全程未写文件）
- 导出：CSV 带 UTF-8 BOM（Excel 不乱码）、未知列/未知格式 400、M3U8 带 `#EXTM3U`、JSON 70,735 行、.mtlib 带 version
- 锁：取锁 → 列表可见 → 错 owner 释放 404 → 正确 owner 204；字段锁格式校验生效
- SPA：12 条深链全部 `text/html`；未知 `/api/*` 404 JSON；错误方法 405；静态 JS `text/javascript`

### 性能基线（后台空闲、单根全量库）

| 场景 | 结果 |
|---|---|
| 首屏 500 行 | 66 ms（响应 181 KB） |
| 深翻页 offset=60,000 | 203 ms（p50 188 ms） |
| 搜索「周杰伦」500 行 | 55 ms |
| 库计数 | 1 ms（100 次 p95=1ms） |
| 库统计 + 艺术家 Top20 | 42 ms |
| 缺口总览（20 类） | 265 ms |
| 目录聚合 | 111 ms |
| 重复检测 | **5.27 s**（受 file_size 全 0 影响，见 R2） |
| 导出 70,735 行 CSV | 308 ms / 4.0 MB（70,737 行） |
| 进程峰值 RSS | 30 MB |

---

## 四、缺陷清单（按严重程度）

### D1【P1｜严重】搜索含常见字符直接 500（FTS5 语法错误）

- **现象**：`GET /api/tracks?q=...` 对 `Don't Stop`、`AC/DC`、`Jay-Z`、`R.E.M.`、`' OR 1=1--` 等返回 **500**，消息 `fts5: syntax error near "'"` / `no such column: Z`
- **复现**：
  ```bash
  curl -H "Authorization: Bearer $TOK" \
    "http://127.0.0.1:18091/api/tracks?q=Don%27t%20Stop"
  # -> 500 {"code":1,"message":"fts5: syntax error near \"'\""}
  ```
- **根因**：`crates/mt-server/src/routes/tracks.rs:145-152`，长度 ≥3 的关键词直接拼进 `track_fts MATCH trim(?2,'%')`，未按 FTS5 语法转义；`-` 被解释为列排除，`'` `/` `.` 被解释为语法符号。
- **影响**：英文歌名/歌手名带撇号、斜杠、连字符时搜索完全不可用（界面弹错误）。不是 SQL 注入（参数化仍生效），是健壮性缺陷。
- **建议**：把用户输入包成 FTS 短语（`"` + 内部 `"` 翻倍 + `"`），或 MATCH 失败时回落到 LIKE；补充上述 5 个输入的回归用例。
- **证据**：TC-111 / 111B / 111C / 111D / 111E

### D2【P1｜严重】多根库只按「第一个根」解析文件

- **现象**：一个库添加 4 个根后，非第一个根的曲目读取封面/文件全部失败：
  ```
  GET /api/tracks/439/cover/embedded?refresh=1
  -> 500 {"message":"读取失败: 系统找不到指定的路径。 (os error 3)"}
  ```
  （439 是 TFBOYS 根下的 mp3，文件实际存在）
- **根因**：`crates/mt-server/src/patches.rs:150-161`，`resolve_path` 取 `library_root ... ORDER BY id LIMIT 1`，永远只用第一个根拼 `rel_path`。
- **影响**：多根库中，除首根外的所有曲目在**补标签、指纹、封面、写盘预演、整理**上都会「文件不存在」；单根库不受影响。桌面端「库与根」明确支持多根，属于可触发的真实场景。
- **建议**：扫描时把 `root_id`（或根的绝对前缀）落到 track 行；`resolve_path` 用该根解析，失败再按「所有根 + rel_path 存在性」兜底；并补多根单测。
- **证据**：TC-220B（子集库 4 根）；另 fp 阶段把 32 首标 `missing`

### D3【P2｜一般】无内嵌标签的 WMA 读封面抛 500

- **现象**：`GET /api/tracks/70772/cover/embedded?refresh=1` → 500 `No format could be determined from the provided file`；同目录 mp3/flac 正常
- **影响**：434 首网易云 WMA（ASF 头正常、Content Description 为空）在详情页点封面会报错；`cover_front` 应为 0 或 404。
- **建议**：把 lofty 的「无法识别格式」映射为 `cover_front=0`（200）或 409/404，不要 500；与「无标签≠读不出」的既有口径保持一致。
- **证据**：TC-220B；`mt-cli tags` 对同批文件返回「文件没有可识别的标签」

### D4【P2｜一般】补标签进度永不收敛（pending 永远不减）

- **现象**：811 首子集，`GET /api/tags/backfill/state` 4 分钟内始终 `done=0 / pending=811`；全量库 `pending=70,446`。而 worker 实际已把这些行标成 `NoEmbeddedTags` 并永久跳过。
- **根因**：状态接口（`routes/fingerprint.rs:210-218`）的 pending 条件**没有**排除 `NoEmbeddedTags`，与 worker 取活条件（`lib.rs:1130` 附近）不一致。
- **影响**：界面「补标签」进度条永远停在 0%/X pending，用户以为任务卡死；也无法据此判断后台是否健康。
- **建议**：状态查询与 worker 用同一段 SQL（抽成函数），把 `NoEmbeddedTags` 计入 done。
- **证据**：TC-710；DB 中 811 行 `extras_json` 同时含 `InferredFrom` 与 `NoEmbeddedTags`

### D5【P2｜一般】int 型配置接受非数字并原样落库

- **现象**：`PUT /api/config {"key":"watch.interval_sec","value":"abc"}` → 200，随后 `GET /api/config` 返回 `value="abc"`、`from="ui"`
- **影响**：配置进入非法状态，消费方只能静默回落默认值，界面显示 `abc`；同类 int/bool 配置均无类型校验（只对 `recognize.mode` 做了白名单）。
- **建议**：按 `spec.kind` 校验 int 范围 / bool 取值，非法直接 400，不落库。
- **证据**：TC-052 / 052B

### D6【P2｜一般】`PUT /api/sources` 无白名单、整表覆盖，可静默关掉所有元数据源

- **现象**：提交 `[{id:"nope",...}]` 返回 200 并覆盖配置；之后 `POST /api/match` 对所有曲目返回 **409「MusicBrainz 源已在设置里禁用」**
- **影响**：一次错误/旧版本前端提交即可让匹配与刮削整体失效，且没有提示。
- **建议**：按已知 provider id 白名单校验，未知 id 400；保存时按 id 合并而不是整表替换。
- **证据**：TC-056 + 复现记录（恢复默认两个源后 match 恢复 200）

### D7【P3｜轻微，观察】`file_size` 在补标签前恒为 0

- 全量 70,735 首中 70,644 首 `file_size=0`（仅 91 首有值）。目录遍历时本可顺手写入（`DirEntry::metadata`），现在依赖后台补标签补写。
- 影响：重复文件页「可回收体积」为 0、列表显示 0 B；重复检测耗时 5.27 s。
- 建议：扫描入库时直接写 size/mtime（已有 `backfill_file_size`，把它前置到 walk）。

### D8【P3｜观察】「全部接受」是异步任务，计数不即时

- `POST /api/scrape/apply-all` 返回 `queued=9`，job 5 在 1 秒内 `done 9/9`，但 `counts.suggested` 仍为 9，且刮削 worker 继续产出新建议。界面需依赖轮询/事件刷新，否则看起来「没生效」。

### D9【P3｜观察】根目录曲目的「目录」聚合名称为空

- 60,903 首直接在音乐根下，`/api/folders` 返回 `{"name":"","count":64439}`；界面显示为空白条目，建议显示「根目录」或 `/`。

### D10【P3｜观察】`/api/match` 同步联网，长尾 26 秒

- 单曲匹配在 MusicBrainz 503/QQ 音乐 500 时耗时 26.4 s（第二次 14.7 s）；请求线程被网络占满。建议加短超时或改为任务化。

---

## 五、零写入举证

| 证据 | 结果 |
|---|---|
| 写文件类接口 | 9/9 返回 **403**（写盘/改名采纳/封面写入/URL 封面/批量嵌封面/整理/回滚/删曲/回收区恢复） |
| NAS 文件抽样前后比对 | 601 个文件 · 333 个目录，size 与 mtime **changed=0 / missing=0 / new=0** |
| 扫描结果 | `read_failed=0`，无删除、无改名（`case_aliases` 只影响索引键） |
| 只写库的动作 | 接受建议/批量/导入/标记缺失 **放行**，符合 ADR-0003「只拦会不会写音频文件」 |

---

## 六、遗留风险与未覆盖

| 编号 | 风险 | 影响面 | 建议动作 |
|---|---|---|---|
| R1 | 全量 70,735 首的补标签/指纹/刮削未跑完（实测 0.24–4 首/秒） | 时长/艺术家覆盖率、匹配率暂不可评 | 单独跑 8–24 小时稳定性观察；或先只对 flac/mp3 子集回填 |
| R2 | 全量库 size/duration 由 17:24 的旧二进制写入，`duration>0` 仅 120 首 | 重复检测、整理、统计偏差 | 用 HEAD 重新扫描一次全量库（预计 15–30 分钟）或等回填 |
| R3 | 桌面壳/真实浏览器渲染本轮未重跑（引用 12-10 16:26 构建的 23 路由 UI 测试） | 视觉/交互回归 | 修完 D1/D2 后按 `docs/verification/installed-app-e2e-nas.md` 走一遍安装版 |
| R4 | 写入文件全链路（预演→执行→校验→回退）按要求未执行 | 写盘正确性未验证 | 在本地副本库上单独做写入专项 |
| R5 | 后台任务在「多根 + 网络抖动」下的选批与重试未压测 | 长跑稳定性 | 观察 `phase.txt`、heartbeat、worker age |

---

## 七、改进建议（按优先级）

1. **搜索**：FTS 输入统一转义/短语化，MATCH 失败回落 LIKE；把 D1 的 5 个输入加进回归。
2. **多根**：track 落 `root_id`，`resolve_path` 按根解析，补多根单测（扫 2 个根 → 两个根各取 1 首读封面）。
3. **错误语义**：文件读不出统一映射为 404/409，不要 500（封面、写盘预演、批量）。
4. **可观测**：状态接口与 worker 共用查询；补标签/指纹进度要能真实收敛。
5. **配置与源**：按 kind 校验，provider id 白名单 + 合并保存。
6. **扫描**：walk 时写入 size/mtime，避免长达数小时的「0 B」窗口。

---

## 八、附录

- 全量结果列表：`cases.csv`（240 行，含编号/模块/标题/输入/预期/HTTP/耗时/结论/实际/备注）
- 原始结果：`results-t1..t8*.json`
- 基线/复核快照：`before.json` / `after.json`
- 测试编排脚本：`t1-infra.mjs` … `t8-review.mjs`

---

## 九、缺陷修复与复验（2026-12-10 22:20）

| 缺陷 | Issue | 修复点 | 回归测试 |
|---|---|---|---|
| D1 搜索 500 | #1011 | `tracks.rs`：`fts_phrase()` 短语化 + `search_param` 改绑 | `fts_phrase_quotes_every_syntax_character` / `tracks_search_survives_fts_syntax_characters` |
| D2 多根解析 | #1012 | `scanim.rs` 写 `track.root_id`；`patches::resolve_path` 按根解析 + 旧行探测兜底 | `upsert_meta_batch_binds_track_to_its_root_and_keeps_it` / `resolve_path_uses_track_root_then_falls_back_to_existing` |
| D3 封面 500 | #1013 | `routes/covers.rs`：无标签→`cover_front=0`、缺文件→404 | `no_tag_formats_are_not_server_errors` / `missing_paths_map_to_not_found` |
| D4 补标签进度 | #1014 | `routes/fingerprint.rs` pending 与 worker 同口径 | `tag_backfill_state_counts_known_untagged_as_done` |
| D5 配置校验 | #1015 | `routes/config.rs` 按 `Kind` + `int_bounds` 校验 | `config_put_rejects_values_that_do_not_match_kind` |
| D6 源白名单 | #1016 | `sources::known_ids()` + 写库前校验 | `sources_put_rejects_unknown_ids_and_keeps_defaults` |

### 门禁

- `cargo test -p mt-server`（容器 `scripts/ctest.ps1`）：**784 passed / 0 failed**；
- `cargo fmt --check`：通过；
- `cargo clippy -p mt-server --all-targets -- -D warnings -D clippy::unwrap_used`：通过；
- `cargo clippy --workspace --exclude mt-app --all-targets`：通过。

### 线上复验（同一 NAS 数据，只读）

| 场景 | 修复前 | 修复后 |
|---|---|---|
| `q=Don't Stop` / `AC/DC` / `Jay-Z` / `R.E.M.` | 500 | **200**（`周杰伦` 408、`天台` 4、`Live` 234 不变） |
| 多根库 TFBOYS 曲目封面 | 500 `os error 3` | **200 cover_front=1**；重扫后 `root_id` = 26/43/308/434 与各根一致 |
| 无标签 WMA 封面（434 首） | 500 | **200 `cover_front=0`** |
| 补标签状态（811 首子集） | `done=0 / pending=811` | **`done=24 / pending=787`**（24 为 NoEmbeddedTags） |
| `watch.interval_sec=abc` | 200 且落库 | **400**，不落库 |
| `sources=[{id:"nope"}]` | 200，MB 被禁用 | **400**，默认配置不变 |
