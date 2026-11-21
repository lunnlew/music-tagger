# SPEC-m-sidecar · 侧车导出

Status: draft · 2026-11-21

## Objective

让不读标签的消费端也能拿到元数据：`album.nfo`（Kodi/Emby）、`cover.jpg`、`<basename>.lrc`、`<basename>.mt.json`，并保证**不覆盖用户自己维护的文件**。

## Scope

- 包含：四种产物的生成与原子写；`sidecar_state` 所有权哈希；同专辑防抖合成；失败隔离（只告警不动标签）；`.mt.json` 作为回灌源。
- 不包含：标签写入（m-tagger）；服务端播放（Navidrome 等是外部生态）。

## Depends on

m-core。

## Key decisions

| 决策 | 出处 |
|---|---|
| 哈希不一致即视为用户改过，跳过并报告 | §6.5 |
| 同一 `album_dir` 1 秒防抖，只生成一次 nfo | §6.5 |
| sidecar 是派生数据，写失败绝不影响标签与版本链 | §6.5 |
| `.mt.json` 参与匹配，`source_trust=1.0` | §6.5 |

## Acceptance

- **三方写入**：我方写 → 用户改 → 我方再写，断言不覆盖用户内容。
- **防抖**：同一专辑 12 首连续 commit，`album.nfo` 只出现一次写入。
- **隔离**：`/music` 只读挂载时 sidecar 写失败，任务仍成功且 `SidecarWarning` 入报告。
- **回灌**：换机导入 `.mt.json` 后，匹配以本地 sidecar 为最高可信源。
- **格式**：nfo 为合法 XML；lrc 时间戳单调；cover.jpg 为合法 JPEG。

## Designs

无独立屏（在 `settings-sources` 的本地源与 `settings-library` 的导出区体现）。