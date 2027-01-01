# 09 · 准确率评估与保障体系

> 本文为 §25：评估集、指标口径、CI 门禁、线上漂移监控、错误归因。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

> **现状口径（2026-12-16 人工裁决 B）**：当前候选级 `mt-eval replay-gate --engine track` 的 track holdout auto 49 / Wilson 0.927；CI 门禁为 train coverage ≥0.90、train/holdout auto precision ≥0.95、holdout auto ≥30、holdout Wilson 95% 下界 ≥0.90，已接通 PR/主干（路径过滤）。但样本量不足以支撑 ≥99% 的公开承诺。接受当前规模、不再扩样；对外口径降级为「有门禁但样本不足」。下文 §25 的 300 张 Golden Set、≥99% auto precision、≥95% album exact 等均为**设计目标**，不是已达成或对外承诺。

---

## 25. 准确率评估与保障体系

> 没有评估集的"准确率"只是感觉。这一章回答三个问题：**怎么定义对、怎么量、怎么防止变差。**

### 25.1 三条前提

1. **准确率不是一个数**：字段级、记录级、专辑级、歌词级是四个不同的指标，混在一起谈没有意义。
2. **错误代价不对称**：写错 artist 比没写 artist 严重得多。所以自动写入的 **precision 目标 ≥ 99%**，宁可覆盖率只有 60%。
3. **"正确"要允许集合**：同一 recording 的不同 release（首版 / Remaster）在 title、artist 上一致，只在 year、label 上不同。评估时 year 应按**可接受值集合**打分，否则会把正确结果判错。

### 25.2 指标定义

| 指标 | 口径 | 目标 | 门禁 |
|---|---|---|---|
| **Auto precision** | 自动写入（L1 及以上）的记录中，字段级正确的比例（按字段加权平均） | ≥ 99% | 下降 > 0.5% 阻断合并 |
| **Album exact match** | 整张专辑的 release 与曲目对齐**完全正确**的比例 | ≥ 95% | 下降 > 1% 阻断 |
| **Coverage** | 自动写入文件数 / 可匹配文件数 | ≥ 60% | 下降 > 3% 需书面说明 |
| **Review hit rate** | 复核队列中"确有错误"的比例 | 40% – 90% | 越界告警（太低=规则吵，太高=覆盖不足） |
| **Lyric accept precision** | 被接受的歌词中正确的比例 | ≥ 98% | 下降 > 1% 阻断 |
| **Field F1** | title / artist / album / track 各自的 F1 | 监控项 | 不阻断，但需在报告中列出 |
| **Match latency p95** | 单张专辑匹配耗时 | < 800ms | 上升 > 20% 告警 |

**统计口径统一用 Wilson 下界**，不用原始比例：30 条样本 0 错误，原始 precision 是 100%，但 Wilson 下界只有约 88%。§19.7 的熔断同此口径。

### 25.3 评估集（Golden Set）

**规模：300 张专辑**，按真实用户库分层抽样，而不是"挑好匹配的"。

| 分层 | 数量 | 说明 |
|---|---|---|
| 华语流行（2000s–2020s） | 80 | 主力场景 |
| 老歌 / GBK 编码 | 40 | 编码修复的主战场 |
| 古典 | 40 | composer / performer 语义复杂 |
| OST / ACG | 40 | 同人、多版本、罗马字 |
| 合辑（Various Artists） | 30 | 最容易错配 |
| 多碟 / Box Set | 30 | 碟号与对齐 |
| 日文 | 20 | 罗马字与假名 |
| 电子 / 单曲 | 20 | 同名曲多、时长短 |

**每条记录的内容**：

```json
{
  "album_id": "gs-0042",
  "root": "fixtures/gs-0042",
  "expected": {
    "release_mbid": "…",
    "source": "musicbrainz",
    "album": "旧时光",
    "album_artist": "顾云舟",
    "year": [2003],
    "tracks": [
      {
        "file": "01.flac",
        "duration_ms": 342000,
        "recording_mbid": "…",
        "accept": {
          "title": ["长夜将明"],
          "artist": ["顾云舟"],
          "album": ["旧时光"],
          "track": [1],
          "year": [2003]
        }
      }
    ]
  },
  "fixtures": ["fixtures/http/gs-0042/*.json"]
}
```

**三条纪律**：

1. **不存音频**（版权）：只存文件名、时长、哈希；匹配测试用录制的 HTTP 夹具，不依赖真实音频。
2. **留出 30% 作 holdout**：调权重、调阈值只能看 70%，否则指标会虚高。
3. **版本化**：`golden-v1`、`golden-v2`……每次增删都记 changelog；不同版本的结果不可直接比较。

### 25.4 离线评估流水线

```
mt-eval run --set golden-v1 --fixtures recorded --out report/
```

| 步骤 | 内容 |
|---|---|
| 1. 加载 | 读 golden set + HTTP 夹具（VCR 格式，离线回放） |
| 2. 匹配 | 走与线上**完全相同**的 `mt-core` 路径（禁止为评估写捷径） |
| 3. 判定 | 按 25.2 的口径计算，逐条记录对/错 |
| 4. 归因 | 错误按 25.7 的 taxonomy 自动归类 |
| 5. 输出 | `report.json`（机器读）+ `report.md`（人读，含错误样例 Top 20） |

**确定性**：固定随机种子、禁用网络、禁用指纹（除非该用例标注需要）；同一输入两次运行结果必须完全一致。

### 25.5 CI 门禁

**触发条件**（改动以下任一路径）：

- `mt-core/src/score.rs`、`normalize.rs`、`match/`
- `mt-sources/src/**`（源适配）
- `mt-tagger/src/encoding.rs`

**规则**：

| 检查 | 阈值 | 动作 |
|---|---|---|
| Auto precision | −0.5% | 阻断 |
| Album exact | −1% | 阻断 |
| Coverage | −3% | 需 PR 说明 |
| Match latency p95 | +20% | 告警 |
| Golden set 全量通过 | 100% | 阻断（用例本身不能删） |

**多源融合门禁（#1031 第 4 片，2027-01-01，CI `eval-gate` job 已接入）**：
`mt-eval replay-gate --engine fusion --dir tests/golden/fusion/v1`（19 张融合夹具，train 15 / holdout 4）
按**信任校准口径**判定（阈值唯一来源在 `crates/mt-sources/src/trust.rs`，`crates/mt-eval/src/thresholds.rs`
re-export；口径说明见 `tests/golden/fusion/v1/README.md`）：

- 字段级 `auto` iff `confidence >= 0.80 && support >= 2 && winner_trust >= 0.85 && !trust_conflict`，
  否则 `confidence >= 0.50` 判 `review`，否则 `none`；整条专辑保守聚合（任一 review → 整条 review）；
- 门禁阻断项（train）：失败样例非空、危险误配（期望非 auto 却 auto）> 0、
  冲突场景误采纳率 > 0.0、auto recall < 0.95、高置信档（最高 confidence = 1.0）一致率 < 0.95、
  覆盖度不足；holdout 只报告。

当前实测：train 15/15 符合 expected（auto 7/7、review 7、none 1），危险误配 0，冲突场景误采纳率 0.000，
高置信档一致率 1.000；旧口径（只看 confidence ≥ 0.80）在同样 19 张上危险误配 7、冲突场景误采纳率 3/7，
故不再作为门禁口径。

生产侧已于迭代 8 接入同一份信任校准口径（共享实现 `mt-sources::trust`，来源信任表与出厂夹具逐项一致）：
`/api/match` 的融合视图（候选级/字段级/顶层 `fusion`）带出 `winner_trust` / `dissent_trust` /
`trust_conflict` / `calibrated_decision`，但**仍只展示、不改变 `pick`**；后台刮削的自动采纳在既有安全条件
（`MIN_SCORE` / `MIN_MARGIN` / AcoustID 指纹 / 非歧义等）之上，要求 `fusion.calibrated_decision == "auto"`
才允许自动写，否则降为 review（`ok=false`、自动写入门控留待人工复核；旧 payload 缺该字段按 `none` fail-closed）。
单源（含单源 AcoustID 指纹）、低质源多数、信任冲突、未知源/非有限 trust 一律不得 auto。

**迭代 12（打分口径对齐，2027-01-02）**：`source_trust` 打分路径统一取共享信任表、`duration_sim`/指纹文档与实现对齐后，CI 四条门禁复跑结果全部保持不变：
answer gate `total=21 train=14 holdout=7 ok=14 auto_recall=1.000`；候选专辑 replay-gate
`train auto=43 auto_correct=43 precision=1.000 wilson_lb=0.918 dangerous=0 failures=0` /
`holdout auto=9 auto_correct=9 precision=1.000 wilson_lb=0.701`；track engine
`train tracks=461 auto=205 precision=1.0 coverage=1.0; holdout auto=49 wilson_lb=0.927`；fusion
`train total=15 expected_auto=7 auto=7 auto_correct=7 auto_recall=1.0 review=7 none=1 pass=15 dangerous=0`。
整专辑轨号权重 0.25 的试验实现使候选专辑 train 2 条 auto 退化为 review（auto recall 1.0→0.9535），
故按「不强行改权重」原则回退、保留原权重与上述基线；原因见 `docs/04-matching.md` §7.4 规则 2。

**抗抖动**：连续跑 3 次取中位数；若 3 次结果不一致，说明有非确定性，先修确定性再加门禁。

### 25.6 线上精度监控

CI 只能证明"没变差"，证明不了"线上真实如何"。线上靠 §19.7 的抽检：

```
抽检 → precision_stat → 按源 / 按字段 / 按库切片 → 滑动窗口 + CUSUM
```

| 信号 | 判定 | 动作 |
|---|---|---|
| 某源 precision 连续 2 周下降 > 3% | 漂移 | 自动降权 + 提示"该源质量下降" |
| 某字段错误率突增（如 album） | 映射问题 | 触发该字段的规则复核 |
| Review hit rate 突变 | 阈值或规则问题 | 检查是否规则太吵/太松 |
| Coverage 突降 | 源失效或召回退化 | 源健康检查 |

### 25.7 错误归因（taxonomy）

每条错误必须能落到一个类别，否则无法改进：

| 类型 | 典型表现 | 检测手段 | 修复动作 |
|---|---|---|---|
| 源数据错误 | 翻唱挂在原唱下 | 多源不一致 + 人工复核 | 降权 / 加入源黑名单 |
| 召回缺失 | 明明有却搜不到 | golden set recall | 增加 query 变体 |
| 排序错误 | 同名不同曲排第一 | 人工拒绝率 | 调权重 / 加特征 |
| 对齐错误 | 整专辑对但轨号错位 | 时长向量残差 | 匈牙利约束收紧 |
| 字段映射错 | `feat.` 进 title | 规则校验（正则/长度/分隔符） | 修映射表 |
| 编码错误 | GBK 误判 | 乱码检测 | §6.2 规则 |
| 归因缺失 | 无法解释 | — | 补 `decision_json` |

### 25.8 变更管理：影子模式

新打分规则不直接上线，先**影子运行**：

- 本地对已入库的 N 千条重算，与现行结果对比，只记录分歧、不写盘；
- 输出"若启用将改变 X 条，其中 Y 条现行是错的"；
- 人工抽看分歧样本，确认后再切换。

这一步能把"看起来更聪明"和"确实更准"区分开。

### 25.9 发布门槛

| 版本类型 | 门槛 |
|---|---|
| 每次合并 | CI 门禁全绿（25.5） |
| minor 版本 | CI `replay-gate --engine track` 全绿（当前 track holdout auto 49 / Wilson 0.927；门禁：train coverage ≥0.90、train/holdout auto precision ≥0.95、holdout auto ≥30、holdout Wilson 下界 ≥0.90）；CI `replay-gate --engine fusion` 全绿（train 15 张全对、危险误配 0、冲突场景误采纳率 0.000、高置信档一致率 1.000）；对外不宣称 ≥99%（样本不足） |
| major 版本 | 以上 + 影子模式评估报告 + 至少 1 个真实库的回归 |

### 25.10 不做的

- **全量人工标注**：成本不可持续；300 张分层样本足够支撑统计判断。
- **在线学习 / 自动调参**：用户拒绝样本只用于**离线**调参，不在客户端实时改权重（不可解释、易被污染）。
- **众包评分**：刷分成本低、治理成本高；用抽检精度替代（§23.7）。
- **以下载量/使用量作为质量代理**：流行 ≠ 准确。
