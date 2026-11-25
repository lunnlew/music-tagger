# Spec: progress-phase — V1

## Objective

扫描任务的 `progress/total` 先从 `0/0` 跳到 `113299/0`（遍历数），
再跳回 `320/70772`（入库数）——**进度条倒退**，用户无法判断卡住还是正常。
目标是让前端明确区分两个阶段。

## Commands

```
cd web && npm run build
python research/ego/nas_watch.py   # 观察进度连续性
```

## Project Structure

- `crates/mt-server/src/lib.rs` — `/api/jobs` 返回体
- `web/src/api/client.ts` — Job DTO 类型
- `web/src/features/settings/JobDrawer.tsx` — 任务中心渲染（如路径不同以实际为准）

## Code Style

新增字段 `phase: "walk" | "ingest" | null`，与 `progress/total` 一起写：
```
walk:   progress=已发现文件数, total=0
ingest: progress=已入库音频数, total=音频总数
```
前端文案：`正在遍历目录（N 个文件）` / `正在入库（N / M 首）`，不显示倒退的百分比。

## Testing Strategy

- 后端单测：两阶段各自 progress 单调不减
- 前端构建通过；浏览器实测一次扫描，截图确认文案切换

## Boundaries

- Always: 不改变任务进度数值的既有语义（total=0 仍有约定）
- Ask first: 改 `/api/jobs` 响应结构（本 spec 已授权新增字段）
- Never: 让进度条回退时显示负增长百分比

## Success Criteria

扫描全过程进度文案无倒退；新增字段在接口与类型中一致；构建与实测通过。

## Out of Scope (Deferred)

- 刮削/指纹阶段细分
- 进度条动画优化

## Open Questions

无。
