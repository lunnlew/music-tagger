# 实现计划 · 界面重设计 V1

> 规格：`spec/SPEC-ui-redesign-v1.md`（D1~D6 决策）
> 设计稿：`design/redesign/` 10 屏（体检全绿，2 条已知误判）
> 状态：2026-11-26 · Phase 2 输出

## 目标

把 `web/src` 从「Appbar 下拉导航 + 每页自建左栏」改成设计稿的
**统一外壳**：顶栏 6 元素 + 常驻左栏（阶段流水线）+ 中间列表主体 + 右抽屉。

## 现状与差距

| 现状 | 目标 | 影响面 |
|---|---|---|
| `WorkbenchNav`：顶栏下拉里塞 16 个页面（4 组） | 左栏常驻：4 个阶段 + 8 个页面 | 删 WorkbenchNav，改写 Appbar |
| 每页自建左栏（LibraryPage 的 Sidebar 含智能列表） | 左栏统一；智能列表变**视图 tabs**（表格上方） | LibraryPage 拆解 |
| 顶栏 10 个元素（logo/下拉/库切换/搜索/4 按钮/齿轮/铃铛） | 6 个元素 | Appbar 重写 |
| `--primary #CC4520` 与 `--danger #B3261E` 色相差 10° | danger 改 `#C2410C`，拉开 90+° | tokens.css |
| 页面各写各的外壳（AppLayout 只管顶栏+状态栏） | 统一 `AppShell`（顶栏+左栏+主区+抽屉+底栏） | 新组件 |
| 中文界面：en 词典 958 条 / zh-Hans 空 / 硬编码中文 1912 处 | 中文默认，zh-Hans 补全，零混排 | i18n |

## 关键决策

1. **不做后端改动**。左栏阶段数据来自现有 `countsApi.get()` + `jobsApi.list()`；
   「写入文件」阶段只是**入口**（跳转到整理/写入计划），不新建写盘 API。
2. **新外壳一次性替换旧外壳**（`AppLayout` → `AppShell`），不做双轨并行 ——
   双轨会让「实现了吗」这件事永远说不清。
3. **样式**：设计稿的 `tokens.css` + `app.css` 直接搬进 `web/src/styles/`，
   旧 `app.css/screens.css/views.css` 的对应规则**删除**（不是并存）。
   保留 `scrollbar.css`、`fix-mobile.css`、`responsive.css`（响应式还没做，V2）。
4. **i18n 分两步**：先让**中文**达到 100%（默认语言 + zh-Hans 词典补全 + 硬编码
   收进 `t()`），英文词典在 V1 只做「不出现中文」这一条底线。
5. **页面分批**：先骨架 + 三个核心屏（library/review/write），跑通看效果，
   再铺其余 7 屏。

## 实施顺序（依赖单向，无环）

```
S1 设计变量与外壳样式   tokens.css + app.css（无依赖）
   ↓
S2 AppShell + 左栏 + 顶栏 + 路由骨架   （依赖 S1）
   ↓
S3 曲库页（待办条 + 视图 tabs + 操作行 + 抽屉）  （依赖 S2）
   ↓
S4 复核页（三列对照）      write 页（预览表）      （依赖 S2）
   ↓
S5 onboarding / jobs / track      （依赖 S2）
   ↓
S6 import / organize / trash / history   （依赖 S2）
   ↓
S7 i18n 收口（zh-Hans 补全 + 默认中文 + 硬编码清理）  （依赖 S3~S6）
   ↓
S8 验收（compare_design + CDP 点击 + 桌面回归）
```

S4/S5/S6 之间无依赖，可并行。

## 风险与对策

| 风险 | 迹象 | 对策 |
|---|---|---|
| 旧样式残留（新旧 class 撞名） | 页面局部样式诡异 | 每屏做完立刻截图比对，不留到最后 |
| 抽屉遮住表格右侧 | 表格最后列被盖 | 列表容器 `padding-right` 让位，不用遮挡 |
| 7 万行表格在窄主区卡顿 | 滚动掉帧 | 表格保持虚拟化（现状已有），抽屉折叠后主区恢复 |
| i18n 改动面太大（1912 处） | 改不完/漏 | 只保证「中文模式零英文、英文模式零中文」；逐屏验收，不一次全改 |
| 后端接口不够用（阶段状态） | 左栏数字对不上 | 现有 countsApi + jobsApi 足够；不够就先用近似值，标 TODO |

## 验证检查点

- **S1 后**：`npm run build` 通过；新 tokens 生效（主色变蓝、danger 变橙红）
- **S2 后**：任一页打开，左栏在、顶栏 6 元素、无旧 WorkbenchNav 下拉
- **S3~S6 每屏后**：`check_design`（截图比对）+ CDP 逐链接点击
- **S7 后**：中文模式 8 屏截图零英文；英文模式零中文
- **S8 后**：`npm run build` + `cargo test -p mt-server` + 桌面回归脚本

## Out of Scope（V2）

- 响应式（窄屏/移动端）——设计稿只做了 1280 桌面
- 深色主题重做（现有深色保留，保证不破）
- 音频播放（产品定位永久排除）
