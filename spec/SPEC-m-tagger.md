# SPEC-m-tagger · 标签读写与安全写入

Status: draft · 2026-11-21

## Objective

安全地读写标签与封面：格式映射、编码修复、原子替换、journal、快照、回滚。这是「不写坏文件」的唯一执行者。

## Scope

- 包含：`lofty` 映射（读写双向）；Latin-1 回转 + 多编码打分；ID3v1/v2、Vorbis、MP4 写入策略；原子写状态机；journal 与崩溃恢复；文件快照；封面嵌入与格式（APIC/PICTURE/covr）。
- 不包含：匹配决策（m-match）、sidecar（m-sidecar）、批量调度（m-server / m-cli）。

## Depends on

m-core、m-db。

## Key decisions

| 决策 | 出处 |
|---|---|
| 整文件重写 + 同目录原子替换，不原地改字节 | §6.3 |
| MP3 默认 ID3v2.3 + UTF-16LE(BOM)，可选 v2.4 | §6.2 |
| 编码歧义（Top1−Top2 < 0.15）不写，标 `NeedsReview` | §6.2 |
| 写前快照：< 8MB 整份复制，大文件只存 TagSet | §6.3 |
| 未知帧原样保留（I5）；写后回读校验 | §6.1 / §6.3 |

## Acceptance

- **roundtrip**：MP3 / FLAC / M4A / OGG / Opus / WAV / AIFF / APE / WavPack / MPC 各 ≥10 个真实文件，写→读逐字段相等，未知帧不丢。
- **编码**：200 个中文老 MP3 + 20 个西文/日文样本，**误改率 = 0**；歧义样本 100% 进复核而非写入。
- **崩溃注入**：在 `Swap` 与 `Commit` 前后各 `SIGKILL` 50 次，累计 100 次，0 个文件损坏、0 次不可恢复。
- **异常**：只读文件、被占用文件、超长路径、损坏文件——全部跳过并给出原因，不重试、不中断整批。
- **无变化不写**：`tags_hash` 相同则直接返回 noop，不产生版本、不触碰文件。

## Designs

`encoding` 屏（预演报告）；`track` 屏（单曲编辑态）。

## 格式覆盖（2026-12-10 起以能力表为准）

真源：`crates/mt-tagger/src/formats.rs` 的 `AUDIO_FORMATS`。
扫描白名单、`scanim::is_audio`、写入端 TagType、无损判定、CLI 抽样全部从它派生——
以前这些清单散在 6 处，`.mp4` 只在注释里「有」、`.aac` 被当成 MP4 ilst、
`.dsf` 交给不支持 DSD 的 lofty，都是这么来的。

| 扩展名 | 容器 | 标签 | 读 | 写 |
|---|---|---|---|---|
| `.flac` | FLAC | VorbisComments | ✔ | ✔（NAS 实测） |
| `.mp3` | MPEG | ID3v2 / ID3v1 | ✔ | ✔（NAS 实测） |
| `.mp2` | MPEG | ID3v2 | ✔ | ✔ 夹具往返 |
| `.wav` `.wave` | RIFF | ID3v2 | ✔ | ✔ NAS 实测 + 夹具往返 |
| `.aiff` `.aif` `.aifc` | AIFF | ID3v2 | ✔ | ✔ 夹具往返（含别名） |
| `.m4a` `.m4b` `.mp4` | MP4 | ilst | ✔ | ✔ NAS 实测 + 夹具往返 |
| `.aac` | ADTS | ID3v2 | ✔ | ✔ 夹具往返 |
| `.ogg` `.oga` | Ogg | VorbisComments | ✔ | ✔ 夹具往返（含别名） |
| `.opus` | Ogg(Opus) | VorbisComments | ✔ | ✔ 夹具往返 |
| `.spx` | Ogg(Speex) | VorbisComments | ✔ | ✔ lofty（无样本） |
| `.ape` | APE | APEv2 | ✔ | ✔（NAS 实测） |
| `.wv` | WavPack | APEv2 | ✔ | ✔ 夹具往返 |
| `.mpc` | MPC | APEv2 | ✔ | ✔ lofty（无样本） |
| `.wma` `.asf` | ASF | 自写 ASF 解析器 | ✔（只读头） | ✘ 无写入器 |
| `.dsf` | DSF | 内嵌 ID3v2 | ✔（自写 `dsd`） | ✘ 无写入器 |
| `.dff` | DSDIFF | `ID3 ` 块 | ✔（自写 `dsd`） | ✘ 无写入器 |
| `.tta` | TTA | 头部 ID3v2 / 尾部 APEv2 | ✔（自写 `id3v2`+`apev2`） | ✘ 无写入器 |
| `.tak` | TAK | — | ✘ 只入库；补标签按 `NoEmbeddedTags`，不标不可读 | ✘ |

「写」的证据分三档：

1. **NAS 实测**（真实文件写→读回一致）：mp3/flac/wav/m4a/mp4/ape（`tasks/evidence/t10-nas-formats.json`）；
2. **夹具往返**（`every_writable_format_roundtrips`：5 个字段写完读回逐项比对）：
   flac/mp3/mp2/wav/wave/aiff/aif/aifc/m4a/m4b/mp4/aac/ogg/oga/opus/wv；
3. **仅 lofty 能力**（库里没有样本，未做往返）：mpc/spx。

DSD/TTA/WMA 一律拒绝写入（`WriteError::UnsupportedFormat`），封面嵌入同样拒绝——
这几种格式的标签是我们自己的只读解析器读的，交给 lofty 写会猜错容器。

写路径打开文件时**扩展名不认识就按内容判定**（`write::open_tagged`）：`.oga` 这类别名
不在 lofty 的扩展名表里，按扩展名打开会报 `UnknownFormat`，导致「扫描能看见、写入说读不出」。

### 读成本（2026-12-10 实测）

读标签仍是「先头 1 MB、失败再尾 256 KB」的常数成本，但新增了三条针对性路径：

| 情形 | 处理 | 实测传输量 |
|---|---|---|
| mp3/flac/wav/aiff | 头里有标签，一次读完 | 1 MB（21 MB 文件也只读 5%） |
| `.dsf` / `.dff` | 自写解析器：定长头 + 内嵌 ID3 块 | 1.05 MB（120 MB 文件 = 0.8%） |
| `.wv` / `.ape` / `.mpc` | 头解析后按尾部 APEv2 footer 补读 | 1 MB + 标签大小（≈1.3 MB） |
| `.tta` | 22 字节头 + 尾部 APEv2 | 1.3 MB |
| MP4，moov 在头部 | 头解析成功 | 1 MB |
| MP4，moov 在尾部且 ≤8 MB | 补读中间段，一次完整顺序读 | = 文件大小（不重复） |
| MP4，moov 在尾部且 >8 MB | 返回 `TagsMayBeAtEnd`，调用方整读一次 | 1.3 MB + 文件大小 |

`TagsMayBeAtEnd` 是**唯一**会触发整读的错误类型（`should_retry_full_read`）：
没有解析器的格式（`.tak`）和不带标签的文件（`NoTag`）永远不会再整读一遍。
证据与逐文件数字：`tasks/evidence/format-expansion-2026-12-10.json`；
复测工具：`cargo run --release -p mt-tagger --example read_cost -- <目录>`。

### 摸底工具

`mt-cli formats --dir <库根> [--file <文件>...] [--roundtrip] [--json]`：
按扩展名分组抽样读标签，报告每个格式的容器/标签类型/字段命中；
`--roundtrip` 再把样本拷到本地临时目录、写一组哨兵值、回读比对，
给出「读回一致」矩阵（绝不改动原文件）。

### 这两轮用真实文件抓出的两个 bug

1. **ASF/WMA 在部分入口被误判成 Mpeg**：扫描路径早就有自写 ASF 解析器，
   但 `read_bytes`/`read_file`/`read_open` 直接交给 lofty（它没有 ASF 处理器），
   于是同一份 .wma 在扫描里能读、在 CLI 与写入回读里报「invalid frame」。
   已统一：三个入口先认 ASF 魔数再分派。
2. **MP4/M4A 的年份写进去读不回来**：写侧只对 Id3v2 特判 `RecordingDate`，
   漏了 `Mp4Ilst`，lofty 保存时把 `ItemKey::Year` 静默丢弃。
   往返矩阵里表现为「除 year 之外全对」。已抽出 `write::key_for(field, tag_type)` 统一。
