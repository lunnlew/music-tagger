> **已退役（2026-12-10）**：本文件是历史设计稿说明，**不再是实现基准**。
> 现真源：`docs/design/ui-system.md`（令牌/主题/状态层）、`docs/05-ui.md`（结构与交互）。
> 退役原因见 `docs/design/RETIRED.md`。

# 交接：design → React + Vite（TypeScript）

> 给写代码的模型看：照这份把设计稿做成真页面。设计稿就是源码——每屏一个 HTML，样式在 tokens.css 等样式表里。先读源文件，截图只用来对照，别凭截图猜数值。

## 做什么

- 设计目录：`<LOCAL_WORK>\music-tagger\design`（21 屏，web 1280×800）
- 做到：`<LOCAL_WORK>\music-tagger\web`（新建项目：`npm create vite@latest web -- --template react-ts`，在 `<LOCAL_WORK>\music-tagger` 里跑）
- 框架：React + Vite（TypeScript）
- 生成时间：2026-11-21 17:23（UTC+8）；已手动补全到 21 屏

> 说明：下表前 12 屏由 handoff 自动生成（带截图），后 9 屏为本文件手动补全（无截图，按「结构、类名、文案照 design/ 里的 HTML 搬」处理）。设计目录里所有 21 个 .html 都是设计稿源码，一律以它们为准。

## 屏幕和路由

| 屏 | 设计文件 | 建议路由 | 截图（handoff/shots/） | 跳到 |
| --- | --- | --- | --- | --- |
| 曲库 · 音橱 | library.html | `/library` | library-1.jpg、library-mobile.jpg | review、locks.html（见下方补充屏）、duplicates.html（见下方补充屏）、jobs、history、settings-automation、track.html（见下方补充屏） |
| 复核 · 音橱 | review.html | `/review` | review-1.jpg、review-mobile.jpg | library、jobs |
| 任务中心 · 音橱 | jobs.html | `/jobs` | jobs-1.jpg、jobs-mobile.jpg | library、review |
| 添加音乐库 · 音橱 | onboarding.html | `/onboarding` | onboarding-1.jpg、onboarding-mobile.jpg | library |
| 匹配 · 音橱 | match.html | `/match` | match-1.jpg、match-mobile.jpg | library、review |
| 编码修复 · 音橱 | encoding.html | `/encoding` | encoding-1.jpg、encoding-mobile.jpg | library、jobs |
| 整理归档 · 音橱 | organize.html | `/organize` | organize-1.jpg、organize-mobile.jpg | library、jobs |
| 历史版本 · 音橱 | history.html | `/history` | history-1.jpg、history-mobile.jpg | library、jobs |
| 自动化设置 · 音橱 | settings-automation.html | `/settings-automation` | settings-automation-1.jpg、settings-automation-2.jpg、settings-automation-mobile.jpg | library、settings-sources、settings-library |
| 数据源设置 · 音橱 | settings-sources.html | `/settings-sources` | settings-sources-1.jpg、settings-sources-2.jpg、settings-sources-mobile.jpg | library、plugin-detail.html（见下方补充屏）、settings-automation、settings-library |
| 库与根 · 音橱 | settings-library.html | `/settings-library` | settings-library-1.jpg、settings-library-2.jpg、settings-library-mobile.jpg | library、settings-automation、settings-sources、export.html（见下方补充屏）、import |
| 导入 · 音橱 | import.html | `/import` | import-1.jpg、import-mobile.jpg | library、import-map.html（见下方补充屏）、jobs |

### 补充屏（手动补全，无截图）

| 屏 | 设计文件 | 建议路由 | 跳到 |
| --- | --- | --- | --- |
| 登录 · 音橱 | login.html | `/login` | library |
| 单曲编辑 · 音橱 | track.html | `/track/:id` | library、history |
| CSV 列映射 · 音橱 | import-map.html | `/import/map` | import |
| 导出 · 音橱 | export.html | `/export` | settings-library、import |
| 锁管理 · 音橱 | locks.html | `/locks` | library |
| 重复文件 · 音橱 | duplicates.html | `/duplicates` | library、trash |
| 回收区 · 音橱 | trash.html | `/trash` | duplicates、settings-library |
| 插件详情 · 音橱 | plugin-detail.html | `/plugins/:id` | settings-sources |
| 通用设置 · 音橱 | settings-general.html | `/settings` | 其余设置页、login |

## 跨屏卡片组件（必须保持一致，别各写一套）

- **主数字卡** `.al-card / .al-head / .al-num / .al-bar / .al-legend`：match「对齐结果」、encoding「检测结果」、import「本次导入」
- **勾选规则清单** `.ru-item / .ru-ico / .ru-body`：encoding「安全规则」、organize「安全校验」
- **后果选项卡** `.opt-row / .opt-radio / .opt-body`（`.danger` 变体染红标题）：organize「冲突处理」、import「取值策略」、export「范围」
- **回退卡** `.rv-card / .rv-state / .rv-arrow`：history 右侧「回退到选中版本」
- **时间线** `.tl-item / .tl-dot / .tl-top / .tl-id / .tl-ts / .tl-meta`：history；行高由 `min-height:54px` + `line-height:20px` 钉死，**不要改成纯自动高度**（会出现行与行重叠）
- **移动端动作栏** `.mbar` + `.panel-actions`：review / jobs / organize —— 同一组动作在手机上从侧栏移到固定底栏；侧栏里的按钮组加 `.panel-actions`，`@media (max-width:900px)` 时隐藏，底栏 `bottom: 30px` 让出状态栏
- **预演报告行** `.report-row`（flex，路径允许换行，勿用省略号截断）
- **编码表** `.enc-row`（grid；≤900 变流式换行）

### 实现时容易踩的坑（设计稿已踩过）

1. **不要把 `grid-template-columns` 写进行内 `style`** —— 媒体查询压不过行内样式，窄窗口下中栏会被挤爆。列宽一律用类（`.shell` / `.shell-review` / `.shell-2col`）。
2. `responsive.css` 必须**最后**引入，且覆盖规则放在文件末尾（同级选择器后写的赢）。
3. 手机端 `.shell` 是 `display:block` + 固定高度，面板高度必须 `auto`；右栏在 ≤900 显示在主栏下方（保住关键操作），但动作按钮用 `.panel-actions` 收进底栏。
4. 设置类页面（`.shell-settings`）不显示全局状态栏。



`tokens.css` 里 40 个变量：颜色 19 个（`--bg`、`--surface`、`--text`、`--muted`、`--line`、`--primary*`、`--accent`、`--success/warning/danger`、5 个 `--tint-*`、玻璃 `--glass*` + `--blur`）、字体 3 个、字号 7 个（中文下限 12px）、圆角 4 个、阴影 3 个、动效 2 个。

- 把 tokens.css 原样放进项目的全局样式（如 `src/styles/tokens.css`）并在入口引入；组件样式里一律用 `var(--…)`，别写死色值、字号。
- 别的样式表：`app.css`、`responsive.css`、`screens.css`、`views.css`（公共样式，拆进对应组件或全局样式）

## 几屏共用的部分（做成组件）

- `.appbar`：12 屏都有（library、review、jobs、onboarding、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Appbar` 组件
- `.brand`：12 屏都有（library、review、jobs、onboarding、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Brand` 组件
- `.btn`：12 屏都有（library、review、jobs、onboarding、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Btn` 组件
- `.panel`：12 屏都有（library、review、jobs、onboarding、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Panel` 组件
- `.spacer`：12 屏都有（library、review、jobs、onboarding、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Spacer` 组件
- `.link`：11 屏都有（library、review、jobs、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Link` 组件
- `.shell`：11 屏都有（library、review、jobs、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Shell` 组件
- `.statusbar`：11 屏都有（library、review、jobs、match、encoding、organize、history、settings-automation、settings-sources、settings-library、import）→ `Statusbar` 组件
- `.hide-mobile`：8 屏都有（library、review、jobs、match、encoding、organize、history、import）→ `HideMobile` 组件
- `.meta`：8 屏都有（library、review、jobs、match、encoding、organize、history、import）→ `Meta` 组件
- `.section-title`：8 屏都有（library、review、jobs、match、encoding、organize、history、import）→ `SectionTitle` 组件
- `.actions`：7 屏都有（library、review、jobs、match、organize、history、import）→ `Actions` 组件
- `.kv`：6 屏都有（review、jobs、match、encoding、history、import）→ `Kv` 组件
- `.side-divider`：6 屏都有（library、match、encoding、organize、history、import）→ `SideDivider` 组件

## 交互和状态

- library.html：1 个输入控件（做成受控组件、加校验和出错状态）
- onboarding.html：2 个输入控件（做成受控组件、加校验和出错状态）
- settings-automation.html：3 个输入控件（做成受控组件、加校验和出错状态）
- settings-sources.html：2 个输入控件（做成受控组件、加校验和出错状态）
- 悬停 / 聚焦 / 按下的样式 15 处：照搬，别丢。

## 图片和字体

- 没有单独的图片、字体文件（图形都写在 HTML / SVG 里）。

## 做法和验收

1. 搭骨架：新建项目 `npm create vite@latest web -- --template react-ts`，装好依赖和 react-router-dom；把 tokens.css（和公共样式表）搬进去。
2. 一屏一个页面，路由照上面的表；先抽几屏共用的组件，再拼页面。
3. 结构、文案、数字、图标照设计稿的 HTML 搬；class 名可以改成项目的习惯，样式值（间距、字号、颜色、圆角、阴影）一律用设计变量。
4. 每做完一屏：把开发服务器跑起来，调 `compare_design`（screen 填设计文件名，url 填这一屏在开发服务器上的地址），照差异图把不一样的地方改掉，直到差异在 3% 以内，或者剩下的差别说得出理由（比如真实数据、系统字体）。
5. 全部做完：每屏再对一遍；告诉用户做了哪些页面、怎么跑起来（命令和地址）、还有哪里和设计稿不一样。

别做：改设计（配色、文案、布局）、加设计稿里没有的功能、引入新的 UI 组件库（项目已经在用的除外）。
