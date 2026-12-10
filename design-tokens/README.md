# 设计令牌流水线（tokens-pipeline）

把「配色 / 效果 / 圆角 / 动效」从手写 CSS 里抽出来，变成 **DTCG（W3C Design Tokens）JSON → 多端产物 + 对比度闸门**。
改了 JSON 重跑一条命令，CSS、TypeScript 类型、Tailwind 主题、扁平 JSON 一起更新；不达标直接构建失败。

```
tokens/
  config.json            主题清单与默认值（order 首位 = 默认主题，挂在 :root）
  effects.json           非颜色令牌：高度 / 圆角 / 动效 / 材质（各带光暗两套）
  themes/
    yuebai.json          月白 · 靛青（默认，锚点 靛青 #1661AB）
    xuanzhi.json         宣纸 · 赭石（锚点 赭石 #862617）
    primer.json          GitHub Primer 蓝（锚点 #0969DA）
build.mjs                构建器 + 对比度闸门
dist/                    产物，勿手改
  tokens.css             CSS 变量（:root / :root[data-theme=dark] / :root[data-skin=…]）
  legacy-bridge.css      旧 --var 名 → 新令牌的桥接层（迁移期用，之后删）
  tokens.ts              带字面量类型的 tokens 对象（themeId / mode / role 全部有联合类型）
  tailwind.tokens.css    Tailwind v4 @theme 片段
  tokens.dtcg.json       已解析的扁平 DTCG（给 Figma / 其他工具）
  contrast-report.json   对比度实测明细
```

## 命令

```bash
node build.mjs              # 生成全部产物；对比度不达标 → 退出码 1
node build.mjs --check-only # 只跑闸门，不写文件（适合挂 pre-commit）
```

挂进 `web/package.json`：

```json
"scripts": {
  "tokens": "node ../design-tokens/build.mjs",
  "prebuild": "npm run tokens"
}
```

## 三层结构（这是它能工程化的原因）

```
① 主题文件（语义角色）    color.primary → 具体值
② 构建器（解析 + 校验）    展平、生成、算对比度、失败即停
③ 产物（多端消费）        CSS 变量 / TS 类型 / Tailwind / DTCG
```

组件**只认第 ③ 层**，永远不写 `#`。这套结构的好处不是"好看"，是**加第五套主题时不用碰任何组件**。

## 加一套主题（3 步，不用改代码）

1. 复制 `tokens/themes/yuebai.json` → `tokens/themes/新id.json`，替换各角色的 `$value`；
2. 把 id 加进 `tokens/config.json` 的 `order`（放第一位就是默认主题）；
3. `node build.mjs`。闸门不通过说明有组合低于阈值，按报错压暗/提亮对应角色即可。

深色**必须单独写**，不要靠工具反色：同一色相在深底上要提亮并降饱和，公式化反色会变成另一个颜色。

## 对比度闸门

`build.mjs` 里 `PAIRS` 声明了必须满足的组合与阈值（正文/次要文字/按钮文字 4.5，主色与页面底 3.0 等）。
当前 3 套主题 × 2 模式 × 6 组 = **36 组，最低 4.88:1，全部通过**。

已知限制：带 alpha 的值（`rgb(… / 0.45)`）会跳过计算——它必须合成到实际背景上才有意义，静态阶段算不了，
建议在浏览器里用 `getComputedStyle` + canvas 采样补一条 e2e。

## 迁移路径（从现在的 101 个手写变量切过来）

1. 引入 `tokens.css` + `legacy-bridge.css`，把 `main.tsx` 里的 `tokens.css` 引用替换掉；
2. 此时界面不变（桥接把旧名映射到新令牌），跑一遍回归；
3. 逐页把 `var(--bg)` 之类改成 `var(--color-bg)`，改完一页删一页的桥接条目；
4. 全部改完后删 `legacy-bridge.css`，并把 `src/styles/tokens.css` 里的颜色块删掉（只留字号/间距）。

> 注意：桥接层的选择器必须带 `:root` 前缀（`:root[data-theme="dark"]`），
> 否则旧文件的深色块特异性更高会盖住桥接——这一条已经踩过。

## 为什么不用 Style Dictionary

本仓库前端零框架依赖、构建链只有 vite，为一个转译引入 200+ 包不划算。
这里输入输出严格按 DTCG 组织，若要换 SD：**只替换 `emit*` 四个函数，JSON 不用改**。

## 边界

- 生成文件不要手改，改 `tokens/*.json`；`build.mjs` 会整体覆盖 `dist/`。
- 效果令牌同样分光暗两套：深底上投影几乎不可见，应改「表面提亮一档」而不是加大阴影。
- 屏幕色 ≠ 印刷色。色卡里的 CMYK 仅作参考，实际印刷前要打样。
- 对比度是「该色配该背景」的计算结果，换背景必须重算，不能当通用常数。
