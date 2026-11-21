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
