# 出包与覆盖安装记录（2027-01-02 第三轮 · c4a70fde）

- 构建源码：main `c4a70fde`（`fix(server,web): 修复只读界面验证缺陷（整理预演锁、任务状态、首用空态、404、匹配错误） (#1133)`，含此前的 #1131），分支 `lunnlew/build-install3`（从 `origin/main` 新建，未复用已合并的旧提交），worktree 干净（仅新增本文档）。
- 与前两轮的关系：第一轮 `docs/verification/install-build-2027-01-02.md`（`7fd18d56`）、第二轮 `docs/verification/install-build-2027-01-02-r2.md`（`a22d0a85`）；本轮增量重编，复用 `CARGO_TARGET_DIR=F:\mt` 的 release 缓存。版本号仍为 `0.2.4`（`scripts/check-versions.ps1` → `workspace=0.2.4 tauri=0.2.4 web=0.2.4 / versions consistent`）。
- 构建环境：Windows 11，Node 24.3.0 / npm 11.12.1；宿主无 `pwsh`，全程 `powershell`（5.1）；TEMP/TMP 由 `scripts/tauri-build.ps1` 指到 worktree 的 `target\tmp`（F 盘）。
- 结论：**新包构建、独立验签、内嵌资源自检、静默覆盖安装、安装版启动与 healthz 冒烟、#1131 回归（15/15）、#1133 修复进入安装版的快速验证、owner 常驻实例恢复均通过**；`latest.json` 与 release 上传按裁决 B 保持人工，未生成/未上传。

## 1. 前端与构建

- `cd web && npm run build`（沿用已安装的 `node_modules`，契约检查 + tsc + vite）→ `✓ built in 1.37s`，约 8 s，产出 `web/dist`（新资源指纹 `index-DG15gLYF.js`、`OrganizePage-BB18v78J.js`、`ImportPage-BmNhWUQ3.js`、`i18n-DouUBvNa.js` 等，区别于上一轮的 `index-ByrRHP5a.js`）。
- 出包入口：`CARGO_TARGET_DIR=F:\mt powershell -NoProfile -ExecutionPolicy Bypass -File scripts\tauri-build.ps1 -SkipFrontend`。本轮构建期间外网（含 `go.microsoft.com`）间歇不可达，经历了重试：
  - 第一次：19:19:37 开始，release 增量编译 `Finished release profile [optimized] target(s) in 4m 11s`，产物 `F:\mt\release\mt-app.exe` 已生成；MSI 打包阶段下载 WebView2 引导包（`https://go.microsoft.com/fwlink/p/?LinkId=2124703`）失败（`io: unexpected end of file`），19:25:26 退出码 1。
  - 第二次：19:27:21 开始（`cargo` 命中缓存 `Finished in 0.60s`），同一处下载再次失败，19:28:53 退出码 1。
  - 第三次（网络恢复窗口内）：19:35:56 开始，**19:36:26 退出码 0，30 s**（`cargo` `Finished in 1.38s`；MSI、NSIS 打包与两个 updater 签名全部完成；脚本末步正常列举四个产物）。
  - 从首次开始到两包产出累计墙钟约 16 分 49 秒（其中编译约 4 分 11 秒，其余为外网下载失败后的等待与重试）。
  - 失败重试说明：前两次失败时 tauri 已把 `mt-app.exe` 的 bundle-type 标记从 `UNK` 改成 `MSI` 且未恢复，重试时 patcher 报 `__TAURI_BUNDLE_TYPE variable not found`；为让后续 patching 正常，手动把该 3 字节改回 `UNK` 后再跑，第三次成功（最终 release exe 为 `UNK`，安装出的 exe 为 `NSS`，见 §3）。

## 2. 产物与签名

实际产物路径：`F:\mt\release\bundle\`（`CARGO_TARGET_DIR` 生效）。

| 产物 | 大小 | 时间 | SHA-256 |
|---|---:|---|---|
| `nsis\Music Shelf_0.2.4_x64-setup.exe`（推荐分发） | 10,415,109 B | 19:36:26 | `4726acb9add8d2ad13794f643c144b8d8e5accbce8343a9dd2b656426b4233b3` |
| `nsis\Music Shelf_0.2.4_x64-setup.exe.sig` | 424 B | 19:36:26 | `6496ac619d5da861e3bcb5c40ca650d47259cdf7b8944207aa53b7c16eff3505` |
| `msi\Music Shelf_0.2.4_x64_en-US.msi` | 13,889,536 B | 19:36:11 | `da99596f41fabbe784acc06c2bd9b9c65772b10ce9d222a2f2cdae8a99b3cf6a` |
| `msi\Music Shelf_0.2.4_x64_en-US.msi.sig` | 424 B | 19:36:26 | `0e15fdf3fbdaec95cc752d58739b043a99d4174d659379f6a5dd03a1ecafb6a2` |
| `..\mt-app.exe`（打包用 release 二进制） | 32,651,264 B | 19:36:26 | `b0ddcfee36e18de0d2564f1162a54fc29513b430977b00c1d21661c87a068b8f` |

- 独立验签：`research/ego/verify_installer_sig.py`（产物不在仓库默认 `target/` 下，用临时副本仅改 `ROOT`/`BUNDLE` 指向本 worktree 与 `F:\mt\release\bundle`，仓库脚本未改）：
  - 公钥 `c9a1baa4…636ea2`，`key_id: c63bdc6d8a8523ec`
  - `[PASS] Music Shelf_0.2.4_x64_en-US.msi` — 算法 `ED`、key_id 匹配 True、Ed25519 验签 True
  - `[PASS] Music Shelf_0.2.4_x64-setup.exe` — 算法 `ED`、key_id 匹配 True、Ed25519 验签 True
  - 结论「全部签名有效，用户端可验签通过」，退出码 0。
- 内嵌资源自检：`cmd /c "set MT_CHECK_ASSETS=1&& F:\mt\release\mt-app.exe"` → `ASSETS total = 25`、`ASSETS_OK`、退出码 0；资源键为本轮新前端指纹（`HistoryPage-bE64LVNA.js`、`SettingsLibraryPage-XMXt2tEt.js` 等，区别于上一轮）。

## 3. 覆盖安装

- 安装前：没有运行中的 `mt-app.exe`（owner 已在上一轮之后自行关闭，18081 空闲，本轮无需关闭进程）；已安装 `%LOCALAPPDATA%\Music Shelf\mt-app.exe` 为第二轮（`a22d0a85`）包：32,625,664 B、2027-01-02 16:10:26、SHA-256 `9923dd86…efc5`。
- 静默安装：`"F:\mt\release\bundle\nsis\Music Shelf_0.2.4_x64-setup.exe" /S`（currentUser 安装），**退出码 0**。
- 安装后：`%LOCALAPPDATA%\Music Shelf\mt-app.exe` 为 **32,651,264 B**、LastWriteTime **2027-01-02 19:36:14**、SHA-256 `edfbadf67588bae2c38fd9b7116ba99d64fb1e01ded0a1834cf11c2627db83ee`；`uninstall.exe` 同步更新为 79,092 B（19:36:54）。
  - 与构建产物 `F:\mt\release\mt-app.exe`（32,651,264 B、`b0ddcfee…8b8f`）逐字节比对：**仅 3 字节不同**，偏移 `0x1a80328` 处 Tauri 的 bundle-type 标记（构建目录里的 release exe 为 `UNK`，NSIS 安装出来的是 `NSS`），其余字节完全一致 → 安装的确是本轮新包。

## 4. 安装版冒烟与回归

- 以全新临时数据目录 `MT_DATA_DIR=F:\mt-r3-smoke-data` 启动安装版 `%LOCALAPPDATA%\Music Shelf\mt-app.exe`（PID 50848，仅本机回环、未设密码）：
  - `GET http://127.0.0.1:18081/healthz?deep=1` → **200**，`ok:true`、`version:"0.2.4"`、`db_ok:true`、`stalled:[]`、`watchdog.active:0`。
  - 进程 `Responding=True`，主窗口标题 `音橱 Music Shelf`；临时数据只写在 `F:\mt-r3-smoke-data`。

### 4.1 #1131 回归（对安装版内嵌服务，端口 18081，全新临时库）

脚本 15 项检查 **15/15 PASS**（退出码 0）：改根路径换盘符 `X:\music` → `Y:\music` 返回 200 且 `base_dir` 同步；同根改写法、迁入自身旧根子目录返回 200；不同盘符同后缀 `add_root` 返回 204；跨库嵌套/重复返回 409 且 `message` 点名归属库并给改选建议；重复根（忽略大小写与斜杠）返回 409；空路径返回 400 带后端原因。

### 4.2 #1133 修复进入安装版的快速验证（临时库，只读与只写库内元数据，不碰音频文件）

- **P4 未知路径 404 页**：`GET /no-such-route` → 200 `text/html`（1774 B），返回新前端 `index.html`，引用新指纹 `assets/index-DG15gLYF.js`；该 bundle（200，151,906 B）含「页面不存在」「这个地址没有对应的页面」与 `data-testid` 标记；`App` 兜底路由 `*` 已在打包内。
- **P3 首用空态**：新 bundle 含「还没有音乐库」空态文案（配合 `/library` 空态与添加入口）。
- **P1 整理预演不再久锁**：`POST /api/organize/plan {}` → 200 `{"ok":0,"reversible":false,"rows":[]}`（89 ms，空库）；同时并发 5 个 `organize/plan` 请求时连续 12 次 `GET /healthz?deep=1` 全部 200、最大 82 ms，没有排队迹象。整理页新文案「正在预演…」出现在 `OrganizePage-BB18v78J.js`、`ImportPage-BmNhWUQ3.js`、`i18n-DouUBvNa.js`，均能从安装版内嵌服务取到（200）。说明：临时库无曲目，大库下 55–327 秒的慢路径无法在冒烟里复现，「不持全局 `db` 锁 + 独立只读连接 + spawn_blocking」由 #1133 的后端测试与路由测试覆盖。
- **P5 不存在曲目 404**：`POST /api/match {"track_id":999999}` → 404 `{"code":2,"message":"曲目不存在"}`；`GET /api/tracks/999999/cover/candidates` → 404 `{"code":2,"message":"曲目不存在"}`。
- **P2 任务状态**：恢复/完成清空 `job.error`、任务中心只按 `status` 归类——冒烟里没有可直接触发的失败后恢复任务，未单独复测，由 #1133 的纯函数测试（`job-center-status`）覆盖。

随后停止测试进程（友好关闭未退出，`taskkill /F` 终止 PID 50848），删除 `F:\mt-r3-smoke-data`，18081 释放。

## 5. 恢复 owner 常驻实例

- 以**默认数据目录**重新启动已安装的 `%LOCALAPPDATA%\Music Shelf\mt-app.exe`：
  - 新进程 PID 46924，`GET http://127.0.0.1:18081/healthz?deep=1` → **200**，`ok:true`、`version:"0.2.4"`、`db_ok:true`、`journal_recovered:0`、`stalled:[]`；
  - `Responding=True`，主窗口标题 `音橱 Music Shelf`；owner 库 `%LOCALAPPDATA%\MusicShelf\music-shelf.db` 主文件时间保持 17:56（仅 `-shm`/`phase.txt` 刷新，`-wal` 为 0）。
- 除 `/healthz` 外未对 owner 数据调用任何读写 API；安装前后 owner 库未被测试写入。

## 6. 交付（`%USERPROFILE%\Downloads\MusicShelf-0.2.4\`）

- 第二轮（16:14，`a22d0a85`）的 setup / msi 与两个 `.sig` 移入 `old-20270102-r2\` 保留，`old-20261128\`、`old-20261217\`、`old-20270102\` 未动。
- 已复制本轮新包：setup、msi 与各自 `.sig`（SHA-256 与源文件一致）。
- 未生成新 `latest.json`、未上传 GitHub Release（裁决 B：自动更新分发保持人工）。

## 7. 限制与残余

- 构建期间外网（含 `go.microsoft.com`）间歇不可达：前两次打包在 MSI 阶段下载 WebView2 引导包失败，第三次网络窗口内成功；MSI 打包工作目录每次清空并重新下载引导包，离线/网络抖动时会失败，属 Tauri CLI 行为（与本仓库代码无关）。失败重试留下的 bundle-type 标记 `MSI` 已手动改回 `UNK` 后再成功打包，最终 release exe 为 `UNK`、安装出的 exe 为 `NSS`。
- 本轮 `grep`/出包期间机器上同时存在其它会话的进程；仅终止了本任务启动的进程（测试实例、临时代理）。
- 未单独运行 MSI 安装包（使用 NSIS `/S` 覆盖安装）；未做 UI 全量 E2E（按任务要求做启动、healthz 冒烟、#1131 回归与 #1133 快检）。
- 安装前 owner 实例本就未运行（owner 已自行关闭），因此本轮没有关闭 owner 进程的步骤；安装后已恢复常驻运行。
- 宿主无 `pwsh`，`docs/RELEASE.md` 中的 `pwsh -File ...` 在本机需替换为 `powershell -NoProfile -ExecutionPolicy Bypass -File ...`。
- `MT_CHECK_ASSETS` 实测仍为 `total = 25`（`docs/RELEASE.md` 仍写 `total = 3`，沿用已知过时描述）。
