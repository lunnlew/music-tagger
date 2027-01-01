# 03 · 标签读写与文件组织

> 本文包含 §6 / §9：编码修复、原子写、封面、侧车、重命名与移动。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

---

## 6. 标签读写

### 6.1 读取映射

`lofty` 的 `Tag` 与 `TagSet` 之间做一层显式映射，**不做 `From` 自动转换**，因为映射规则需要版本化（各来源写入习惯不同）。

要点：
- ID3v2.3 的多艺术家用 `/` 分隔，v2.4 用 `\0`；MP4 用多个 `©ART` atom；Vorbis 用重复字段。读取时统一拆成 `Vec<String>`，写入时按目标格式再合并。
- MusicBrainz ID 在 ID3 里是 `TXXX:MUSICBRAINZ_TRACKID` 等，在 Vorbis 里是 `MUSICBRAINZ_TRACKID` 字段。必须双向映射，否则"刮削过的库"会被重复刮削。
- 保留 `unknown`：未识别的帧原样序列化进 `raw_json`，写回时合并，避免破坏其他软件写入的私有帧。

### 6.2 编码修复（本项目最关键的技术点）

国内存量 MP3 大量是 **ID3v2.3 + GBK**，甚至标称 `Latin-1`（encoding=0）但内容是 GBK；ID3v1 的 30 字节字段几乎全是 GBK 或 cp1252。

**问题**：`lofty` 会按帧声明的编码解码，遇到"声明 Latin-1、实际 GBK"时得到乱码字符串，且原始字节已丢失。

**方案：Latin-1 无损回转 + 多编码打分。**

```rust
fn repair(declared: Encoding, s: &str) -> Option<(String, &'static Encoding)> {
    if !matches!(declared, Encoding::Latin1 | Encoding::Unknown) { return None; }
    // Latin-1 是字节↔字符的一一映射，可无损回转
    let bytes: Option<Vec<u8>> = s.chars()
        .map(|c| (c as u32 <= 0xFF).then_some(c as u8))
        .collect();
    let bytes = bytes?;
    // 按优先级尝试：UTF-8 → GB18030 → BIG5 → Shift_JIS
    // 用 decode_without_bom_handling_and_without_replacement 判合法性，
    // 再用"常用汉字覆盖率 + 控制字符数"打分，取最高分
    pick_best(&bytes)
}
```

细节：
- **判分**：合法解码 + 常用字表（GB2312 一级 3755 字）命中率 + 无 C0/C1 控制字符 + 无连续替换字符。GB18030 几乎接受任意字节，所以不能只看"是否合法"，必须看"是否像中文"。
- **缓存**：探测结果写入 `track.enc_hint`，同一目录下多数文件的编码一致，可作为先验降低误判。
- **ID3v1**：直接按 `gb18030` 解码，失败退 `windows-1252`；写入时同步 ID3v1（可配置关闭）。
- **写回**：MP3 默认 **ID3v2.3 + UTF-16LE(BOM)**（老车机/老播放器兼容性最好），可选 v2.4 UTF-8；FLAC/OGG/Opus 的 Vorbis Comments 天然 UTF-8；MP4 的 `ilst` 天然 UTF-8。

#### 硬性规则（v0.2 新增，源自竞品事故 #684）

1. **歧义即不写**：Top1 与 Top2 分差 < 0.15，或 Top1 综合置信度 < 0.80 → **不自动修改**，标 `NeedsReview`，等人工确认。
2. **西文保护**：若原文已是合法 UTF-8 且不含 C1 控制字符，则不进入 GBK 分支——`Céline Maren` 必须是 `Céline Maren`，不能被当成 GBK 两个字节合成 `閘`。
3. **批量必先预演**：先生成 `EncodingReport`（文件、原值、候选值、置信度、将变/不变），用户确认后才执行；**执行前对每个将变的文件写快照**。
4. **修复走版本链**：`op = fix_encoding`，单独成一条版本，可一键回退整批。
5. **不修就明说**：无法判定的文件标黄并输出原因，禁止"猜一个最像的"。

**验收标准**：语料库 200 个真实中文老 MP3 + 20 个含西文重音/日文的样本；修复后人工抽检 50 个，标题/艺术家正确率 ≥ 98%，**误改率 = 0**（宁可漏改不可错改）。

### 6.3 写入状态机与原子性

```
Idle
 └─> Snapshot     复制原文件到 .mt-backup/<op_id>/（< 8MB）或记录原始 TagSet
      └─> Prepare  在目标同目录创建 .mt-<uuid>.tmp，写入完整新文件
           └─> Verify  重新打开 tmp，读取并校验目标字段
                └─> Swap     fsync(tmp) + 原子替换
                     │        Windows: ReplaceFileW（保留 ACL/创建时间）
                     │        Unix:    rename(2)
                     └─> Commit  op_log + tag_version 同事务追加；写完后删备份（按保留策略）
                          └─> Sidecar  若启用，刷新 album.nfo / cover.jpg / .lrc / .mt.json
                                       失败只告警，不回滚标签（sidecar 是派生数据）
```

失败路径：任一步失败 → 删除 tmp → 依据快照恢复 → 记录 `WriteFailed` + 原因。**`Swap` 是唯一不可中断的临界区**，替换本身在三个平台都是原子的。

崩溃恢复：启动时扫描 `.mt-journal.jsonl` 中状态非 `Commit` 的记录，若目标文件不存在但备份存在 → 恢复；若 tmp 残留 → 删除。恢复动作本身也要记日志。

**为什么整文件重写而不是原地改字节**：`lofty` 原地改标签需要处理 padding、帧重排、ID3v2 头大小回填，任何一步中断都会产生损坏文件。整文件重写的代价是几十 MB 的 IO，换来的是"断电也不坏"。

**版本与文件的关系**：`tag_version` 记录的是"标签值"，`snapshot` 记录的是"文件级备份路径"。回退时优先用快照（字节级还原）；快照已过期则用 `before` 重建标签再走一次写入（语义级还原，可能丢失原始 padding 与字节顺序，但字段完全一致）。

### 6.4 封面

- 下载后统一转 WebP，**写回规格**：`cover.webp` 边长 1000px、质量 85（约 100–200KB）；UI 缩略图另存 256px。
- 写回位置：MP3 → `APIC`（`image/jpeg` 或 `image/webp`，注意部分老播放器只认 JPEG，提供"兼容模式"开关）；FLAC → `PICTURE` block；MP4 → `covr`。
- 多图（封面/封底/CD 面）v1 只保留正面。
- 内存：UI 最多同时持有 200 张 256px 纹理，LRU 淘汰；大图只在详情面板解码一张。

### 6.5 侧车文件（v0.2 新增）

目的：让**不读标签**或**标签支持不全**的消费端（Navidrome / Jellyfin / Kodi / foobar2000 / 移动播放器）也能拿到同一份元数据。

**产物四类**，默认全部关闭，按库粒度开启：

| 文件 | 位置 | 格式 | 消费端 | 说明 |
|---|---|---|---|---|
| `album.nfo` | 专辑目录 | Kodi/Emby NFO（XML） | Kodi、Jellyfin、Emby | 专辑级聚合：标题、艺术家、年份、流派、曲目列表、MusicBrainz ID |
| `cover.jpg` | 专辑目录 | JPEG | 几乎所有播放器与服务器 | 与内嵌封面同源，另存一份；已存在且非我方所写则跳过 |
| `<basename>.lrc` | 与音频同目录 | LRC | Navidrome、foobar、手机播放器 | 仅当拿到歌词时生成；**不删除**已有 LRC |
| `<basename>.mt.json` | 与音频同目录 | 自有 JSON | 本工具 | 全量 `TagSet` + 版本摘要 + 源 ID，用于换机/重建库时无损恢复 |

**`album.nfo` 结构（最小可用集）**

```xml
<?xml version="1.0" encoding="UTF-8"?>
<album>
  <title>旧时光</title>
  <artist>顾云舟</artist>
  <albumartist>顾云舟</albumartist>
  <year>2003</year>
  <genre>华语流行</genre>
  <musicbrainzalbumid>...</musicbrainzalbumid>
  <track>
    <position>1</position>
    <title>长夜将明</title>
    <duration>342</duration>
  </track>
</album>
```

**写入规则（防覆盖是关键）**

1. **标记所有权**：我方写出的文件在 `sidecar_state` 里登记 `owner` 与内容哈希。
2. **覆盖判定**：
   - 文件不存在 → 写。
   - 存在且哈希与 `sidecar_state` 一致 → 说明是我方上次写的，可覆盖。
   - 存在但哈希不一致 → **说明用户或其他软件改过**，默认**跳过并报告**，绝不静默覆盖。
3. **原子写**：同目录 tmp + rename，与标签写入同一套工具函数。
4. **失败隔离**：sidecar 写失败只记 `SidecarWarning`，不影响标签写入结果与版本链。
5. **聚合去重**：同一专辑 12 首的写入会触发 12 次 `CommitOutcome`，`mt-sidecar` 按 `album_dir` 做 1 秒防抖，只生成一次 `album.nfo`。
6. **导入**：启动扫描时若发现 `.mt.json`，可作为 `NfoSource` 本地文件源（`source_trust = 1.0`）参与匹配——这是"换机恢复"路径。
   本地侧车（`album.nfo` / `.mt.json`）经 `SourceRegistry` 派发（宿主注入曲目路径上下文），
   命中产出 `SourceCandidate` 进入多源融合与信任校准；开关仍由 `/api/sources` 的 `nfo` 行控制。
   见 `docs/design/multi-source-integration.md` §9。

---

## 9. 文件组织与重命名

### 9.1 模板

```
{album_artist}/[{year} - ]{album}/[{disc:02}-]{track:02} {title}
```

- 支持 `{field}`、`{field:02}` 补零、`[...]` 条件段（字段为空时整段省略）。
- 默认模板把年份与碟号**连同它们的分隔符**一起收进条件段：字段为空时只少那一段，
  不会把相邻的字面量 `-` 留在原处变成 `-01 晚风.flac` / `- 旧时光/` 这种畸形路径段
  （#498 验收 5）。字段齐全时渲染结果与旧模板逐字相同。
- 提供 3 个预设：Picard 风格、foobar 风格、扁平（`{artist} - {title}`）。
- 渲染结果实时预览（选 3 个样本文件），避免"批量执行后才发现模板写错"。

### 9.2 跨平台清洗

| 规则 | Windows | macOS | Linux |
|---|---|---|---|
| 非法字符 | `<>:"/\|?*` + 控制字符 | `/` + `:`（Finder 显示为 `/`） | `/` + `\0` |
| 保留名 | CON/PRN/AUX/NUL/COM1-9/LPT1-9 | 无 | 无 |
| 结尾 | 去尾部空格与 `.` | 允许 | 允许 |
| 长度 | 单段 ≤ 255，全路径 ≤ 260（或 `\\?\`） | 单段 ≤ 255 | 单段 ≤ 255 |
| 归一化 | NFC | NFD（HFS+）/ NFC（APFS） | 原样 |

替换策略：非法字符 → `_`；连续空白 → 单空格；可选"中文标点保留 / 转半角"。

### 9.3 冲突与移动（v0.2 重写，源自 #658 / #674 / puddletag #998）

**前置校验（缺一不可，任一失败即整体拒绝）**

1. **路径必须是绝对路径**：`is_absolute()`；相对路径直接报错，绝不交给 `join()` 去隐式解析。
2. **必须在已注册库根之下**：`canonicalize(target).starts_with(canonicalize(root))`；同时校验**目标盘符/挂载点存在**。
3. **禁止残留占位符**：渲染结果里出现 `{...}` / `${...}` / `%var%` 一律拒绝——这正是 #658 的触发条件。
4. **禁止 `..` 段与空段**：路径组件校验，`Component::ParentDir` 直接拒绝。
5. **单次批量上限**：一次移动 ≤ 2000 个文件，超出要求分批（避免半途失败留下大面积不一致）。

**预演（dry-run）**

生成 `MovePlan`：`旧路径 → 新路径`、冲突项、将创建的目录、将跳过的项、预计字节数。用户确认后才执行；预演结果可导出 CSV。

**执行**

```
mkdir -p 目标目录
  → 冲突处理（见下）
  → rename（同卷） / copy + fsync + verify + delete（跨卷 EXDEV）
  → 回读校验：exists + size 相等 + mtime 在容差内
  → 同事务更新 track.path + 追加 tag_version(op = rename)
  → 失败则反向移动并记 Span 级错误
```

**冲突策略**（必须显式选择，无默认值）：

| 策略 | 行为 | 适用 |
|---|---|---|
| 跳过 | 保留原文件，记 `Skipped(Conflict)` | 默认推荐 |
| 加后缀 | `标题 (2).flac` | 同专辑重复下载 |
| 覆盖 | 需二次确认 + 先备份被覆盖文件 | 明确替换 |
| 合并目录 | 只移动不重名的文件 | 分批归档 |

**失败语义**：单个文件失败不中断整批，但整批结束时给出 `MoveReport`（成功/跳过/失败 + 原因），并且**只要有一个失败，就允许一键"反向撤销整批"**。

**为什么这些校验必须做**：竞品事故里，470 个文件因为一个未替换的占位符被移进容器可写层，界面还显示 success——根因就是"没校验 + 相对路径 + 无回读"三件事同时缺失。

---
