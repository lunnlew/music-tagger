# 这些设计稿已退役（2026-11-24）

> 设计稿本身只在开发机本地（.gitignore 里有 /design/），不进仓库；
> 这份说明进仓库，是为了记住「为什么不再比像素」。

`design/*.html` 是项目早期的 21 屏设计稿，**不再是实现基准**。

## 为什么退役

产品在实现过程中长出了设计稿里没有的东西：曲库缺口页、字段级锁与锁抽屉、
文件监听面板、批量文本动作、文件名解析入口……侧栏、顶栏、详情面板也跟着变了。
继续要求「与设计稿逐像素一致」等于要求把新功能藏起来。

实测偏离（1440×900，阈值 24/通道，脚本 `web/scripts/sc10-pixel.mjs`）：

| 屏 | 差异 | 屏 | 差异 |
|---|---|---|---|
| export | 2.7% | settings-sources | 5.2% |
| trash | 2.6% | import-map | 5.3% |
| history | 3.7% | settings-automation | 6.3% |
| login | 3.7% | import | 6.1% |
| settings-library | 3.9% | locks | 6.8% |
| encoding | 4.7% | onboarding | 7.4% |
| match | 4.8% | plugin-detail | 7.6% |
| settings-general | 5.1% | duplicates | 7.6% |
| organize | 7.8% | jobs | 8.4% |
| track | 8.6% | library | 9.1% |
| review | 10% | 平均 | **6.1%** |

## 现在用什么验收

见 `docs/ACCEPTANCE.md` 的 SC10：**路由可达 + 无控制台错误 + 无布局硬伤**，
不再比像素。设计稿留在这里作历史参考（配色、间距的来处），改之前先想清楚
会不会把新功能做回去。

## 三个「设计稿有、实现里没有独立页面」的功能

`review.html` / `locks.html` / `duplicates.html` 对应的复核、锁管理、重复文件，
实现时做成了**曲库内的原地筛选**（侧栏「智能列表」）与锁抽屉，没有独立页面。
之前这三条路由落到占位页，任务中心、回收区、匹配页里指向它们的链接是死路；
现在改成重定向到 `/library?smart=suggested|locked|duplicate`。
