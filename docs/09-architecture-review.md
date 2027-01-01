# 架构评审：工作线程机制与并发模型

> 评审对象：`mt-server`（axum + SQLite）后台工作线程、数据库并发、长时运行可靠性。
> 方法：三方独立评审（线程模型 / DB 并发 / 可靠性），结论逐条回读源码取证；行号基于当时的 `crates/mt-server/src/lib.rs`（4536 行）。
> 本轮不修改业务代码，只修了一处文档默认值错误（文末记录）。

## 一、总体结论

**分层是对的，执行是"能跑但半脱管"的。**

`mt-core`（纯逻辑）/ `mt-db`（持久化）/ `mt-scan` / `mt-tagger` / `mt-sources` / `mt-server`（编排）的边界清楚，依赖方向单一，这是这套系统最值得肯定的部分——单测能覆盖到 `mt-tagger` 的崩溃注入点、`mt-db` 的迁移，说明分层不是纸面上的。

问题集中在最上面一层：`mt-server` 11,197 行，其中 `lib.rs` 一个文件 4,536 行，**同时承担**路由注册、68 处 handler、6 类后台线程、阶段调度、崩溃恢复、第三方限流。工作线程没有统一属主、没有生命周期、没有健康上报，全靠"启动时对账 + 注释里的经验数字"维持。

**一句话**：数据结构设计（DB 当队列、状态机、版本链）是对的；**线程与锁的工程化是欠账**。

## 二、工作线程机制专项评审

### 2.1 线程清单（实测）

| # | 名称 | 位置 | 常驻 | 睡眠/轮询 |
|---|---|---|---|---|
| 1 | 自动扫描 ticker（tokio task） | `lib.rs:3676` | 是 | `interval(60s)` |
| 2 | 指纹 worker | `lib.rs:3740` | 是 | 有活连跑，空队列 20s，阶段不符 5s |
| 3 | 指纹批次线程 ×`MT_FP_THREADS`（默认 4） | `lib.rs:3822` | 否，**每批重建** | 阻塞在 fpcalc |
| 4 | 标签补全 worker | `lib.rs:3991` | 是 | 循环顶 500ms + 每批 8 读线程 |
| 5 | 刮削 worker ×`MT_SCRAPE_THREADS`（默认 4，按 `track_id % n` 分片） | `lib.rs:4185` | 是 | 空队列 20s，成功 800ms / 失败 20s |
| 6 | 扫描 / recheck / apply-all（请求触发） | `lib.rs:2702 / 960 / 1093` | 否，**每次点一次新开** | 无 |
| 7 | 单实例锁心跳 | `main.rs:118` | 是 | 30s |

全仓 `std::thread::spawn` 共 **8 处**，**全部丢弃返回值**（`grep JoinHandle` = 0）。没有任何线程被命名（`thread::Builder` 未使用）。

### 2.2 设计合理的部分（有证据）

1. **队列落在 DB，崩溃可恢复**：`fp_status` 三态 + `claimed` 抢占 + 启动回收（`lib.rs:3753-3758`）。在"没有优雅关闭"的前提下，这是唯一靠谱的兜底，方向完全正确。
2. **指纹用 `UPDATE ... RETURNING` 原子领取**（`lib.rs:3790-3811`），天然防重复计算，比任何内存队列都稳。
3. **指纹 worker 复用单条连接**（`lib.rs:3770`），且注释记下了量化依据（句柄 121→172、吞吐 104→36 首/分钟）——这是全文件里最正确的一次优化。
4. **标签补全"多读单写"**：8 条读线程 → `mpsc` → 单写线程（`lib.rs:4092-4162`），注释记录了"6 线程各写各的只有 76 首/分钟"。
5. **刮削把网络等待移出全局锁**（`lib.rs:4234-4245`），注释明确指出持锁会卡死 HTTP。
6. **第三方保护做得细**：MB 全局 1.1s 门闩 + 熔断期整批暂停（`musicbrainz.rs:27-36`、`lib.rs:4201-4206`）、AcoustID 令牌桶 + 每日配额（`acoustid.rs`）、失败原因落库避免反复打第三方。

### 2.3 问题（按严重度）

#### P0-A 工作线程完全脱管：无优雅关闭、无取消、无句柄、无健康上报

- 6 条常驻线程全是 `loop {}`，无退出条件；`axum::serve(...).await` 后**没有** `with_graceful_shutdown`（`grep graceful|ctrl_c` = 0）。
- 后果：Ctrl-C / 容器 stop 时在途批次被硬杀；日志用 `non_blocking` + `mem::forget(guard)`（`main.rs:146-148`），**尾部日志必丢**——正好是排查"死在哪一步"最需要的那几行。
- 建议：`CancellationToken` + 循环顶检查 + `WorkerSet` 保存句柄 + `with_graceful_shutdown`。

#### P0-B 阶段调度器与自己的设计说明矛盾，且不可抢占

- 注释写"刮削是纯网络请求，不受磁盘带宽影响，始终放行"（`lib.rs:3943-3945`），但代码 `auto_stage() == stage` 三段轮换（`lib.rs:3948-3966`），**刮削只拿到 1/3 时间片**。
- 后果：刮削本应按 1 req/s 持续跑（7 万首 ≈ 20 小时），实际被饿成 60 小时级；而用户只会看到"很慢"。
- 另外：阶段只在循环顶检查，正在跑的批次一定跨片跑完（指纹一批 32 首、标签一批 96 首），时间片形同虚设。
- 建议：**只有争磁盘的 `fp` 与 `tags` 参与轮换，`scrape` 常开**；批次大小与 slot 对齐；空积压立即让出。

#### P0-C 阶段状态不可观测，"卡死"与"没轮到"无法区分

- `api_pipeline_state` 在自动模式硬编码返回 `"stage": "auto"`（`lib.rs:2084-2086`）；阶段计时是 `run_server` 内的 `OnceLock<Instant>`，外部读不到下次切换点。
- 后果：这三轮的排障里，我自己就多次把"这个阶段本来没在跑"误判成"线程死了"。
- 建议：`stage + next_switch_at + 各 worker last_beat` 放进 `AppState` 共享，API 直接读。

#### P1-D 4 条刮削分片共用一把 MB 门闩，分片不涨吞吐

- `musicbrainz::throttle` 是全局 `Mutex` + **锁内 sleep 1100ms**（`musicbrainz.rs:27-36`），4 条线程在 MB 上完全串行。
- 后果：`MT_SCRAPE_THREADS=4` 只换来 4 倍 AcoustID 请求与 4 倍 job 写，MB 阶段零收益。
- 建议：默认降到 1–2，或把 AcoustID（可并发）与 MB（必须串行）拆两级队列。

#### P1-E 每首在全局锁内做两次全表 `count(*)`

- 刮削每完成一首，在 `st.db.lock()` 内跑 `SELECT count(*) FROM scrape_proposal`（`lib.rs:4316`）和 `count(*) FROM fingerprint`（`lib.rs:4319`），锁持有到 `lib.rs:4365` 才释放。
- 后果：7 万首 = O(n²) 全表扫，且期间所有 HTTP 排队——和之前修过的 `counts` 慢查询是同一类问题，只是搬到了 worker 侧。
- 建议：内存累加，或每 30s 用 `read_conn()` 刷新一次。

#### P1-F 连接创建策略不一致，指纹的教训没推广

- 指纹已改复用连接；刮削仍**每首** `open_migrated`（`lib.rs:4237`），标签 worker 每轮开 4 次（`lib.rs:4030/4045/4075/4122`）。
  **（2027-01-02 迭代 10 更新：刮削分片已改为每线程一条 `worker_conn(&wdb_path)` 长连接、循环内复用，见 `lib.rs` 后台刮削段；标签 worker 仍未统一。）**
- `open_migrated` 内部要跑 `backup_before_upgrade`（再开一条连接读 `user_version`）+ 3 条 PRAGMA + 迁移检查。
- 建议：每个 worker 持一条长连接；`open_migrated` 不该出现在热路径。

#### P2-G 指纹"每批 spawn N 线程"：开销按批重复，一个 panic 带走常驻 worker

- 每批进 `thread::scope` 新建线程 + 每条再开连接（`lib.rs:3822-3850`），批大小仅 32。
- `thread::scope` 会把子线程 panic 传播给调用者 → **常驻指纹 worker 永久死亡**，而 `/healthz` 仍返回 `ok:true`。
- 建议：固定线程池 + 命名线程 + 外层 `catch_unwind` + 自动重启计数。

#### P2-H `MT_NO_WORKERS` 编号魔法值，且有一条"早退留下永久 running job"的路径

- 语义是数字 1..6，`docs/` 里零文档；自动扫描 ticker 完全不看它。
- 扫描 handler 先插 `running` 行（`lib.rs:2682`），worker 线程若因 `MT_NO_WORKERS=3` 早退（`lib.rs:2703`）就直接 return，**没有收尾**。
- 建议：改 `MT_WORKERS=fp,tags,scrape`；所有早退路径先把 job 置终态。

#### P2-I 请求触发的线程无单飞去重

- `recheck` / `apply-all` 每次调用都新开一条线程，不检查同类 job 是否在跑（`lib.rs:960`、`lib.rs:1093`）。
- apply 的"取任务"与"打 applied 标记"分处两次加锁（`lib.rs:1122` vs `1195`），双击可能重复写同一首。
- 建议：单飞标记；领取用 `UPDATE ... SET status='applying' RETURNING`。

## 三、数据库并发模型（摘要）

- **模型**：一条全局 `Mutex<Connection>` 承担 HTTP 读写（`lib.rs` 内 `db.lock()` **88 处**），另有几条独立连接承担后台 worker。`read_conn()`（`lib.rs:2128`）只读 + `query_only`，但**只有 5 个 handler 在用**。
- **最严重**：`api_acoustid_lookup`（`lib.rs:1650`）、`api_scrape_propose`（`lib.rs:1584`）、`api_scrape_batch`（`lib.rs:1533`）**持着全局锁做 HTTPS**，单次最长 20s+，期间全站阻塞；而 `/healthz` 不查 DB，照样返回 200 → "假活"。
- 文件写入（`apply_patch`，`lib.rs:2487`）、整理（`organize`）、`VACUUM INTO`（`lib.rs:569`）同样在锁内。
- **协议层没错**：WAL、`busy_timeout=5s`、`synchronous=NORMAL`、只在非 WAL 时设 `journal_mode`（`mt-db/src/lib.rs:31-54`）都是正确取舍；错的是**锁粒度与事务粒度**。
- 读放大：`smart=suggested` 用 `json_array_length` 做相关子查询；`tag_pending/unreadable` 用 `extras_json LIKE '%…%'` 当状态位；`tag` 表只有主键，`artist/album` 排序无索引。

## 四、长时运行可靠性（摘要）

- **失败即永久放弃**：刮削任何失败都写 `failed`，而领取条件是 `NOT EXISTS(任何 proposal 行)`（`lib.rs:4216-4223`）→ 该曲目**永不再自动刮削**。AcoustID 配额耗尽会在几小时内把剩余队列刷成 `failed`。
- **瞬断被永久化**：SMB 抖动 → 指纹写 `missing`、标签写 `UnreadableFormat`，两者都被领取条件永久排除。
- **两个恢复杠杆已失效**：`/api/scrape/enqueue` 仍只清 `preference 'scrape.prop.*'`（`lib.rs:262`），而数据早已迁到 `scrape_proposal` → 点了没反应（与我上一轮修的 `smart=suggested` 是同一处遗留）。
- **心跳单位混用**：`jobs.rs` 写毫秒，`lib.rs` 写秒，清理判据按秒 → 毫秒行"永远新鲜"，僵尸任务清不掉。
- **journal 恢复从不执行**：`Journal::recover` 有实现无调用点，崩溃后 `.mtpart` 残留、`swapped` 状态无法收尾。
- **指纹临时文件泄漏**：`chromaprint_once` 失败路径不删 `%TEMP%/mt-fp-*`。

## 五、改进路线（按收益/风险比）

| 序 | 改造 | 解决 | 成本 |
|---|---|---|---|
| **1** | HTTP 网络调用移出全局锁（3 个 handler 改"锁内取快照 → 锁外请求 → 锁内写缓存"） | 消除 1–60s 全站 stop-the-world | 中 |
| **2** | 刮削脱离时间片轮换，只让 fp/tags 争磁盘 | 刮削恢复 3 倍吞吐 | 低 |
| **3** | 失败可重试化：`scrape_proposal` 加 `retry_count/next_retry_at`，busy/quota 不写 `failed` | 静默丢结果 | 中 |
| **4** | 修复 `enqueue`/`recheck` 指向旧表 | 恢复手段可用 | 低 |
| **5** | 补标签 worker：`BEGIN IMMEDIATE`、COMMIT 失败必须 ROLLBACK、错误不再 `let _ =` | 写锁分钟级 + 静默丢写 | 低 |
| **6** | 启动恢复收敛成同步"启动事务"（claimed 重置、running 清理、journal recover、临时文件清扫） | 崩溃后一致 | 低 |
| **7** | worker 健康上报（`last_beat` / `consecutive_errors` / `panic_count`）+ `healthz` 降级 | "假活"可发现 | 中 |
| **8** | 只读连接池替换 `read_conn` 与 20 个读 handler | 读不再被写锁堵 | 中 |
| **9** | `heartbeat_at` 统一为秒 | 僵尸任务可清 | 低 |
| **10** | 索引补齐 + `PRAGMA optimize`；`has_proposals` 列化替代 JSON 子查询 | counts / 列表 / 重复检测降一个量级 | 低-中 |

## 六、验收标准

1. `kill -9` 后重启：`SELECT status,count(*) FROM job GROUP BY status` 无 `running`；`%TEMP%` 无 `mt-fp-*`；无 `.mtpart` 残留。
2. MusicBrainz 503 期间：任意接口 p99 < 1s；`/healthz?deep=1` 5s 内变红。
3. AcoustID 配额耗尽：一夜后次日自动恢复推进，`failed` 只来自确定性错误。
4. `MT_STAGE=scrape` 连续跑 10 分钟：吞吐稳定，与 MB 限流理论上限（约 55 首/分钟）同量级。
5. 并发启动两个实例：第二个必退（OS 级文件锁，而非 mtime 君子协定）。

## 附：本次评审顺带修掉的文档错误

`docs/08-scraping-usage.md` 写 `MT_FP_THREADS` 默认 8，代码实际默认 4（`lib.rs` 内 `unwrap_or(4)`）——按文档调参会得不到预期吞吐，已改正为 4。
