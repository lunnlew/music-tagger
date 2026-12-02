# 散点脚本 → 新 spec 断言去向表（Iter 7 删除依据）

> 原则：**先确认断言已进 spec，再删脚本**。本表在 Iter 7 执行删除时逐行核对。
> `web/scripts/` 原有 61 个 `.mjs`：保留 7（守卫+单测）、移到 `web/tools/` 4（测量工具）、删除 50。

## 保留（不动）

| 脚本 | 用途 | 挂载点 |
|---|---|---|
| `check-desktop-nav.mjs` | 禁止原生 `<a href>` / `location.href` 跳转 | `npm run build` |
| `check-color-scheme.mjs` | meta/CSS/JS 三处同步 dark mode | `npm run build` |
| `check-ime-enter.mjs` | IME 组合态 Enter 提交守卫 | `npm run build` |
| `check-i18n.mjs` | 三语无混排 | `npm run build` |
| `group-proposals.test.mjs` | 复核分组纯逻辑 | `npm test` |
| `accept-targets.test.mjs` | 接受目标纯逻辑 | `npm test` |

> `to-sorted.test.mjs` 已于 2026-12-02 删除（原 126 KB / 180 断言，全树 AST 扫描）。
> 它守的「`[...arr].sort()` 应改用 `toSorted()`」已改为 ESLint 规则
> `local/no-copy-then-sort`（`web/eslint.config.mjs`），挂在 `npm run lint`。
> 原因与迁移口径见 `docs/automation/testing.md` §2 / §7。

## 移到 `web/tools/`（测量工具，不是测试，不计入覆盖分母）

| 脚本 | 用途 |
|---|---|
| `bench-fps.mjs` | 5 万行滚动帧率（SC1 证据） |
| `design-compare.mjs` | 设计稿像素比对工具 |
| `sc10-pixel.mjs` | 21 屏像素偏离度量 |
| `cov-measure.mjs` | 覆盖率测量辅助 |

## 删除（断言去向）

| 脚本 | 断言并入 |
|---|---|
| `shell-regression.mjs` | `shell-nav.spec.ts`（OL-03） |
| `desktop-regression.mjs`、`sc1-routes-bench.mjs`、`sc10-routes.mjs`、`sc10-inline-routes.mjs`、`bad-responses.mjs` | `auth-routes.spec.ts`（OL-02） |
| `ci-smoke.mjs` | `auth-routes.spec.ts`（OL-01/05/06）+ `library-readonly.spec.ts`（OL-07）+ `covers.spec.ts`（OL-22） |
| `mobile-e2e.mjs`、`responsive-audit.mjs`、`tap-targets.mjs`、`mobile-appbar.mjs`、`mobile-offenders.mjs`、`t42-bottom.mjs`、`t42-sweep.mjs`、`probe-jobs-mobile.mjs`、`probe-title-overflow.mjs`、`probe-review-head.mjs` | `responsive.spec.ts`（OL-30） |
| `jobs-page-check.mjs`、`mb-busy-e2e.mjs`、`mb-busy-cancel.mjs` | `jobs-async.spec.ts`（OL-24） |
| `t71-lock-ui.mjs`、`fieldlock-ui.mjs`、`locks-drawer-ui.mjs` | `locks.spec.ts`（OL-11/25） |
| `batch-ui.mjs`、`nametag-ui.mjs`、`audit-origin-e2e.mjs`、`audit-origin-kinds.mjs` | `review-write.spec.ts`（OL-13/14/15） |
| `fill-embed-check.mjs`、`fill-ui-check.mjs`、`cov-ui-check.mjs`、`list-cover-check.mjs`、`no-cover-check.mjs` | `covers.spec.ts`（OL-22）+ `library-readonly.spec.ts`（OL-07） |
| `gaps-ui.mjs` | `forms-inputs.spec.ts`（OL-18） |
| `dg-ui-check.mjs`、`t46-ui.mjs`、`t46-level-ui.mjs`、`t47-ui.mjs`、`t47-notify-ui.mjs`、`update-card-check.mjs`、`watch-panel-ui.mjs` | `settings.spec.ts`（OL-27/28） |
| `alias-ui-check.mjs` | `settings.spec.ts`（OL-27） |
| `src-hover-ui.mjs` | `edit-fields.spec.ts`（OL-10） |
| `debug-auto.mjs`、`debug-badge.mjs`、`debug-over.mjs`、`debug-sources.mjs`、`dg-dbg.mjs`、`dg-dbg2.mjs`、`find-badge.mjs`、`fix-desktop-nav.mjs` | 一次性 probe/fixer，无用户可见断言，**直接删** |

## 删除前检查清单（Iter 7）

- [ ] 每个待删脚本的断言去向在对应 spec 中能指到具体 test title
- [ ] 删除后 `npm run test:coverage` 覆盖率不下降
- [ ] `grep -rn 'web/scripts/' docs spec tasks` 中的引用全部改指向新 spec ID 或 `web/tools/`
- [ ] 历史证据 JSON 保留（只改脚本路径指向，不删证据）
