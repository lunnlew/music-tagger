# 刮削准确率评估 · 速度与准确的平衡

Status: assessed + exploration · 2026-11-23

## 1. 结论摘要

- **准确率现状达标**：golden v1 门禁 auto recall 1.000、0 failures（15 张：train 12 / holdout 3）；新增阈值扫描显示 auto 阈值 0.60–0.90 全部命中正确候选（precision 1.000），**0.92 处是悬崖**（得分集中 0.90±）。
- **速度瓶颈不在打分，在网络环节**：逐曲串行（fpcalc + AcoustID + MB 1.1 s 限速），同专辑 13 首 ≈ 13 个 MB 请求。
- **准确率覆盖缺口**：AcoustID 未配 key 时 `propose_one` 直接不可用（无任何建议），文本兜底未接入。
- **平衡策略（按性价比排序）**：① 无 key 文本兜底（覆盖）→ ② 专辑级聚合 + 并行（速度）→ ③ 按源分档阈值（准确×速度，scan 工具支撑调参）→ ④ 扩容 golden 验证 0.90–0.95 区间。

## 2. 准确率现状（代码 + 数据）

### 2.1 双阈值决策（两条独立的「准」闸门）

| 层级 | 位置 | 阈值 | 语义 |
|---|---|---|---|
| AcoustID 置信度 | `propose_one` → `scrape_min_score()` | 0.95（env 可调，批量 0.85） | 指纹命中分，低于则不出建议 |
| 专辑匹配 | `mt_core::decide` | auto ≥ 0.80 / review ≥ 0.50 / margin 0.05 | 候选集合上选 release |

- 门禁（CI 每跑）：`mt-eval gate`，train recall ≥ 0.95 且 failures == 0 → **当前全绿**。
- 新增 `mt-eval scan`（本次交付的探索工具）：对 auto 阈值 0.60→0.98 输出 auto 数量/命中/错判/漏自动/precision，把「阈值 ↔ 自动化率（速度）↔ 误判（准确）」变成可查曲线。

### 2.2 扫描结果（train 14 张 auto 期望）

```
min_auto  auto   hit  wrong  missed  precision
  0.60     14    14    0      0       1.000
  0.80     14    14    0      0       1.000   ← 当前 decide 默认
  0.90     14    14    0      0       1.000
  0.92      1     1    0     13       1.000   ← 悬崖：其余 13 张得分 < 0.92
```

- 0.60–0.90 全部自动命中、零错判 → **当前打分质量高、余量大**，阈值往 0.90 方向调也不会损失 precision。
- 0.92 悬崖与「golden 仅 15 张」有关：样本太小，0.90–0.95 区间未覆盖，需按 README 待办扩容到 300 张再精调。
- 结论：**准确率不是拦路虎；拦路的是覆盖（无 key）与速度（串行网络）**。

## 3. 速度现状（链路逐环）

| 环节 | 单曲成本 | 说明 |
|---|---|---|
| 指纹计算 fpcalc | ~0.5–2 s | 现场重跑（无 key 时白跑） |
| AcoustID lookup | ≤ 20 s（超时上限），通常 1–3 s | 需要 key；结果按 fp_hash 缓存（`cache_usable`） |
| MB recording | 1.1 s（全局串行 throttle） | 30 天缓存；同曲二次命中免请求 |
| 批量 `propose_one` | 逐曲串行 | `api_scrape_batch` 上限 10；`scrape-recheck` 同样逐曲 |

13 首专辑全量刮削估算：13×(fpcalc + AcoustID) + 13×1.1 s MB ≈ **30–50 s**；二次刮削因缓存 ≈ 0（除非指纹变化）。

## 4. 兼顾速度与准确的方案（按性价比排序）

### A. 无 key 文本兜底（覆盖优先；也提升准确）
- `propose_one` 目前只有 AcoustID→MB recording 一条路；无 key 直接 `Err("没有配置 AcoustID API key")`。
- 复用 `mt-sources::musicbrainz::search_release`（发行搜索，**不需要 key**，1 rps 已内置）：
  - AcoustID 无 key 或 fingerprint 无命中 → 按 title+artist 做 MB 发行搜索，构造候选；
  - 文本命中 **只能判 Review**（不进 Auto），把「有建议」保底，同时不降准确。
- 验收：无 key 环境下 13 首全部产出建议（Review 级），有 key 环境行为不变。

### B. 专辑级聚合 + 并行（速度优先）
- 同专辑 N 曲只发 **1 次** MB release/recording 查询（按 album+artist 聚合，结果映射到各曲）→ 请求数 N → 1。
- AcoustID 与 MB 是不同服务端点，可并行（各自限速器独立）；批量任务内按专辑并行度 ≤ 2。
- 预估：13 首专辑从 30–50 s → **约 5–10 s**。

### C. 阈值分档（准确 × 速度 显式调优）
- 把「自动采纳」阈值按证据强度分档，而非一刀切：
  - 指纹命中（AcoustID score ≥ 0.85 + MB 确认）→ auto
  - 仅文本命中 → review
  - `mt-eval scan` 提供回归工具：改档后立刻看到 auto 数 / precision / 错判变化。
- current decide 0.80 保守；指纹路径可放宽 auto 阈值提速度，文本路径只走 review。

### D. 扩容 golden（让 2 与 3 的结论站得住）
- README 待办：300 张（known-good ≥ 120，ambiguous 边界 ≥ 20）；重点覆盖中文老歌、港台冷门、多碟。
- 每补 20–40 张跑一次 `mt-eval scan` 记录曲线，纳入 `target/eval/scan.json` 基线。

## 5. 风险

- MB 文本兜底会放大 MB 流量：必须保持强 1 rps + 结果缓存；错误率高的查询（无结果）也要短缓存防风暴。
- AcoustID 无 key 时 `fpcalc` 白跑：无 key 环境应跳过指纹计算，直接走文本。
- 阈值放太宽的真实代价是「自动写错标签」——写回有版本记录与回收，可逆，但仍优先保守。

## 6. 下一步（实施顺序）

1. **A（半天）**：AcoustID 无 key / 无命中 → MB 发行搜索兜底（Review 级）。本机 e2e 数据验证「无 key 也有建议」。
2. **B（1 天）**：批量刮削按专辑聚合 + MB/AcoustID 并行。
3. **C（半天 + 调参）**：阈值分档上「指纹 auto / 文本 review」，`scan` 回归。
4. **D（持续）**：补齐 golden，滚动校准。

## 7. 交付物

- `mt-eval scan` 子命令（本次新增）：阈值扫描表 + `target/eval/scan.json`。
- 本文档（评估结论与路线）。
## 8. SMB/NAS 效率（实测）

### 8.1 瓶颈定位（代码级 + 微基准）

真实数据源 <NAS_MUSIC>（只读，SMB）：
- 目录枚举：jwalk 并行，约 5 ms/文件（便宜）；
- **stat 一次 ≈ 69 ms**（串行）、open+读标签 ≈ 86 ms —— 每文件两次 SMB 往返，是主要瓶颈；
- 旧实现：阶段 1 串行 stat、阶段 2（jwalk 内）串行读标签 → 每文件 ≈ 155 ms。

### 8.2 改动（mt-scan 两阶段重构）

1. 阶段 1 只做 jwalk 并行遍历收集候选（不做任何 per-file I/O）；
2. 阶段 2 用线程池（默认 8，可用 MT_SCAN_READ_THREADS 覆盖）并行执行
   stat → 判变（size+mtime，命中跳过读标签）→ 读标签；
3. 结果按遍历顺序填回，语义与测试保持不变（mt-scan 16 测试通过）。

### 8.3 真实 NAS 实测（Farland 专辑集 121 文件 / 75 音频）

| 场景 | 耗时 | 加速 |
|---|---|---|
| 旧串行（threads=1） | 27.9 s | 1× |
| 4 线程 | 5.4 s | 5.2× |
| 8 线程 | 3.1 s | 9.0× |
| 二次扫描（size+mtime 全命中，跳过读标签） | **41 ms** | ~680× |

- 结果一致性：三次扫描均 files=121 audio=75 skipped=46 failed=0。
- 全库约 9.5 万个文件：串行 ≈ 6 小时 → 8 线程 ≈ 40 分钟（仍未与 NAS 带宽解耦，见下）。

### 8.5 冷却等待代替「暂停等人工」（T53，2026-11-23）

原先批量任务遇到 MB 5xx 会立刻 `break` 并把任务置 `paused`，错误里写着「恢复后重新运行本任务」——
用户得盯着服务状态手动重跑，和「后台持续工作」的设定不符。

现在改为**在任务内部等冷却**：

- `busy_action(waited, remaining, budget) -> Wait(n) | GiveUp`：纯策略，单测覆盖；
  冷却结束后也至少等 1 秒再重试（避免 503 恢复瞬间的尖峰）；
- `with_busy_retry(op, sleep, still_running, on_wait, budget)`：把策略与真实 sleep/网络解耦，
  等待前后都会检查任务是否还在 `running`，所以**暂停/取消仍然立刻生效**；
- 预算默认 900 秒（`MT_SCRAPE_WAIT_SECS` 可调），超预算才收工，错误里带实际等了多久；
- 等待期间把「已等 N 秒」写进 job.error，任务中心能看见。

单测（5 个）：第一次繁忙第二次成功 → 自动继续且真的睡过；等待中被取消 → 不再重试；
预算 0 → 立刻收工；普通错误（非繁忙）只尝试一次；超预算返回带原因的 Err。

**测试暴露的真 bug**：`busy_action` 原先用原始 `remaining`(0) 与预算比较，
导致「预算 0」也会等 1 秒——改成拿「实际会等的秒数」比较。

### 8.6 503 端到端复现（T53 收尾，2026-11-23）

原来只有单测，没有真跑过 503。补上打桩开关后完整复现了一次。

**打桩开关**：`MT_MB_BASE` 覆盖 MB 地址（默认官方）。
`normalize_base` 是纯函数（去空白/去尾斜杠/空则回落），单独可测——
Rust 2024 里 `set_var` 是 unsafe，而这个 crate 禁止 unsafe，所以测试只覆盖纯逻辑。

**复现**：容器里同时起一个 std-only 的 503 桩（前 60 秒 503，之后返回合法 MB JSON），
把 `MT_MB_BASE` 指向它，然后触发批量重查：

```
[0s]  status=running progress=0/13   error="数据源繁忙，等待冷却后继续（已等 30 秒）"
[30s] status=running progress=0/13   error="数据源繁忙，等待冷却后继续（已等 60 秒）"
[60s] status=done    progress=13/13  error=""
```

桩恢复后任务**自己继续**并跑完 13/13，全程没有任何人工操作。

### 8.7 这一步抓到的两个真 bug

**bug 1：等待期间不可取消（最多延迟一个冷却周期）**

`with_busy_retry` 原来是「一次睡满 30 秒再检查状态」，用户点暂停要等 30 秒才停；
叠加多次重试实测**90 秒**才停。改为**分片等待**：每 1 秒检查一次 `still_running`。
实测暂停生效从 90 秒降到 **0.26 秒**。

顺带把「剩余冷却秒数」做成注入参数（`remaining_secs: impl Fn() -> u64`），
测试不再依赖全局原子量，也不需要在测试里改环境。

**bug 2：这类任务点了暂停/取消完全没反应**

`JobHub::pause/cancel` 原来是：

```rust
pub fn pause(&self, id: i32) {
    if let Some(c) = self.get(id) {   // ← 没注册进 hub 就直接跳过
        c.pause.store(true, ...);
        let _ = self.set_status(id, "paused");
    }
}
```

而 `scrape-recheck` 是用**裸 SQL** 建的任务行，没经过 `JobHub::spawn`，
所以既没有控制块、也**不会**写库 —— 这个任务从上线起就不理会暂停/取消。

修法：没有控制块时也要落库（注册任务仍然由 worker 自己收尾写 cancelled，不抢先）。
测试：`pause_and_cancel_work_for_unregistered_jobs`。

> 教训：内存态（JobHub）与持久态（job 表）是两套状态源，读写方必须对齐。
> 循环读库、控制台写内存，就会出这种「点了没反应」。

### 8.4 还能做什么（SMB 专项）

- 刮削阶段：同专辑 N 首的 MB 查询聚合为 1 次（网络限速而非文件 I/O 主导后，刮削将成下一瓶颈）；
- 指纹（fpcalc）：整个文件读取在 SMB 上很贵，仅对需要刮削的曲目按需计算，并控制并发（2–4）；
- 依赖网络盘符映射（本机 Z: = <NAS_SHARE>）即可用 mt-eval scan-dir 复测：
  `MT_SCAN_READ_THREADS=8 target/debug/mt-eval scan-dir --dir "<NAS_MUSIC>\Farland"`

### 8.5 进一步：不再单独 stat（2026-11-23）

`jwalk` 的 `DirEntry::metadata()` 会**再发一次 stat**。而 Windows 上
`std::fs::read_dir` 的 `DirEntry::metadata()` 复用目录枚举结果，**不额外 syscall**。

- 因此把遍历换成自己的并行 walker（`walk_parallel`）：worker 领目录 → `read_dir`
  → 文件直接取 `DirEntry::metadata()` 得到 size/mtime，不再单独 stat。
- SMB 上 stat 串行 69 ms/文件、4 并发 6 ms/文件（§8.1 实测），这部分开销整体消失。
- 遍历结果按相对路径排序，输出稳定（多线程顺序不再影响结果）；并保留
  「跳过隐藏目录」的旧语义（`.git`/`.mt-trash`/`.stfolder` 不进入）。
- 本地（Linux 容器，stat 仍必需）对照：1 线程 85 ms → 8 线程 22 ms，
  13 首真实样本导入 1.2 s，`/counts` 计数正确；桌面回归 23/23、控制台 0 错误。
- 新增测试 `parallel_walk_counts_and_unchanged_are_stable`：200 音频 + 20 非音频
  + 隐藏目录场景下计数正确，第二轮 200 首全部 unchanged（size/mtime 可靠取自枚举）。

## 9. 路线 A 已落地：无 key 文本兜底（2026-11-23）

### 9.1 改动

- 新增 `crates/mt-server/src/textsource.rs`：AcoustID 不可用时用 MusicBrainz
  发行搜索（不需要 key）按 title+artist 兜底。
- 结果类型 `Fallback`：`Hit / Disabled / NoTitle / NoHit / Failed`，
  失败原因直接拼进 API 的 `reason`，不再出现「只说不可用」的误导提示。
- **命中固定 score = 0.5**（低于 auto 阈值 0.80）→ 永远只会进「待确认」，
  不会自动写标签，准确率不受影响。
- 不推 `album` 建议：release 搜索返回的名字常是单曲/合集名，误改代价高。
- `MT_TEXT_FALLBACK=0` 可关闭。

### 9.2 验证（无 key 容器，真实 8089 服务）

| 曲目 | 结果 |
|---|---|
| track 6（一路向前） | 命中 MB 候选「一路向前」→ 1 条 title 建议（Review） |
| track 3 / 11 | `MusicBrainz 文本搜索无结果`（真实：MB 无对应发行） |
| track 4（点亮万盏灯） | `MusicBrainz 文本搜索失败：... status code 503`（MB 真返回 503） |

- 语义正确性：命中项 score=0.5、`ok=false`，不会被自动采纳。
- 单测 6 个：命中 / 无标题 / 无结果 / 搜索失败 / album 过滤 / 一致时不产建议。

### 9.3 仍待解决

- MB 503 是外部限流：兜底失败时用户看到真实原因（已达成），但**没有重试**。
  下一步可加「失败短退避 + 下次扫描重试」，避免一次抖动就放弃。
- 文本兜底只覆盖 title/artist/year；专辑与曲序仍需 AcoustID 路径或人工。
- 速度：兜底同样受 MB 1 rps 限制，批量时与指纹路径串行；路线 B（专辑聚合）
  落地后应一起考虑。

## 10. 路线 B 已落地：专辑级查询缓存 + 瞬时错误退避（2026-11-23）

### 10.1 专辑级缓存（`crates/mt-server/src/albumsource.rs`）

`album` / `year` / `artist` 是**专辑级**字段：整张专辑只需一次 MB 发行查询。

- `lookup_with(conn, album, artist, search)`：先查 preference 缓存
  （键 `mb.release.v2.<fnv>`，30 天），未命中才 `search` 并回写。
  v1 键 `mb.release.<fnv>` 仅为历史遗留，现已不再读取（PR #188 起）。
- 键做了归一化（小写、去空格标点），所以「海风与火」「 海风与火 」「farland/"
  Farland」都命中同一缓存。
- 只补**缺失**的专辑名：已有专辑名时不建议改（发行名可能是单曲/合集）。
- `propose_one` 包装为 `propose_one_core` + `album_level_proposals`，
  曲目级建议优先，专辑级只补空缺字段（按 field 去重）。

净效果：13 首专辑的专辑级查询从最多 13 次降到 **1 次**（其余命中缓存）。

### 10.2 瞬时错误退避 + 全局冷却（`crates/mt-sources/src/retry.rs`）

MB 维护窗口会整片返回 503；一次抖动不应让整批作废，也不应变相 DDoS。

- `RetryPolicy`：默认 3 次尝试，退避 1.2s → 2.4s（封顶 6s），
  **每次尝试都先过限速器**（不超 1 rps）；只对 5xx / 429 / 传输错误重试，4xx 立即失败。
- **全局忙碌冷却**：某次请求最终仍失败 → 标记 busy 30s；冷却期内的调用
  **立即失败**（错误文案「MusicBrainz 繁忙（服务端 5xx），N 秒后自动重试」），
  成功一次即清除。避免 10 首曲子各退避 3.6s（≈36s 白等）。

### 10.3 实测（MB 真实宕机时段，无 key 容器）

| 指标 | 结果 |
|---|---|
| 冷却生效 | 首次失败后，**7 个后续请求在 10 ms 内**快速失败（原每个 3.6 s） |
| 单批节省 | ≈ 25 s（7 × 3.6 s） |
| 命中仍可用 | 期间仍成功命中 2 首（MB 间歇可用），提案正常产出 |
| 单元测试 | mt-sources 17 个（含重试/冷却/封顶 6 个）、mt-server 91 个全绿 |

### 10.4 繁忙时自动暂停（已落地）

早期实现里，源繁忙会让每首曲子都记成 `failed`，用户看到一片红且不知道为什么。

- `scrape-recheck` 遇到「源繁忙」（错误文案含「繁忙」或全局冷却生效）时：
  该曲目的提案保持 **pending**（不是 failed），并**立即跳出循环**；
  任务状态置 **paused**，`error` 写「MusicBrainz 繁忙，已暂停；恢复后重新运行本任务即可继续」。
- 实测（MB 真实宕机时段，13 首待重查）：任务停在 `progress=1/13`、`status=paused`，
  只发起 1 次真实请求；若按旧逻辑会连打 13 次（每次退避 3.6 s ≈ 47 s 白等）。

### 10.5 仍待解决

- 冷却结束后**不会自动续跑**（需要用户点一次重查，或等下次批量）；
  更理想是把 busy 状态暴露给调度器做延迟重排。
- 专辑级缓存只解决「同一专辑多曲」；跨专辑仍需逐专辑查询（受 1 rps 约束）。
- 曲序（track_no）目前两路都不给建议，需要发行 tracklist（MB release 展开）。


## 9. 大库首屏：遍历即入库（2026-11-23）

### 实测（NAS，SMB）

| 观测 | 数字 |
|---|---|
| `music` 根目录**直接子项** | **95,230 个** |
| 只列这一层（readdir） | **237 秒**（≈400 项/s） |
| `FARLAND` 目录（9 文件 / 6 音频），完整扫描含读标签 | **4.43 秒** |

按 9.5 万文件外推：**完整读一遍标签要十几个小时**。

### 问题

原实现（`scanim::import_root_controlled`）是「整棵树遍历 + 读完所有标签 → 才逐条入库」：
进度条在动，但库里一行都没有，用户全程看不到数据。对 9.5 万文件的大库等于不可用。

### 改法：两段式，先让数据可见

```
阶段 1（快）  遍历目录 → 每攒 64 条就把「路径/大小/时间」写进 track（一个事务一批）
              ↘ 界面立刻能列出曲目（标签列暂时是「—」）
阶段 2（慢）  继续并行读标签 → 补齐 title/artist/album…
```

仍然**只走一遍目录树**（不是先扫一遍再扫一遍）。

- `mt_scan::scan_streaming(root, rules, prev, on_meta, on_walk)`：
  遍历途中把 `ScanEntry`（无标签）成批交出去；`on_meta` 返回 false 即取消。
  实现上在 `walk_parallel` 里加了「worker 每 64 条先交共享区、主线程每 250ms 排空」的流式通道。
- `scanim::upsert_meta_batch`：单事务批量 upsert，
  **只更新 rel_path / last_seen_at，不动 size/mtime**——留给阶段 2 判断"要不要重读标签"。
- `ScanImportReport` 新增 `indexed`（遍历阶段入库数）；`added` 改为 `indexed + 标签阶段补建`，
  用户看到的「新增 N 首」语义不变。
- 界面：扫描进行中每 5 拍（约 3 秒）刷新一次曲目列表与计数，
  文案改成「正在收录曲目…已发现 N 个文件（马上就能在列表里看到）」。

### 测试

`scanim::tests::rows_are_visible_before_tags_are_read`：
用独立只读连接观察，断言**标签阶段一开始**（第一个 `total > 0` 的进度回调）库里已经有全部行。

这条测试第一次跑就是红的，暴露了一个真问题：原先攒够 256 条才 flush，
小库遍历瞬间结束、一次都没交出去 → 阈值降到 64。

### 9.1 根因：每文件一次 stat（2026-11-23 实测定位）

用 `mt-cli scan --index-only` 与目录级计时（`MT_SCAN_TRACE_DIRS=1`）逐层拆开：

| 观测 | 数字 |
|---|---|
| 整库文件数 / 音频数 / 目录数 | 114,865 / 70,729 / **4,246** |
| 根目录（95,230 个直接子项）一次 readdir | **91–111 秒** |
| 全部目录 read_dir 合计（8 线程） | 462 秒 → 平均 109ms/目录 |
| **只走索引**总耗时 | **155.6 秒** |
| 首批可见延迟 | 111.3 秒（= 根目录 readdir 的时长） |
| 同一子目录：只走索引 vs 走+读标签 | **5.8 秒 vs 206.4 秒** |

结论：**目录遍历本身不贵**（4,246 个目录 8 线程约 58 秒），
贵的是**每个文件一次的元数据查询**——Rust 的 `DirEntry::metadata()` 在 Windows 上
调用 `GetFileAttributesExW`，SMB 上就是一次网络往返，实测约 **255ms/文件**：

```
114,865 文件 × 255ms ÷ 8 线程 ≈ 61 分钟   ← 改造前，纯等这个
```

### 9.2 改法：索引阶段不碰文件，元数据从「打开时」顺带拿

- `ScanRules::fetch_metadata`（默认 **false**）：遍历时不调 `metadata()`；
  只有需要判变（传了上一轮索引）时才打开
- 标签阶段改为**自己打开文件**，用 `mt_tagger::read_open(file)` 从**同一个句柄**
  取大小/修改时间（SMB 的 open 响应里就带着，不再是额外往返）
- 新增 `mt_scan::walk_index`：只走索引、完全不读标签，便于测量与"先出列表"
- 测试同步改写：原先断言「size/mtime 应从目录枚举可靠取得」——这个假设在 SMB 上**不成立**，
  现在断言「默认不取元数据；显式打开开关才取」

### 9.3 改造后（同一台 NAS，实测）

| 场景 | 改造前 | 改造后 |
|---|---|---|
| 整库索引（能看到全部 7 万曲目） | ≈ 61 分钟 | **2.6 分钟** |
| 整库完整扫描（含 7 万音频标签） | ≈ 78 分钟 | ≈ 20 分钟 |
| 子目录：只走索引 | — | **5.8 秒**（5,369 文件 / 111 目录） |
| 读标签成本（未优化） | 114ms/文件 | 114ms/文件 |

> 注：读标签要打开每个文件，SMB 上这是硬成本；7 万音频 ≈ 17 分钟。
> 因此「先出列表、后台补标签」的两段式是必需的，不是可选优化。

### 还能继续做

- 目录级并行度：SMB 上 4–8 线程最佳（`MT_SCAN_READ_THREADS` 可调）
- 根目录 9.5 万子项本身是瓶颈：可以先按一级目录分片入库，再逐片深挖
- 标签阶段可放到后台任务里跑，让「收录」和「补标签」两个进度分开显示


## 10. 耗时任务的后台化（2026-11-23）

### 为什么

NAS 上一次「补封面」可能跑几分钟、一次「导入」要逐条写标签。
同步跑在 HTTP 请求里 = 界面卡住、超时、关页面就断。

### 统一做法

```
接口只回 { job_id }  →  前端轮询 /api/jobs/{id}  →  任务中心看进度/暂停/取消
```

后端：

- `JobCtx`：`progress(done,total)` / `note(msg)` / `cancelled()` / `finish(status,payload)`
- `spawn_job(st, kind, total, f)`：建 job 行 → 注册取消标志 → 起线程 → 结束自动摘除
- `total=0` 表示「还在数」，前端显示不确定进度（流动条纹）而不是假百分比

前端：

- `waitJob(jobId, onProgress)`：轮询到结束、解析 payload、失败抛错
- client 里对「返回 job_id」的接口做**透明轮询**，调用方代码不用改

### 已改造

| 接口 | 说明 |
|---|---|
| `POST /api/covers/fill` | 预览同步（毫秒级）；真跑进任务，`coversource::fill_with` 按专辑组回报进度、可取消 |
| `POST /api/import/apply` | 进任务；`io::apply_import` 逐行回报进度、可取消 |
| `POST /api/trash/purge` | 进任务，按根回报进度、可取消 |

已经是任务：`/api/scan`、`/api/scrape/{batch,apply-all,recheck}`、`/api/organize/{apply,reverse}`、指纹 worker。

不需要改：`/api/encoding/scan`（只读数据库）、`/api/import/mtlib`（纯 CPU/DB）、`/api/export`（要把内容返回给浏览器下载）。

### 10.1 生命周期与消息（统一机制）

之前每个任务各写一套：有的看取消标志不看暂停，有的只在批次边界看。
现在收敛成两个方法：

```
ctx.progress(done, total)   // 进度：数字
ctx.message("正在补封面（3/10 个专辑）")  // 消息：人话
ctx.tick() -> JobFlow       // 生命周期：问一次
```

`tick()` 的语义：

| job.status | 返回 | 行为 |
|---|---|---|
| running | Continue | 继续 |
| paused | （阻塞） | 原地等，期间持续写心跳；恢复后继续，被取消则退出 |
| cancelled / 取消标志置位 | Cancelled | 尽快收尾 |

因此"暂停/恢复/取消"对**所有**后台任务一致生效，包括扫描（它原本自建 job 行 + 取消标志，
现已并入同一套 runner）。

消息存在 `job.message`（迁移 M17），任务列表与详情都带；界面在列表项和详情头部显示。

### 任务中心页面

原页面混着演示数据（`FILES: any[] = []`）、列表选中还会错位。现在全部走真实接口：
kind/status 中文名、不确定进度、payload 摘要、错误原文、状态化的操作按钮；
有任务在跑时每 2 秒自动刷新。

## 11. 迭代 14：先测量再优化——MB 请求账本与并发/变体去重（2027-01-02）

对应 `docs/known-gaps-scrape.md` P2-10「吞吐被 MB 的 1 rps 卡死」。结论先说：
**MB 1 rps 是第三方条款上限，代码只能减少请求数，不能突破速率**；本轮把主链里
「同一 URL 的并发重复请求」和「同一曲目文本变体的重复查询」两处纯浪费去掉了，
结果/建议/权重与门禁均不变。

### 11.1 单曲刮削主链的请求账本（`propose_one_typed`）

| 阶段 | 请求 | 限流/缓存 | 说明 |
|---|---|---|---|
| AcoustID 指纹查询 | 1 次 POST / 首（有 chromaprint 指纹时） | 3 rps 令牌桶 + 日配额；命中缓存 30 天、未命中 7 天、错误不缓存 | 响应已带 recording/专辑/年份，**不**再查 MB recording |
| 高置信度命中分支 | 无 MB 文本查询 | — | `outcome_from_hits` 直接出建议，再合并专辑级字段 |
| MB 文本召回（`textsource`） | AcoustID 未命中/低分/不可用时 ≤1 个唯一 release 查询/首 | 进程级 1 rps；响应体进 mt-sources 1h URL TTL 缓存；404/空响应不缓存 | 变体去重后每首最多 1 条相同查询（见 §11.3） |
| QQ / 网易云（`qqsource`） | 默认关闭；开启时每首各 1 次 | 各自 1.2s 进程级节拍 + 900s 冷却 | 与 MB 速率预算互不相干 |
| Discogs（`discogssource`） | 默认关闭（无 token） | 7 天缓存 | — |
| 本地 sidecar（`nfosource`） | 无网络 | — | 只读本地 .nfo / .mt.json |
| 专辑级 MB 查询（`albumsource::lookup`，经 `album_level_proposals` → `load_album_sources`） | 每个归一化 `(album, artist)` 1 次 | preference 缓存 30 天（**只缓存有把握的候选**：平票/不确定/404/错误不落库）+ mt-sources 1h URL TTL 缓存 + single-flight | 曲目级建议优先，只补空缺/不同的 album/artist/year |

批量路径 `batch_propose_parallel` 的专辑级查询先经 `album_sources_by_group` 按
`(album, artist)` 分组，整组只查一次（迭代 10 已有）。AcoustID 3 rps 相对 MB 1 rps
有 6 倍余量，**真正的瓶颈是 MB 请求数**。

### 11.2 模型（真实库，7 万首）

- 真实库 70,772 首：AcoustID 覆盖 54% → 约 3.25 万首未命中需文本召回；有专辑标签 20% → 约 1.4 万首，按每张 ~10 首归并后约 2 千个唯一 `(album, artist)`。
- MB 请求 ≈ 32.5k（文本）+ ~2k（唯一专辑）≈ **3.45 万次 ≈ 9.6 小时**（1 rps 地板）。
- 旧实测 ~20h 高于该地板的部分来自：多分片并发查同一 URL 各发一次、文本变体在非缓存响应下重复查询、失败/无结果重跑。

### 11.3 优化与实测

| 优化 | 位置 | 修复前 | 修复后 | 验证测试 |
|---|---|---|---|---|
| 同 URL 并发查询合并（single-flight） | `crates/mt-sources/src/musicbrainz.rs`（进程级 `InFlight`，与限流器/TTL 缓存同属 `shared()`） | 8 并发同 URL → **8 次 HTTP**；全链路 4 分片同专辑 → **4 次 / 3.08s** | **1 次 HTTP**；全链路 **1 次 / 0.08s**，提案一致 | `concurrent_identical_release_queries_are_merged_into_one_http_request`、`concurrent_distinct_release_queries_are_not_merged`、`concurrent_404_responses_are_shared_but_not_cached`、`failed_leader_is_not_shared_as_a_result`、`concurrent_same_album_tracks_share_one_mb_album_request` |
| 同曲目变体 release 查询去重 | `crates/mt-server/src/textsource.rs`（`maybe_fallback_with_busy` 按 `ReleaseQuery` 去重） | 3 个变体（标题+歌手 / 歌手+标题 / 标题+专辑）→ **3 次查询**（404/空响应不缓存时） | **1 次** | `identical_mb_release_queries_within_one_recall_are_attempted_once` |

single-flight 语义（与独立调用逐条对齐）：

- **不占限流槽**：跟随者在条件变量上等 leader，不经过 `RateLimiter::wait()`；
- **成功共享**：leader 拿到非空响应体并写入 TTL 缓存后，跟随者复用（含「缓存 miss 与成为 leader 之间上一个 leader 刚写完缓存」的二次检查）；
- **404/空响应**：同一刻的等待者共享「无结果」，但**仍不写缓存**（既有语义与测试不变）；
- **失败不共享**：leader 失败时等待者各自成为新 leader 重试，得到与独立调用一致的错误形态（4xx 立即失败、5xx 退避重试、全局冷却照旧）；
- **panic 安全**：leader 收尾守卫在 unwind 时也会出表并唤醒等待者；
- **速率不变**：不同 URL 仍串行过同一个 1 rps 限流器，`batch_parallel_does_not_break_mb_one_request_per_second` 的 ≥950ms 间隔断言保持通过。

### 11.4 取舍（明确没做）

- **不提高 MB 速率**：1 req/s 是按 IP 计的服务条款，突破即违规。
- **不给不确定/平票结果加长缓存**：`albumsource` 既有测试要求承平票/不确定不落库（防把错配固化 30 天）；这类结果由 1h URL TTL 缓存 + 本次 single-flight 兜住并发风暴。
- **不做文本召回各源并行**：默认 QQ/网易云关闭；开启时它们各自 1.2s 节拍远慢于 MB，总吞吐由各自配额决定，并行只降单曲延迟、不改吞吐，还会打乱来源顺序。
- **不跳过文本召回**：会改变结果覆盖（AcoustID 未命中的曲目靠它兜底）。
- **已核实无需再改**：主链已经接 `albumsource` 30 天缓存；批量和并行路径已按专辑分组；AcoustID 未命中已有 7 天缓存；MB 200 空结果已进 1h TTL 缓存。

### 11.5 仍然存在的瓶颈

- MB 1 rps 是外部上限：3.45 万次请求 ≈ 9.6 小时的地板无法靠代码再降；要更快只能减少查询类型或提升数据侧覆盖（见 `docs/known-gaps-scrape.md`「已知的数据侧天花板」）。
- 逐曲唯一文本查询没有可合并空间。
- 若后续要再压：可对「同一首曲目跨专辑 / 多次重跑」做持久化查询缓存（当前 1h 内存 TTL + 30 天 preference 只覆盖专辑级成功结果）。
