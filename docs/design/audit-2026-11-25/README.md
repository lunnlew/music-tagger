# 界面现状截图（2026-11-25）

真实数据：NAS 曲库 70,735 首曲目。桌面基准 1280×800。
用 
ode target/audit-shots.mjs 生成（脚本在本地 target/，不入库）。

| 文件 | 页面 | 暴露的问题 |
|---|---|---|
| library.png | 曲库 | 70,415 行全 \—\ 的空表；主操作错位（橙色=写入，该做=匹配）；筛选 chip 被裁切；副标题泄漏 \rom /api/tracks\ |
| jobs.png | 任务中心 | \32/32 100%\ + 「没有结果统计」；中英混排（Scraping/Completed vs 任务信息/进度） |
| settings.png | 设置 | 全英文界面（用户是中文用户）；左栏「调优」是中文，其余英文 |
| settings-library.png | 库与根目录 | 库卡片挤成 4 行标题；中英混排（策略/根目录 vs Automation level/Excluded folders） |
| import.png | 导入 | 英文步骤条；右侧「Notes」面板空着占 1/3 屏；状态栏泄漏 \eal CSV parsing\ |
| export.png | 导出 | 同上 |
| organize.png | 整理归档 | 一进页就要三选一（危险决策前置）；红色 Move 按钮 |
| trash.png | 回收区 | 空状态无教学；状态栏泄漏 \From /api/trash\ |

评审结论见 \spec/SPEC-ui-redesign-v1.md\。
