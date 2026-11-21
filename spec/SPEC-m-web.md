# SPEC-m-web · 前端（21 屏）

Status: draft · 2026-11-21

## Objective

把 [design/](../design/) 的 21 屏设计稿做成 React + Vite（TypeScript）真页面，桌面 / 浏览器 / 手机三档响应式，与设计稿差异 <3%。

## Scope

- 包含：21 条路由；共享组件抽取；表格虚拟化（5 万行）；中文 IME（浏览器原生）；`compare_design` 逐屏验收；关键路径 E2E。
- 不包含：任何后端逻辑直连（只走 m-api）；引入设计稿之外的 UI 组件库。

## Depends on

m-api（数据）、m-server（托管）。

## Key decisions

| 决策 | 出处 |
|---|---|
| 路由表以 HANDOFF 为准：/login /library /track/:id /match /review /encoding /organize /history /jobs /import /import/map /export /locks /duplicates /trash /plugins/:id /settings /settings-automation /settings-sources /settings-library /onboarding | [HANDOFF](../design/handoff/HANDOFF.md) |
| 共享组件：Appbar / Brand / Btn / Panel / Shell / Statusbar / Link / HideMobile / Meta / SectionTitle / Actions / Kv / SideDivider；跨屏卡片：.al-card / .ru-item / .opt-row / .rv-card / .tl-item（min-height:54px）/ .panel-actions / .report-row / .enc-row | HANDOFF |
| 四个坑：列宽禁用行内 `style`；responsive.css 最后引入且覆盖放末尾；手机端动作进 `.panel-actions` 底栏；`.shell-settings` 不显示状态栏 | HANDOFF |
| 数据请求统一走 `web/src/api/`，组件不直接 fetch | SPEC-v1 Code Style |
| 桌面基准 1280，保持 1440/1024/390 响应式 | SPEC-v1 / design |

## Acceptance

- **逐屏**：21 屏 `compare_design` 差异 <3%；有理由的差异（真实数据、系统字体、行内状态）逐条说明。
- **表格**：5 万行滚动 ≥55fps；列宽、选中、行 hover 与设计稿一致；无行内 grid-template。
- **响应式**：390 / 820 / 1280 / 1440 四档检查通过（无截断、无重叠、底栏不压内容）。
- **E2E**：Playwright 关键路径——登录 → 接线 → 扫描 → 复核 → 应用 → 回退。
- **组件一致性**：同一组件多处使用渲染一致（不出现「各写一套」的样式漂移）。

## Designs

`design/*.html` 21 屏 + `design/handoff/shots/` 截图（只对照，数值以源码为准）。