# 出包与覆盖安装记录（2027-01-02 第二轮 · a22d0a85）

- 构建源码：main `a22d0a85`（`fix(server,web): 改根路径只与其它根比对并展示后端原因，修复换盘符误报 409 (#1131)`），分支 `lunnlew/build-install2`，worktree 干净（仅新增本文档）。
- 与上一轮（`docs/verification/install-build-2027-01-02.md`，源码 `7fd18d56`）的关系：增量重编，复用 `CARGO_TARGET_DIR=F:\mt` 的 release 缓存；版本号仍为 `0.2.4`（`scripts/check-versions.ps1` → `workspace=0.2.4 tauri=0.2.4 web=0.2.4 / versions consistent`）。
- 构建环境：Windows 11，Node 24.3.0 / npm 11.12.1；宿主无 `pwsh`，全程 `powershell`（5.1）；TEMP/TMP 由 `scripts/tauri-build.ps1` 指到 worktree 的 `target\tmp`（F 盘）。
- 结论：**新包构建、独立验签、内嵌资源自检、静默覆盖安装、安装版启动与 healthz 冒烟、#1131 回归（安装版内嵌服务 15/15）、owner 常驻实例恢复均通过**；`latest.json` 与 release 上传按裁决 B 保持人工，未生成/未上传。

## 1. 前端与构建

- `cd web && npm ci` → 245 包，约 4 s；`npm run build`（契约检查 + tsc + vite）→ `✓ built in 1.32s`，约 7 s，产出 `web/dist`。
- 出包入口：`CARGO_TARGET_DIR=F:\mt powershell -NoProfile -ExecutionPolicy Bypass -File scripts\tauri-build.ps1 -SkipFrontend`。
  - 16:04:47 开始 → 16:10:38 结束，**退出码 0**，墙钟 351 s（约 5 分 51 秒）。
  - release 编译 `Finished release profile [optimized] target(s) in 4m 05s`（增量：a22d0a85 改动触及 mt-server / mt-app 及依赖链）；随后 MSI（candle/light）与 NSIS（makensis）打包、签名约 22 s。
  - 本轮 MSI 阶段 WebView2 引导包下载一次成功，无重试；脚本末步在设置了 `CARGO_TARGET_DIR` 时正常列举 `F:\mt\release\bundle` 下四个产物（#1130 的修复生效）。

## 2. 产物与签名

实际产物路径：`F:\mt\release\bundle\`（`CARGO_TARGET_DIR` 生效）。

| 产物 | 大小 | 时间 | SHA-256 |
|---|---:|---|---|
| `nsis\Music Shelf_0.2.4_x64-setup.exe`（推荐分发） | 10,410,490 B | 16:10:38 | `a9256b915eca709828db5ff81fd4f2630b583eb9469875238c9e8bfa93e48088` |
| `nsis\Music Shelf_0.2.4_x64-setup.exe.sig` | 424 B | 16:10:38 | `3d15cf3e40768295aa67c93237dd6a02bab1a2634c5940b434cdb4de8a139964` |
| `msi\Music Shelf_0.2.4_x64_en-US.msi` | 13,881,344 B | 16:10:23 | `4f471530471cf1591432e27a68e4a9778608eb01c5a13eab96a0cff98b8ae9e8` |
| `msi\Music Shelf_0.2.4_x64_en-US.msi.sig` | 424 B | 16:10:38 | `35f5309c47ec7e9c6bdea542ab8664907f56f4e2f527a73b6a1a8f35fe514255` |
| `..\mt-app.exe`（打包用 release 二进制） | 32,625,664 B | 16:10:38 | `7fa110541d8f2a7546b60c0972a86efefb03694cd3b175925b67eb479a5ced61` |

- 独立验签：`research/ego/verify_installer_sig.py`（产物不在仓库默认 `target/` 下，用临时副本仅改 `ROOT`/`BUNDLE` 指向本 worktree 与 `F:\mt\release\bundle`，仓库脚本未改）：
  - 公钥 `c9a1baa4…636ea2`，`key_id: c63bdc6d8a8523ec`
  - `[PASS] Music Shelf_0.2.4_x64_en-US.msi` — 算法 `ED`、key_id 匹配 True、Ed25519 验签 True
  - `[PASS] Music Shelf_0.2.4_x64-setup.exe` — 算法 `ED`、key_id 匹配 True、Ed25519 验签 True
  - 结论「全部签名有效，用户端可验签通过」，退出码 0。
- 内嵌资源自检：`cmd /c "set MT_CHECK_ASSETS=1&& F:\mt\release\mt-app.exe"` → `ASSETS total = 25`、`ASSETS_OK`、退出码 0。

## 3. 覆盖安装

- 安装前：已安装 `%LOCALAPPDATA%\Music Shelf\mt-app.exe` 为上一轮（`7fd18d56`）包：32,622,080 B、2027-01-02 14:12:48、SHA-256 `67bbc94b…a415`；owner 常驻实例 PID 9708 监听 127.0.0.1:18081。
- 停止 owner 实例（owner 已下达重新安装指示）：先 `CloseMainWindow()` 与不带 `/F` 的 `taskkill /PID 9708` 友好关闭，进程因托盘常驻未退出；随后 `taskkill /F /PID 9708` 终止，18081 端口释放、无残留监听。
  - 说明：第一轮收尾时该进程仍在运行且有活跃连接、归属未确认（当时另一 worker 的界面验证尚未结束），按约定未强杀、未安装；第二轮确认验证 worker 已结束、9708 即 owner 常驻实例后才关闭并安装。
- 静默安装：`"F:\mt\release\bundle\nsis\Music Shelf_0.2.4_x64-setup.exe" /S`（currentUser 安装），**退出码 0**。
- 安装后：`%LOCALAPPDATA%\Music Shelf\mt-app.exe` 为 **32,625,664 B**、LastWriteTime **2027-01-02 16:10:26**、SHA-256 `9923dd86391f04b71cb72a2c70ebbf8c13013266f629f4dd0839837eabf9efc5`；`uninstall.exe` 同步更新为 79,092 B（17:55:31）。
  - 与构建产物 `F:\mt\release\mt-app.exe`（32,625,664 B、`7fa11054…5ced61`）逐字节比对：**仅 3 字节不同**，偏移 `0x1a7bf48` 处 Tauri 的 bundle-type 标记（构建目录里的 release exe 为 `UNK`，NSIS 安装出来的是 `NSS`），其余字节完全一致 → 安装的确是本轮新包，不是旧包。

## 4. 安装版冒烟与 #1131 回归

- 以全新临时数据目录 `MT_DATA_DIR=F:\mt-r2-smoke-data` 启动安装版 `%LOCALAPPDATA%\Music Shelf\mt-app.exe`（PID 28060，仅本机回环、未设密码）：
  - `GET http://127.0.0.1:18081/healthz?deep=1` → **200**，`ok:true`、`version:"0.2.4"`、`db_ok:true`、`stalled:[]`、`watchdog.active:0`。
  - 进程 `Responding=True`，主窗口标题 `音橱 Music Shelf`；临时数据只写在 `F:\mt-r2-smoke-data`。
- **#1131 回归（对安装版内嵌服务，端口 18081，全新临时库，只动库内元数据行，不碰任何音频文件）**：脚本 15 项检查 **15/15 PASS**（退出码 0）：
  - 改根路径换盘符：`X:\music` → `Y:\music` 返回 **200** 且 `base_dir` 同步为新路径（旧逻辑因归一化丢掉盘符会误报 409）；
  - 同根改写法 `y:/Music/`（大小写/斜杠/尾斜杠）返回 200；迁入自身旧根子目录 `y:/Music/lossy` 返回 200（旧根被排除，不再挡自己）；
  - 不同盘符同后缀 `add_root`（已有 `X:\music` 时加 `Y:\music`）返回 204，不再被当成重复根；
  - 跨库嵌套/重复仍返回 409，且 `message` 为后端原因：点名归属库「回归库B」、说明「嵌套根会被拒」并给出改选建议；
  - 重复根（忽略大小写与斜杠，`z:/Video/` vs `Z:\video`）返回 409 并点名归属库；空路径返回 400 带后端原因。
- 补充：同一 commit 另编的独立 `mt-server.exe`（临时端口 18190、临时数据目录、`--read-only`）先跑过同一脚本，同样 **15/15 PASS**，印证 `--read-only` 下改根路径等纯库内元数据动作放行（ADR-0003）。
- 回归脚本与临时服务位于 worktree 外的 `F:\mt-r2-tools\`，临时服务与数据目录均已清理。

## 5. 恢复 owner 常驻实例

- 冒烟测试进程（PID 28060）停止、临时数据目录删除后，以**默认数据目录**重新启动已安装的 `%LOCALAPPDATA%\Music Shelf\mt-app.exe`：
  - 新进程 PID 57984，`GET http://127.0.0.1:18081/healthz?deep=1` → **200**，`ok:true`、`version:"0.2.4"`、`db_ok:true`、`journal_recovered:0`；
  - `Responding=True`，主窗口标题 `音橱 Music Shelf`；owner 库 `%LOCALAPPDATA%\MusicShelf\music-shelf.db` 在启动时正常打开（WAL 已并入、`-wal` 截为 0）。
- 除 `/healthz` 外未对 owner 数据调用任何读写 API；安装前后 owner 库未被测试写入。

## 6. 交付（`%USERPROFILE%\Downloads\MusicShelf-0.2.4\`）

- 上一轮（14:13，`7fd18d56`）的 setup / msi 与两个 `.sig` 移入 `old-20270102\` 保留，`old-20261128\`、`old-20261217\` 未动。
- 已复制本轮新包：setup、msi 与各自 `.sig`（SHA-256 与源文件一致）。
- 未生成新 `latest.json`、未上传 GitHub Release（裁决 B：自动更新分发保持人工）。

## 7. 限制与残余

- 装好后的 `mt-app.exe` 与构建目录里的 release exe 哈希差 3 字节（bundle-type 标记 `NSS` / `UNK`），属 Tauri 打包行为，不是包的差异；核对时以「大小相同 + 仅这 3 字节不同」为准。
- 为做独立 `mt-server` 回归时 `F:\mt\release\mt-server.exe` 正被另一 worker 的验证进程占用（覆盖链接报 `拒绝访问 (os error 5)`），因此在独立 `CARGO_TARGET_DIR=F:\mt-r2-server-target` 另行编译后运行；不影响 `mt-app.exe` 与安装包。
- owner 实例是被强制终止后再由本轮恢复启动的（托盘常驻导致友好关闭不退出），窗口位置/托盘状态为默认启动状态。
- 未单独运行 MSI 安装包（使用 NSIS `/S` 覆盖安装）；未做 UI 全量 E2E（按任务仅要求启动、healthz 冒烟与 #1131 API 回归）。
- 宿主无 `pwsh`，`docs/RELEASE.md` 中的 `pwsh -File ...` 在本机需替换为 `powershell -NoProfile -ExecutionPolicy Bypass -File ...`。
- `MT_CHECK_ASSETS` 实测仍为 `total = 25`（`docs/RELEASE.md` 仍写 `total = 3`，沿用已知过时描述）。
