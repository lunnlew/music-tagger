# Capability Map: 音橱（Music Shelf）

> 状态：proposed · 2026-11-21
> 依据：`docs/` 设计文档（章节号全局唯一，如 §3.1、§6.3）
> 模块 id 一经确定不再改名；规格、计划、命令都按模块 id 选择工作。

## 模块表

| Module id | Responsibility | 依赖 | 对应设计 |
|---|---|---|---|
| m-core | 领域模型、打分、版本语义、不变量 I1–I10 | — | §4 |
| m-db | SQLite schema、版本链、索引、多库 | m-core | §5 / §21 / §24 |
| m-scan | 目录遍历、增量扫描、脏检查 | m-core, m-db | §5.2 / §21.3 |
| m-tagger | 标签读写、编码修复、原子写、journal、封面 | m-core, m-db | §6 |
| m-sources | 数据源 trait、限流缓存、本地 nfo、插件宿主 | m-core | §8 / §22 |
| m-match | 匹配打分、专辑级对齐、准确率逻辑 | m-core, m-sources | §7 / §25 |
| m-sidecar | nfo / cover / lrc / .mt.json 导出 | m-core | §6.5 |
| m-api | DTO + ts-rs 类型生成（前后端唯一契约） | m-core | §3.1 |
| m-server | axum、SSE、静态资源、鉴权；容器形态 | m-core…m-sources, m-api | §30 |
| m-web | React 前端（11 屏设计稿） | m-api | §10 / design/ |
| m-app | Tauri 壳（窗口、托盘、更新） | m-web, m-server | §30.2 |
| m-tooling | mt-cli、mt-eval、CI 门禁 | m-core…m-sources | §14 / §25 |

## 构建顺序

```
m-core → m-db → (m-scan, m-tagger, m-sources, m-sidecar 可并行)
       → m-match → m-api → (m-server, m-web 可并行) → m-app
m-tooling（cli/eval/CI）与 m-server 并行推进
```

对应里程碑：M0–M1 覆盖 m-core + m-db + m-scan 骨架；M2 m-match；M3 m-tagger；M4 评审/编码；M5 侧车/自动化；M6 m-tooling 的 eval；M7 导入导出；M8 发布（§16）。

## 边界规则

- 依赖单方向，无环；若两个模块互相需要，合并为一个。
- 模块间契约只走 `mt-core` 与 `mt-api` 的类型（§3.1 依赖规则）。
- UI 相关能力全部归 `m-web`，后端不感知界面。