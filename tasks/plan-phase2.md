# 实施计划：封面闭环收尾 + 准确率增强（第二阶段）

来源：本会话对代码/文档的核对结论（[multi-source-integration.md](../docs/design/multi-source-integration.md) §8.9、
[scrape-accuracy-speed.md](../docs/design/scrape-accuracy-speed.md) §6、`tasks/todo.md` 未勾项审计）。

> 任务勾选状态记录在 [todo.md](todo.md) 的「第二阶段」一节，本文件只描述做什么/怎么算完成。
> 历史背景：`tasks/todo.md` 是 M0–M8 的初版路线图。本次已按决策 A 审计过一遍
> （勾掉 T03/T41/T42/T45/T46，其余补了原因），并在该文件末尾追加「第二阶段」分节。

## Overview

封面链路已经闭环：**找**（CAA + iTunes）→ **选**（单曲缩略图）→ **批量补**（按专辑归组、幂等、可预览）
→ **看得见**（列表缩略图 + 占位）→ **筛得出**（`smart=no_cover`）→ **秒回**（`track.cover_at` 入索引）。

本阶段目标：
1. 把「找到的封面」真正落进音频文件（现在批量只存本地，要逐首点）；
2. 消除剩下的「每次读实际文件」与「需要人工恢复」的摩擦点；
3. 补一条准确率增量（曲序建议）与一处源扩展（Discogs 封面）。

## Architecture Decisions

- **曲序建议走「已有数据、零新增网络」**：Discogs 详情已经解析出 `track_titles`（按发行顺序），
  用它和当前 `title` 做相似度匹配得到序号，不额外发请求。匹配不到就不建议（宁缺勿错）。
- **内嵌状态入库而不是每次读文件**：与 `track.cover_at` 同思路，加 `cover_embedded_at`。
  因为文件可被外部工具改，采用「懒校验」：值为空时读一次文件并回填；本应用写成功即写值。
- **冷却后自动继续，而不是 paused 等人工**：批量任务遇到 MB 繁忙时，原本 `break` 并置 `paused`；
  改为「记录原因 + 睡到冷却结束 + continue」，仍可被取消。这样才符合「后台持续工作」的设定。
- **缩略图预生成需要新依赖**：`image`（MIT/Apache-2.0，`--no-default-features --features jpeg,png,webp`），
  存盘时同步生成 `<id>_64.jpg`；列表改用缩略图，详情页仍用原图。此项独立、可延后。

## Task List

### Phase 0：清理历史状态（先做，避免两份清单打架）

- [ ] **T0 审计 `tasks/todo.md` 未勾项**
  - 逐条对照代码/证据文件判断实际状态，把已完成的勾掉并附证据路径；确实未做的保留并注明原因。
  - 验收：未勾项数量下降且每条都有「为什么还没做」的一句话；不删任何条目。
  - 验证：改动后 `tasks/todo.md` 仍可读（英文/中文注释），diff 只有勾选与注释行。
  - 依赖：无 · 规模：S（1 文件）

### Phase 1：三个「直接见效」的增量（互相独立，可并行）

- [ ] **T51 曲序建议（Discogs tracklist → `track_no`）**
  - 描述：在 `coversource`/新模块里，用 Discogs `DiscogsRelease.track_titles` 与当前曲目标题做相似度匹配，
    命中则产出 `field = "track_no"` 的建议（Review 级，随专辑级建议一起进待确认）。
  - 验收：
    - [ ] 标题完全一致 → 建议序号 = `track_titles` 中从 1 开始的索引；
    - [ ] 相似度 < 0.6 → 不建议；
    - [ ] 同名曲目（重复标题）不产生歧义建议（两个都命中同一序号时放弃）。
  - 验证：
    - [ ] `cargo test -p mt-server discogs` 通过（新增 ≥3 个单测）
    - [ ] 容器内对真实专辑跑一次 `/api/scrape/batch`，观察建议里出现 `track_no`
  - 依赖：无 · 规模：S（2–3 文件：`discogssource.rs` 或新 `trackorder.rs`、`lib.rs` 合并点、测试）

- [ ] **T52 批量补封面支持「同时写入音频」**
  - 描述：`POST /api/covers/fill` 已有 `embed` 参数，但界面没暴露。列表页的「补封面」预览横幅加一个开关
    （默认关），并把结果里「写入成功/失败」分开显示。
  - 验收：
    - [ ] 开关关时行为完全不变（只存本地）；
    - [ ] 开关开时逐首写入，报告里 `embedded` 数量正确；
    - [ ] 只读模式下开关禁用并说明原因。
  - 验证：
    - [ ] `npm run build`（web）+ 桌面回归 `23/23`
    - [ ] 容器内实测：13 首库、开关开 → 音频文件大小变化 + `cover/embedded` 返回 1
  - 依赖：无 · 规模：S（2 文件：`LibraryPage.tsx`、`client.ts`）

- [ ] **T53 冷却结束自动续跑（不再需要手动恢复 paused 任务）**
  - 描述：批量刮削任务遇 MB 繁忙时，从「置 `paused` 并退出」改为「写清原因、睡到冷却结束、继续」；
    保持可取消，且不把曲目标成 failed。
  - 验收：
    - [ ] MB 503 期间任务状态仍是 `running`，`error` 里写明「等待冷却 N 秒」；
    - [ ] 冷却结束后自动继续，无需任何接口调用；
    - [ ] 取消（`/api/jobs/{id}/pause`）仍然立刻生效。
  - 验证：
    - [ ] 单测：注入「第一次 503、第二次成功」的假客户端，断言任务最终 `done` 且无 failed 曲目
    - [ ] 容器内用假 503 复现一次
  - 依赖：无 · 规模：M（3 文件：`lib.rs` scrape 循环、`mt-sources/retry.rs`、测试）

### Checkpoint：Phase 1
- [ ] workspace 测试全绿、clippy/fmt 干净
- [ ] 桌面回归 23/23、控制台 0 错误
- [ ] CI 11/11 全绿
- [ ] 人工确认后再进 Phase 2

### Phase 2：索引化续作

- [ ] **T54 内嵌封面状态入库（M16）**
  - 描述：加 `track.cover_embedded_at INTEGER`；写入音频成功时更新；`/cover/embedded` 先读库，
    值为空（从未检测）才读文件并回填，另提供 `?refresh=1` 强制重读。
  - 验收：
    - [ ] 连续调用 `/cover/embedded` 第二次不再读音频文件（日志/计时可证）；
    - [ ] 外部工具改了文件后，`?refresh=1` 能纠正；
    - [ ] 「删除封面」同时清 `cover_at` 与 `cover_embedded_at`。
  - 验证：单测（含对话式回填）+ 容器内两次调用耗时对比
  - 依赖：T52（写入路径统一后再接） · 规模：M（4 文件：`schema.rs`、`coversource.rs`、`lib.rs`、测试）

- [ ] **T55 列表缩略图预生成（可选，性能优化）**
  - 描述：存封面时同步生成 64px 缩略图 `<id>_64.jpg`，列表改用缩略图；缺失时回落原图。
  - 验收：列表单行图片 ≤ 8KB；无缩略图的老封面自动回落且不报错。
  - 验证：`cargo deny check licenses`（新依赖合规）+ 浏览器里 13 行加载体积对比
  - 依赖：无（但会新增依赖，建议单独提交） · 规模：M（3–4 文件 + Cargo.toml）

### Checkpoint：Phase 2
- [ ] 上述验收项全绿；CI 全绿；文档 §8 更新实测数字

### Phase 3：多源扩展（本阶段可选）

- [ ] **T56 Discogs `images[]` 作为第三封面源**
  - 描述：`DiscogsRelease.cover_url` 已解析，接入 `group_candidates` 作为 CAA 之后的补充候选。
  - 验收：候选里出现 `source=discogs`；与 CAA 去重；仍遵守相似度过滤。
  - 依赖：无 · 规模：S（2 文件）

- [ ] **T57 统一 provider 抽象（设计文档 M1）**
  - 描述：把 CAA/iTunes/Discogs 收敛到 `SourceDescriptor` + 统一 `SearchQuery/SourceCandidate`。
  - 说明：**只有 T51/T56 完成后才有价值**，否则是纯重构。
  - 依赖：T51、T56 · 规模：L（需再拆）

### Phase 4：需要人工或外部条件

- [ ] **T58 golden 扩容到 300 张**
  - 阻塞点：需要你确认标注来源（现有 15 张硬编码在 `crates/mt-eval/src/golden.rs`）。
  - 产出：`golden.rs` 或外部 JSON（known-good ≥120、ambiguous ≥20）。
  - 依赖：人工标注 · 规模：L（数据工作，不是编码）

- [ ] **T59 SMB 端到端复测**
  - 阻塞点：NAS 已停用。重挂载后跑 `mt-eval scan-dir --dir "Z:\..."` 复测 3 线程扫描与新 walker。

## Risks and Mitigations

| 风险 | 影响 | 应对 |
|---|---|---|
| 曲序建议错位（合辑/多版本 tracklist 顺序不同） | 中 | 只在标题相似度 ≥0.6 且唯一命中时建议；始终 Review 级；单测覆盖歧义场景 |
| 批量写音频很慢（每首 20–30MB 读写） | 中 | 默认关闭；报告分「已存本地 / 已写音频」两类；支持只对筛选结果执行 |
| `cover_embedded_at` 与真实文件漂移 | 中 | 懒校验 + `?refresh=1` 强制重读；不改用「信任缓存」的默认路径 |
| 自动续跑变成无限后台重试 | 中 | 冷却等待上限 + 单次任务的重试预算；日志可观测 |
| 新增 `image` 依赖带来构建/许可问题 | 低 | 单独提交、`cargo deny` 把关、失败就整项放弃（T5 是可选优化） |
| 与并行 agent 的改动冲突 | 高 | 每个任务单独提交、提交前 `git status` 确认、CI 绿了再下一个 |

## 已确认的决策（2026-11-23）

1. **清单记录位置 = A**：先审计 `tasks/todo.md` 的 32 个历史未勾项，已完成项勾掉并补证据，
   再在同文件末尾追加「第二阶段」分节。✅ 已完成（T03/T41/T42/T45/T46 勾掉；
   T10/T18/T43/T47/T49/T50 补了「为什么还没做」）。
2. **批量写音频默认关**（T52 按此实现）：补封面只存本地，写音频需显式打开开关；
   只读模式下开关禁用。
3. **任务编号**：与 `tasks/todo.md` 的「第二阶段」一致，本文件用 T51–T59。

## 已确认（2026-11-23 追加）

4. **自动更新源 = GitHub Releases**（用户确认「可以连 github」）：
   T49 接 `tauri-plugin-updater`，endpoint 指 `https://github.com/lunnlew/music-tagger/releases/latest/download/latest.json`，
   `createUpdaterArtifacts: true`，私钥放 Actions secret。

## 仍需你定（不阻塞 Phase 1）

- **T58 golden 标注来源**：你自己听/看，还是从某个已有曲库导出？决定了我能否批量灌数据。
- **T49 自动更新**：`tauri.conf.json` 的 updater 还没配，需要决定更新源（GitHub Releases 直连？）。

