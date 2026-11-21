# SPEC-m-tooling · CLI / 评估 / CI

Status: draft · 2026-11-21

## Objective

无人值守与质量门禁：`mt-cli`（headless 刮削）、`mt-eval`（golden set 评估）、CI 三端矩阵。

## Scope

- 包含：mt-cli 的 scan/match/write/report 子命令；`--yes`、退出码、进程锁；mt-eval 的评估流水线与门禁；CI（matrix + clippy + cargo-tree 断言 + golden）；镜像构建。
- 不包含：业务实现本身。

## Depends on

m-core…m-sources（CLI）；m-sources、m-match（eval）。

## Key decisions

| 决策 | 出处 |
|---|---|
| 无 `--yes` 不允许 L1 以上自动写入 | §30.5 |
| 退出码：0 成功 / 1 有失败 / 2 配置错 / 3 库离线 | §30.5 |
| eval 用固定种子 + HTTP 夹具回放，确定性输出 | §25.4 |
| 门禁：precision −0.5% / album exact −1% 阻断；coverage −3% 需说明 | §25.5 |
| CI 断言 `cargo tree -i` 只允许一条 gpui 之外的无 UI 依赖链（无 gpui 依赖） | §3.1 |

## Acceptance

- **CLI**：`scan → match --level l1 --yes → report` 全链路在容器内跑通；无 `--yes` 时只出建议。
- **锁**：同一 `/config` 并发两个 CLI 只允许一个写者。
- **eval**：`golden-v1` 在无网络环境可完整回放；两次运行输出逐字节一致。
- **门禁**：故意把打分阈值改坏 0.01，CI 必须变红。
- **CI**：三端矩阵全绿；镜像构建成功并过 `healthcheck`。

## Designs

无（`jobs` 屏可展示 CLI 触发的任务）。