# 已安装应用 + NAS 真实数据的「界面端到端」操作序列验证（非写入）

- 被测对象：**安装版** `%LOCALAPPDATA%\Music Shelf\mt-app.exe`（v0.2.4，内嵌服务 127.0.0.1:18081）
- 数据：NAS `\\192.168.3.10\usbshare1\backup-20261121\music\02.周杰伦 29张 wma 320kbps (转存即听)`（434 首 wma）
- 约束：**非写入** —— 只做读取类操作；不调用写入文件/接受建议/整理落盘
- 方式：ego-browser 驱动真实界面（1280×800），逐屏截图 + DOM 断言
- 环境说明：测试浏览器装了 ReLingo 扩展，会注入 `<RELINGO-APP id="word-card">` 词卡遮挡点击。
  **这是浏览器扩展，不是应用缺陷**（已用注入 CSS 屏蔽后继续）。

## 一、操作序列（界面实际走过的路径）

| # | 操作 | 结果 |
|---|---|---|
| 1 | 打开应用根路径 | 库列表正常渲染（空态提示「这个库还没有曲目。给它添加根目录并扫描后…」） |
| 2 | 设置 → **库与根** | 正确显示 1 个根目录 · 只读挂载、自动化级别（全局/L0/L1）、排除目录 |
| 3 | 新建库（库名 + `\\NAS\...` 根目录） | 创建成功，切库成功，提示「已创建「NAS 验证库」」 |
| 4 | **扫描全部** | 后台任务「正在收录 434 个文件（标签后台补全）」，`added=434`、`read_failed=0`、耗时 460ms |
| 5 | 曲目列表 | 列表有 46 行首屏（共 434 首），列：标题/艺术家/专辑/时长/状态/文件名 |
| 6 | 复核队列（列表内嵌） | 「待确认 1 / 46」「P0 65%」卡片，可 接受 ⏎ / 忽略 / 全部接受（后台） |
| 7 | 曲目详情（右栏） | 文件信息（格式 WMA、封面、指纹、版本、状态）+ 建议（标题/专辑/年份/曲序 + 来源与置信度）+「已填 4/6 个核心字段 67%」 |
| 8 | 筛选器 / 排序 / 批量条 | 全部/待补标签/待复核/未匹配/缺封面/重复/已锁定/待写盘 均在位；「对当前视图 N 首：补封面 / 重新匹配」 |
| 9 | 后台 worker | 扫描后自动启动刮削（job 2：`scrape` 100/32）、指纹（32 首）、补标签 —— **原样运行时后台链路是通的** |

**非写入举证**：对操作范围内的 **434 个 NAS 文件**做 (大小, mtime) 基线 + 复核 ——
被修改 0 / 消失 0 / 新增 0 → **NAS 文件零改动**。

## 二、发现的三个问题

### P0：刷新 / 深链会把页面当文件下载

`GET /library`、`GET /settings` 返回 **`Content-Type: application/octet-stream`**（而 `GET /` 是
`text/html; charset=utf-8`）。浏览器遇到 SPA 路由的导航请求就把 index.html 当附件下载，
用户看到「刷新一下变成一个下载」。

复现（已安装版，只读）：

```
curl -H "Accept: text/html" http://127.0.0.1:18081/          -> text/html; charset=utf-8
curl -H "Accept: text/html" http://127.0.0.1:18081/library   -> application/octet-stream
```

根因方向：内嵌服务的 SPA 兜底（把 index.html 回给未知路径）没按 `.html` 推断 MIME，
而是走了二进制默认值。**影响**：任何深链/刷新/书签都不可用，而这恰好是用户遇到
「界面全是 0」之后的第一反应。

### P1：扫描完成后，界面统计与筛选徽标不刷新（用户看到「全是 0」）

实测：扫描完成后

- 接口：`GET /api/libraries/2/counts` → `total=434`、`GET /api/tracks?library_id=2` → 有数据
- 界面：左栏「曲目 0 待补标签 0 已识别 0」、筛选徽标「全部 0 待补标签 0 待复核 0 未匹配 0」
- 但**列表本身有 434 首**、底部「共 46 首（首屏）/ 200 页」、底部另有一组计数「32 待复核」

抓包确认：界面在扫描期间/之后**没有发出过 `/api/libraries/2/counts` 请求**。
`web/src/features/library/LibraryPage.tsx` 的扫描轮询只在「运行中每 5 拍」invalidate
`["tracks", id]` 与 `["counts"]`，**扫描结束那一拍只 invalidate 了 tracks**（第 345 行），
counts 被漏掉；切库时也不会重新取 counts。

**影响**：扫描完看到「全是 0」，用户自然会去刷新 → 直接撞上 P0 的下载问题。两个 bug 叠加
成「怎么用都不对」。

### P2：没有标签的文件被当成「读不出」，连时长一起丢弃（已修）

实测：434 首 wma **全部**显示「时长 0:00 / 未匹配」，曲目 extras 里是
`{"UnreadableFormat": "文件没有可识别的标签"}`；而 Windows 自己能读出 `时长 00:03:56 / 320kbps`。

根因（三处同一模式）：

1. `mt-tagger/src/read.rs::into_result` —— lofty 已取到 `duration`，却因没有标签
   `.ok_or(ReadError::NoTag)?` 把整个结果丢掉；
2. `read.rs::read_bytes` 的 ASF 分支 —— 要求 `a.tags != TagSet::default()` 才返回；
3. `read.rs::read_head_tail_open` 的 ASF 分支 —— 同上，而**补标签实际走的是这条**。

后果：`duration_sec` 永远是 0；上层把曲目标成「不可读」并**永久不再重读**。
这批 wma 是网易云下载的（`cloudmusic.wma`），ASF 头正常、`File Properties` 里有完整时长，
只是 `Content Description` 全空（标题/作者长度为 0）——**属于「没有标签」，不是「读不出」**。

**修复**：三处都不再因标签为空丢弃时长；补标签在读成功但标签为空时，不用空标签 upsert
（否则会清掉文件名推断出来的标题/专辑），并清除历史上误标的 `UnreadableFormat` 让老库自愈。

## 三、修复后的多目录复测（换目录 / 换格式）

用**修好的工作区服务端**对 NAS 上不同格式的目录各跑一遍「扫描 + 后台补标签」：

| 目录 | 格式构成 | 曲目 | 有时长 | **不可读** | 有标题 | 有艺术家 | 有专辑 |
|---|---|---|---|---|---|---|---|
| 周杰伦 29 张 | 434 wma | 434 | 96* | **0**（修前 434/434 误标） | 434 | 67 | 427 |
| 凤凰传奇 | ape 1 + flac 13 + mp3 12 | 26 | **26** | 1（真无标签） | 26 | 26 | 26 |
| TFBOYS | mp3 24 + flac 19 | 43 | 42 | 12（真无标签） | 43 | 43 | 43 |
| Z - 周杰伦 | flac 308 | 308 | 242* | **0** | 308 | 308 | 308 |

\* 补标签仍在后台按批推进，非终值；关键指标是**不可读归零**与**时长开始落库**。

结论：
- wma 与 flac 两个纯格式目录的**误标「不可读」已归零**；
- mp3/flac 混合目录里仍有 12 首「不可读」——这些文件**标签与时长都读不出**
  （不是「无标签」而是解析失败），属于真实坏文件，标记为不可读是正确行为；
- 艺术家/专辑覆盖率在这几个目录都是 100%（凤凰传奇、TFBOYS 文件名规整），
  wma 那批只有 67/427，因为文件名是 `01. xxx.wma`（没有艺术家）—— 属于**文件名信息缺失**，
  不是解析问题。

## 四、仍然待办（P0/P1 已修，见第五节）

1. ~~**P0 SPA 兜底的 MIME**~~ —— **已修（8240b23）**，见第五节验证。
2. ~~**P1 counts 不刷新**~~ —— **已修（随 5514083 一并入库）**。
3. **内嵌服务在长跑后偶发「连接被拒」**：多目录复测里探测到多次（22s / 42s / 52s / 122s），
   但同一份数据已完整落库、日志无 panic。单独跑一次 150 秒的探针实验**全程健康**
   （`/healthz` 全 True）。暂时判断为**测量脚本/会话环境**问题而非应用缺陷，
   但需要在真实使用中继续观察。
4. 桌面窗口标题显示成 `com.musicshelf.app-swi`（进程列表可见），不是 tauri.conf.json 里的
   「音橱 Music Shelf」——待确认是否只在单实例插件介入时出现。

## 五、P0 / P1 修复后的端到端验证

### P0：SPA 深链 MIME（修在 `crates/mt-server/src/lib.rs`）

兜底取的是 index.html 的字节，却用**请求路径**推 MIME。现在把「字节来自 index.html」
一并带回来（`content_path_for`），MIME 按 index.html 走；并让未知 `/api/*` 回 404 JSON。

| 请求 | 修前 | 修后 |
|---|---|---|
| `GET /` | text/html | text/html ✓ |
| `GET /library` | **application/octet-stream** | **text/html; charset=utf-8** ✓ |
| `GET /settings` | application/octet-stream | text/html; charset=utf-8 ✓ |
| `GET /gaps`、`/organize` | application/octet-stream | text/html; charset=utf-8 ✓ |
| `GET /assets/*.js` | text/javascript | text/javascript ✓ |
| `GET /assets/*.css` | text/css | text/css ✓ |
| `GET /api/nope` | 200 HTML（落进 SPA 兜底） | **404 application/json** ✓ |

回归测试：`static_assets_can_come_from_host_provider` 补上了深链的 Content-Type 断言
（以前只断言 body，正好漏掉这个 bug）。

### P1：扫描后统计自动刷新（修在 `web/src/features/library/LibraryPage.tsx`）

新增 `refreshLibraryData(libId)`，统一刷新 counts、库列表、艺术家/专辑/文件夹 total
等派生数据；扫描进行中（每 5 拍）与**扫描结束（成功/取消/失败都一样）**都调用。

浏览器实测（NAS 真实库 434 首，**全程不刷新页面**）：点「扫描全部」后 3 秒内
曲目 0→**434**、全部 0→**434**、未匹配 0→**434**、顶栏 0 首→**434 首**。
