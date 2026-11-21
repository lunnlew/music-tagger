# SPEC-m-api · 前后端契约

Status: draft · 2026-11-21

## Objective

唯一的通信契约：请求/响应 DTO、错误模型、分页与 SSE 事件，用 `ts-rs` 从 Rust 类型生成 TypeScript 类型，杜绝手写两套。

## Scope

- 包含：DTO 定义；REST 端点与 SSE 事件枚举；分页（≤500/页）；`POST /patches` 只接受 `ConfirmedPatch`（I10）。
- 不包含：任何业务实现（占位即过）；数据库类型泄漏。

## Depends on

m-core。

## Key decisions

| 决策 | 出处 |
|---|---|
| DTO 独立于领域对象，序列化版本化 | §3.1 |
| `ts-rs` 生成产物进仓库，CI 校验无 diff | §2.2 |
| 写操作没有「直接改字段」的接口 | §4 I10 |
| 进度与事件走 SSE，100ms 节流 | §3.3 |
| 分页上限 500，防大对象 IPC | §12 |

## Acceptance

- **一致性**：`cargo build` 后 `ts-rs` 生成物与仓库中的 `.ts` 完全一致（CI 步骤）。
- **契约测试**：所有端点有 mock 用例，错误码（0 成功 / 1 有失败 / 2 配置错 / 3 库离线）语义固定。
- **I10**：契约测试断言不存在绕过 `ConfirmedPatch` 的写路径。
- **分页**：超 500 请求被拒 400 或自动切片，二者择一并文档化。

## Designs

无（前端所有数据调用都走它）。