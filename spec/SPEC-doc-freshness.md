# Spec: doc-freshness — V1

## Objective

`ACCEPTANCE.md` 里多个「✔」是历史实测量在当前代码/数据上未复测，容易误导。
目标：让每条状态都能追溯到**当前代码 + 当前数据**的证据，并补上本轮 NAS 实测。

## Commands

```
powershell -File scripts/ctest.ps1 mt-server
cd web && npm run build
docker compose up -d    # SC8 复测（Docker 已恢复）
```

## Project Structure

- `docs/ACCEPTANCE.md` — 主表与「本轮实测」节
- `docs/known-gaps-scrape.md` — P1/P2 中已修/未修状态
- `tasks/evidence/` — 证据文件

## Code Style

表格里每个 ✔ 必须带**日期 + 样本规模 + 证据路径**：
```
| ✔ 2026-11-25 | 7 万首真实 NAS，索引阶段 57.5s（1231 首/s） | `tasks/evidence/nas-20261125.json` |
```
不确定就写「未复测」，不要写「历史实测 ✔」。

## Testing Strategy

文档变更不需要单测；但所有引用的数字必须能用证据文件复算。
审查方式：逐条打开证据文件核对数字。

## Boundaries

- Always: 标注未验证项；保留历史记录（不删旧证据）
- Ask first: 改验收标准本身（SC 定义）
- Never: 把「小库实测」写成「5 万首达标」；把失败写成通过

## Success Criteria

ACCEPTANCE 中每个 ✔ 都有当期证据；SC2 明确拆成「索引达标 / 入库未达标」；
SC8 用恢复后的 Docker 重跑；SC7 用 golden-set 的真实数字。

## Out of Scope (Deferred)

- SC9 托盘人工交互（需要人）
- SC10 逐像素对比（已废弃口径，保留说明）

## Open Questions

无。
