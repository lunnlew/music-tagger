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

## 真实格式覆盖（2026-11-24 实测）

设计里按「10 格式」写，**实际用户的 NAS 只有 7 种**。不再为凑数造样本，
按真实存在的格式验收（证据：`tasks/evidence/t10-nas-formats.json`）。

| 格式 | NAS 数量 | 读 | 写（往返一致） |
|---|---|---|---|
| .mp3 | 42,936 | ✔ Id3v2 | ✔ |
| .flac | 22,719 | ✔ VorbisComments | ✔ |
| .wav | 3,223 | ✔ Id3v2 chunk | ✔ |
| .m4a | 1,402 | ✔ Mp4Ilst | ✔ |
| .wma | 434 | ✔ 自写 ASF 解析器 | ✘ 无写入器（只读） |
| .ape | 60 | ✔ Ape | ✔ |
| .mp4 | 3 | ✔ Mp4Ilst | ✔ |

ogg / opus / aiff / wv / dsf / mpc：lofty 支持，但库里没有样本，未在真实数据上验证。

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
