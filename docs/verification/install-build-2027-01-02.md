# 出包与覆盖安装记录（2027-01-02）

- 构建源码：main `7fd18d56`（分支 `lunnlew/build-install`，worktree 干净，仅新增本文档）。
- 版本：`0.2.4`（`pwsh -File scripts/check-versions.ps1` → `workspace=0.2.4 tauri=0.2.4 web=0.2.4 / versions consistent`，三处一致，未改版本号）。
- 构建环境：Windows 11，Node 24.3.0 / Cargo 1.96.0；宿主无 `pwsh`，全程用 `powershell`（5.1）。D 盘空间紧张，构建在 F 盘 worktree 内进行：`CARGO_TARGET_DIR` 指向 F 盘短路径 `F:\mt`（避免 `cl.exe` D8050），TEMP/TMP 由 `scripts/tauri-build.ps1` 指到 worktree 的 `target\tmp`（F 盘）。
- 结论：**新包构建、独立验签、内嵌资源自检、静默覆盖安装、安装版启动与 healthz 冒烟通过**；`latest.json` 与 release 上传按裁决 B 保持人工，未生成/未上传。

## 1. 前端与构建耗时

- `cd web && npm ci` → 245 包，~6 s；`npm run build`（导航/配色/IME/i18n/e2e 契约/字体下限检查 + tsc + vite）→ `✓ built in 1.39s`，产出 `web/dist`（最新 main 构建）。
- 出包入口：`CARGO_TARGET_DIR=F:\mt powershell -NoProfile -ExecutionPolicy Bypass -File scripts\tauri-build.ps1 -SkipFrontend`。
  - 第一次：13:58:55 开始，release 编译 4m27s 完成；MSI 打包阶段下载 WebView2 引导包（`embedBootstrapper` 每次打包新工作目录都要重新下载）时网络瞬时 TLS 失败（`io: unexpected end of file`），14:03:43 退出码 1；Rust 产物 `F:\mt\release\mt-app.exe` 已生成。
  - 重试：14:12:16 开始（增量编译 + 打包），14:13:00 产出 NSIS 与 MSI 两个安装包及各自 `.sig`（约 44 s）。
  - 从首次开始到两包产出累计墙钟约 14 分钟（含一次失败重试）。
  - 说明：脚本最后一步列举 `$Root\target\release\bundle` 因 `CARGO_TARGET_DIR` 不在仓库 `target` 下而报路径不存在（退出码 1），属脚本列举步骤未适配外部 target，**两包与签名已由 Tauri CLI 确认产出**。随后本 PR 修复了 `scripts/tauri-build.ps1` 末步：设置了 `$env:CARGO_TARGET_DIR` 时列举 `$env:CARGO_TARGET_DIR\release\bundle`，否则沿用仓库 `target\release\bundle`（PowerShell 语法解析 0 错误；对 `F:\mt` 的列举分支演练可正常列出四个产物）。

## 2. 产物与签名

实际产物路径：`F:\mt\release\bundle\`（`CARGO_TARGET_DIR` 生效，Tauri 跟随 `cargo metadata` 的 target 目录）。

| 产物 | 大小 | 时间 | SHA-256 |
|---|---:|---|---|
| `nsis\Music Shelf_0.2.4_x64-setup.exe`（推荐分发） | 10,409,798 B | 14:13:00 | `de2ecb9eb45b02d9ea4f08138b47477c083c3c5b57f9e7d0882eaca8d6717516` |
| `nsis\Music Shelf_0.2.4_x64-setup.exe.sig` | 424 B | 14:13:00 | `c94b41c6b6d5f338ca54915f0c63393c923765ce6dfddee03794768196457149` |
| `msi\Music Shelf_0.2.4_x64_en-US.msi` | 13,877,248 B | 14:12:43 | `7166045aaf3281ce6d0e8c8da8a9cb2642abbf8db74c6905f12979b85fc59162` |
| `msi\Music Shelf_0.2.4_x64_en-US.msi.sig` | 424 B | 14:13:00 | `cbd45e883bdf56c767530dc3f4dac180dedb5c89b983c965208a224617667053` |
| `..\mt-app.exe`（打包用 release 二进制） | 32,622,080 B | 14:13:00 | `67bbc94bae40fcc99bc7d5b44880e4324372eb88233f88f4f68d813368a7a415` |

- 独立验签（`python research/ego/verify_installer_sig.py`，因产物不在仓库默认 `target/` 下，用临时副本仅改 `ROOT`/`BUNDLE` 指向本 worktree 与 `F:\mt\release\bundle`，仓库脚本未改）：
  - `key_id: c63bdc6d8a8523ec`
  - `[PASS] Music Shelf_0.2.4_x64_en-US.msi` — 算法 `ED`、key_id 匹配 True、Ed25519 验签 True
  - `[PASS] Music Shelf_0.2.4_x64-setup.exe` — 算法 `ED`、key_id 匹配 True、Ed25519 验签 True
  - 结论「全部签名有效，用户端可验签通过」，退出码 0。
- 内嵌资源自检：`cmd /c "set MT_CHECK_ASSETS=1&& F:\mt\release\mt-app.exe"` → `ASSETS total = 25`、`ASSETS_OK`、退出码 0。

## 3. 覆盖安装

- 安装前：无运行中的 `mt-app.exe`；已安装 `%LOCALAPPDATA%\Music Shelf\mt-app.exe` 为 32,436,736 B、2026-12-17 00:32:22（旧包）。
- 静默安装：`"F:\mt\release\bundle\nsis\Music Shelf_0.2.4_x64-setup.exe" /S`（`/S`，currentUser 安装），14:14:10 → 14:14:13，**退出码 0**。
- 安装后：`%LOCALAPPDATA%\Music Shelf\mt-app.exe` 为 **32,622,080 B**、LastWriteTime **2027-01-02 14:12:48**，SHA-256 与构建产物一致（`67bbc94b…a415`）；`uninstall.exe` 同步更新为 79,092 B（14:14:12）。
- 未触碰 owner 数据：`%LOCALAPPDATA%\MusicShelf\music-shelf.db` 及备份时间戳未变；冒烟使用临时数据目录。

## 4. 安装版冒烟

- 以临时数据目录 `MT_DATA_DIR=F:\mt-smoke-data`、`MT_PASSWORD` 启动安装版 `%LOCALAPPDATA%\Music Shelf\mt-app.exe`：
  - `GET http://127.0.0.1:18081/healthz?deep=1` → **200**，`ok:true`、`version:"0.2.4"`、`db_ok:true`、`stalled:[]`、`watchdog.active:0`；与构建版本一致。
  - 进程 Responding=True，主窗口标题 `音橱 Music Shelf`；随后强制结束测试进程，18081 端口已释放（无残留监听）。
- 冒烟数据目录已清理；owner 的已安装实例在安装前本就未运行，安装后保持未运行（按现状恢复）。

## 5. 交付（`%USERPROFILE%\Downloads\MusicShelf-0.2.4\`）

- 旧的 2026-12-17 构建（setup/msi/两个 sig/旧 `latest.json`）移入 `old-20261217\{nsis,msi}\` 与 `old-20261217\latest.json` 保留，`old-20261128\` 未动。
- 已复制新包：setup、msi 与各自 `.sig`（SHA-256 与源文件一致）。
- 未生成新 `latest.json`、未上传 GitHub Release（裁决 B：自动更新分发保持人工）。

## 6. 限制与残余

- 构建期间网络出现瞬时不可达：第一次打包在 MSI 阶段下载 WebView2 引导包失败；重试时恢复。MSI 打包的工作目录每次清空并重新下载引导包（NSIS 复用 `%LOCALAPPDATA%\tauri` 缓存），离线/网络抖动时 MSI 阶段会失败，属 Tauri CLI 行为。
- `scripts/tauri-build.ps1` 末步列举已在本 PR 修复为识别外部 `CARGO_TARGET_DIR`（仅做 PowerShell 语法解析与列举分支演练，未重新出包）。
- `research/ego/verify_installer_sig.py` 与 `gen_latest_json.py` 硬编码仓库路径，外部 target 时需临时副本/人工调整；本次未改仓库脚本。
- 未单独运行 MSI 安装包（使用 NSIS `/S` 覆盖安装）；未做 UI 全量 E2E（按本次任务仅要求启动与 healthz 冒烟）。
- 宿主无 `pwsh`，文档中的 `pwsh -File ...` 命令在本机需替换为 `powershell -NoProfile -ExecutionPolicy Bypass -File ...`。
- `MT_CHECK_ASSETS` 实测 `total = 25`（`docs/RELEASE.md` 仍写 `total = 3`，沿用 R228 已知过时描述）。
