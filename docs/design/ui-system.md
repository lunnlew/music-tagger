# 界面系统（设计真源）

> 更新：2026-12-10。**本文是界面设计的唯一真源**，取代 `design/*.html` 那套 21 屏设计稿。
> 像素级设计稿已退役（见 `docs/design/RETIRED.md`），现在是**令牌 + 状态层 + 实测尺寸**驱动。

---

## 一、为什么改成令牌驱动

早期做法是「设计稿逐屏比像素」，实际结果：新功能（库缺口页、字段级锁、文件监听、文件名解析）
会长出设计稿里没有的东西，逐像素对齐等于要求把功能藏起来。实测平均偏离 6.1%，最高 9.1%。

现在改成三层，改色/换皮只动第一层：

```
design-tokens/tokens/*.json     ① 令牌源（DTCG，W3C 标准格式）
        ↓  node design-tokens/build.mjs
web/src/styles/tokens.generated.css   ② 产物（CSS 变量 + 语义别名，自动生成）
web/src/styles/design-system.css      ③ 状态层（选中/悬停/按下/聚焦，全站一套）
web/src/styles/visual-polish.css      ③ 视觉打磨（封面、三段底色、字重）
```

**`web/src/styles/tokens.css` 只剩字号阶梯、间距、外壳尺寸**（127 行），不再有任何色值。
组件里出现 `#` 开头的硬编码色值即为缺陷。

## 二、主题

6 套 × 白天/夜间 = 12 组，切换只改一个属性：

```js
document.documentElement.dataset.skin = "yuebai"; // yuebai | xuanzhi | primer | yanzhi | zhuqing | material
document.documentElement.dataset.theme = "dark";  // light | dark（另有 system，跟随系统）
```

| id | 名称 | 主色（浅 / 深） | 适用 |
|---|---|---|---|
| `yuebai` | 月白 · 靛青 | `#1661AB` / `#6FA6DC` | 默认。低饱和青 + 墨底，信息优先 |
| `xuanzhi` | 宣纸 · 赭石 | `#862617` / `#DE8A7C` | 暖纸底 + 矿物红，辨识度最高 |
| `primer` | Primer 蓝 | `#0969DA` / `#6EA8ED` | 最中性，久看不腻 |
| `yanzhi` | 胭脂 | `#9D2933` / `#B84A52` | 强调复核场景 |
| `zhuqing` | 竹青 | `#5E7A4E` / `#7C9A68` | 自然感最强，最不刺激 |
| `material` | Material 3 | `#6750A4` / `#B79CE8` | 层级最丰富（同色容器） |

**夜间不是反色**：同一色相重新派生（提亮 + 降饱和），表面用「主色掺入」阶梯
（surface 10% / raised 14% / surface-2 18% / surface-3 22%），因为深底上投影不可见。

## 三、状态层（唯一的「选中」语言）

| 令牌 | 浅色 | 深色 | 用在哪 |
|---|---|---|---|
| `--state-hover` | primary 7% | primary 10% | 表格行、列表项悬停 |
| `--state-selected` | primary 14% | primary 20% | 导航选中、表格选中行 |
| `--state-pressed` | primary 22% | primary 28% | 按下 |
| `--state-neutral-hover` | text 6% | text 8% | 页签、图标按钮 |
| `--bar-w` / `--bar-inset` | 2px / 9px | 同左 | 选中竖条（伪元素，上下内缩，避免与圆角冲突） |

**约束**：页签选中只用「surface-2 底 + 1px 线」，主色只给数字——否则左栏选中与页签选中会互相抢注意力。

## 四、布局尺寸（实测）

| 项 | 值 | 说明 |
|---|---|---|
| 基准视口 | 1280×800（桌面）/ 1440×900（评审）/ 390×844（移动） | |
| 左栏 | `--nav-w: 224px`，最小宽度下折叠为 `--rail-w: 64px` 图标条 | |
| 右详情 | `--drawer-w: 360px` | 可拖拽 |
| 顶栏 / 工具条 / 状态栏 | 52 / 44 / 34px | |
| 表格行高 | `--row-h: 38px`，视觉打磨层实际生效 42px（`visual-polish.css`） | 虚拟滚动要求定高 |
| 间距 | 4 / 8 / 12 / 16 / 24 / 32 / 48 / 64 | 4px 网格 |
| 圆角 | `--radius-sm 8` / `md 12` / `lg 16` / `full 999` | |

## 五、字号与字重

阶梯：`12 / 13 / 15 / 18 / 22 / 28 / 34 / 44`（`--text-xs` … `--text-4xl`）。
**12px 是下限**，构建守卫 `check-font-floor` 会拦住 9/10/10.5/11。

| 位置 | 字号 / 字重 |
|---|---|
| 表格标题 | 13px / 500 |
| 艺术家、专辑 | 12.5px / 400（`--color-text-muted`） |
| 表头 | 12px / 600，字距 .03em |
| 详情标题 | 16px / 600 |
| 分组标题（左栏） | 12px / 600，字距 .06em，`--color-text-muted` |

数字一律 `font-variant-numeric: tabular-nums`（时长、计数、百分比）。

## 六、组件规则（要点）

- **徽标**：常态只留状态点 + 中性文字；「待复核 / 写入失败」才用实底或描边。一屏几十个绿胶囊等于没有状态。
- **按钮**：主按钮浅色实心、深色改为品牌淡底 + 细边（实心在暗底会变荧光点）；次按钮默认无边界，hover 才出现。
- **卡片**：只在真正分家的地方画线；详情面板内不再框套框。深色用「上边缘 0.07 白高光」代替投影。
- **封面占位**：主色渐变 + 白字，不用灰色字母块。

## 七、自检（改任何界面都要过）

1. `node design-tokens/build.mjs --check-only`：**72 组**对比度（6 主题 × 2 模式 × 6 组合）全部 ≥ 阈值；
2. `cd web && npm run build`：字号下限、color-scheme 同步、i18n、路由四条守卫全绿；
3. 未定义变量审计为 0（脚本见本次重构记录）；
4. 六套主题 × 昼夜各看一遍：首屏不闪、主色之上的字、禁用态、弹窗遮罩、表格四态、有/无封面、390px 窄屏；
5. 桌面端按要求覆盖安装后从界面走一遍（`docs/verification/installed-app-e2e-nas.md`）。

## 八、怎么改

- **改一个颜色**：改 `design-tokens/tokens/themes/<id>.json` 对应角色的 `$value` → 重新构建。**不要改生成的 CSS**。
- **加一套主题**：复制一个主题 JSON，改 id 与色值，加进 `tokens/config.json` 的 `order`，重新构建。
- **改状态表达**：只改 `design-system.css`，全站同时生效；不要在某页单独写高亮。

## 九、已知未完成

- 浅色下封面渐变偏淡（主色 42% 混在浅底被冲淡），应提到 55–60%；
- `design-system.css` 与 `visual-polish.css` 仍是两个文件，可并入 `components.css`；
- 手机宽度（≤640）与 Tauri 真实窗口（WebView2 字体渲染）未在本次评审中验收。
