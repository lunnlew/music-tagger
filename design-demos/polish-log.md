# UI 重设计打磨日志（方向 A「工作站」· 双主题）

- 日期：2026-11-26
- 原型：`design-demos/方向A-工作站.html`（用户选定）
- 走查环境：`mt-server.exe` + `web/dist`，playwright 截图（1440×900）
- 数据：`research/ego/ui-walkthrough-music/`（7 首真实音频：MDN webaudio 样本 3 + fixtures 4），经 API 建库 `walkthrough` 并扫描入库

## 打磨轮次（初稿 → 交付）

| 轮 | 发现 | 修复 |
|---|---|---|
| 1 | 任务条 emoji 图标（⚡🖐🏷🔔）；表格底部空白 | 全部换成字符符号；表格行补到 24 |
| 2（用户反馈） | 「处理流程」占常驻导航块，不可操作、显杂乱 | 从侧栏删除该块（StageRail.tsx 结构性删除）；进度归任务条、待复核数归视图 tabs、库计数归头卡；C 方向的流程带收成一行状态条 |
| 3（实现） | 换肤后表格上方 362px 空白 | `.shell-main` 是 4 行 grid 但有 6 个子元素，thead 吃掉 1fr 行 → 改 flex 列布局，表格自动占满剩余 |
| 4（实现） | 未选中视图 chip 显示浏览器默认 button 灰底 | `.vtab` 补 `background: transparent` |
| 5（实现） | 详情面板无封面时空白；diff 为「旧→新」单行 | 双层封面容器（字母占位垫底 + 图片覆盖）；diff 改三列（字段\|当前值\|建议值\|✓），冲突行琥珀色 |
| 6（实现） | hero 块「1 首还没有标签」34px 大字占位 | 收敛为 20px 行内状态行 |

## 重写清单（不保留老样式代码）

- `styles/tokens.css` — 全量重写：162 个语义变量名保留（组件 API 兼容）、值全部换成方向 A 语言；深色原生 + 浅色重调；`--glass/--blur/--glow-*` 给平面值让旧玻璃规则自然失效；`--row-h: 44px → 30px`；新增 `--busy`
- 9 个 CSS 文件的 `backdrop-filter` 规则全部删除（170KB → 135KB）
- `app.css` — body 光斑背景删除；顶栏 `.appbar` 重写（44px 平面）
- `shell.css` — `.shell-main` grid→flex；左栏（libcard/rail-item）重写为 30px 小圆角项；`.stage/.rail-title`（处理流程样式）删除；badge 胶囊→小圆角；`.vtab` 下划线 tab→chip；详情面板分段 tabs + 三列 diff + tag chips 追加
- `StageRail.tsx` — 处理流程四步删除（结构性）；导航项带计数
- `Topbar.tsx` — 品牌回归顶栏（Brand 组件）
- `theme.ts` — 默认主题 light → **dark**（方向 A 深色优先）
- `TrackTable.tsx` — 行高 34 → 30
- `DetailPanel.tsx` — diff 三列 + 冲突标记 + 标签 chips + 封面占位块

## 走查结论（截图见 `research/ego/ui-recon/`）

- 深色库页：状态即颜色、30px 行、chip 视图、分段详情 ✓
- 浅色库页：白底重调档，对比度达标 ✓
- 任务页 / 设置页：深色协调，设置内含主题三档切换（浅/深/跟随）✓
- i18n 守卫：补 1 条英文词典缺项（DetailPanel 提示文案，并行会话引入）

## 已知边界（如实记录）

- NAS 真实 7 万首库不可达，走查用 7 首真实音频；表格大数据量下的滚动密度待 NAS 恢复后复测（同 T91）
- 候选打分条（原型中的 score bars）未实现——现有后端仅返回单候选分数，多候选打分构成是功能缺口不是样式缺口
- `web/src/styles/page-review.css`（未跟踪）来自并行会话，未纳入本次重写范围
