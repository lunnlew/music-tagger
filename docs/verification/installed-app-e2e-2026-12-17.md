# 安装版 E2E 与 G8 出包验收（2026-12-17）

- 构建源码：main `9f9fbefb`（server 代码 `05781083`，web dist 为 #1032 插件范围核销后的最新构建）。
- 命令：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts\tauri-build.ps1 -SkipFrontend`（web/dist 已由合并后 main 重建）；2026-12-17 00:27:55 开始，00:32:34 产出。
- 结论：**新安装包构建、独立验签、静默安装、安装版启动与内嵌 UI 冒烟通过**；自动更新分发维持人工裁决 B（等仓库公开，当前不可用），不发布/不上传 release。

## 1. 产物与签名

| 产物 | 大小 | 时间 |
|---|---:|---|
| `target\release\bundle\nsis\Music Shelf_0.2.4_x64-setup.exe`（推荐分发） | 10,358,235 B | 2026-12-17 00:32:34 |
| `target\release\bundle\nsis\Music Shelf_0.2.4_x64-setup.exe.sig` | 440 B | 00:32:34 |
| `target\release\bundle\msi\Music Shelf_0.2.4_x64_en-US.msi` | 13,799,424 B | 00:32:19 |
| `target\release\bundle\msi\Music Shelf_0.2.4_x64_en-US.msi.sig` | 440 B | 00:32:34 |
| `target\release\bundle\latest.json` | 1,124 B | 00:34:41（`research/ego/gen_latest_json.py` 重新生成） |

- 独立验签：`python research/ego/verify_installer_sig.py` → `[PASS]` NSIS 与 MSI 两项，key_id/key match/Ed25519 验签均 True。
- 已按 `docs/RELEASE.md` 拷贝到 `%USERPROFILE%\Downloads\MusicShelf-0.2.4\`（setup/msi/两个 sig/latest.json）。不执行上传、不改 GitHub Release；`latest.json` 仍指向 `v0.2.4` release URL，仓库 private 时自动更新不可用（裁决 B 保持现状）。
- 内嵌资源自检：`cmd /c "set MT_CHECK_ASSETS=1&& target\release\mt-app.exe"` → `ASSETS total = 25`、`ASSETS_OK`、exit 0（`docs/RELEASE.md` 写的 `total = 3` 已过时，见 R228）。

## 2. 安装与启动

- 运行 `Music Shelf_0.2.4_x64-setup.exe /S` → exit 0。
- 安装后 `%LOCALAPPDATA%\Music Shelf\mt-app.exe`：32,436,736 B，LastWriteTime 2026-12-17 00:32:22（替换 12-11 的旧版 30,699,008 B）。
- 以全新数据目录 `artifacts/installed-e2e-1035/data`、`MT_PASSWORD=music` 启动安装版 `mt-app.exe`：
  - 主窗口标题 `音橱 Music Shelf`，进程 Responding=True；
  - `GET http://127.0.0.1:18081/healthz?deep=1` → 200 `ok:true, version:0.2.4, stalled:[], watchdog.active:0`。
- 数据用安装版内嵌服务的真实 API + 一份 fixtures/audio 的本地 13 首副本（只读冒烟，不改 NAS）。

## 3. 安装版 UI E2E（Playwright Chromium → 安装版内嵌服务 18081）

结果文件：`artifacts/installed-e2e-1035/result.json`；截图 `library-desktop.png`、`library-mobile.png`、`track.png`、`settings-sources.png`。

- 通过 `/login` 真实表单输入口令登录成功（`login-password` + `login-submit` → `app-shell`）。
- API 建库 + 扫描：`done 13/13`；`/library` 显示 `全部 13`，首屏数据非空。
- 深链逐条渲染（`app-shell` 可见、无 `route-placeholder`、锚点计数 1）：`/settings`、`/settings-sources`、`/jobs`、`/review`、`/gaps`、`/track/1`（`track-tab-ops`）。
- `/plugins/builtin-legacy` → 重定向到 `/settings-sources`（#1032 V2 插件范围核销已进入安装版）。
- `/library` 带 `Accept: text/html` → `Content-Type: text/html; charset=utf-8`（SPA 深链 MIME 回归）。
- 390×844 `/library`：`scrollWidth=390`、`innerWidth=390`、overflow 0、`mobile-action-bar` 可见（count=1）。
- 全程 **0** console error / **0** pageerror。
- 安装版进程已停止；`artifacts/installed-e2e-1035/data` 与临时 music 副本已清理，保留结果与截图。

## 4. 限制与残余

- 本次安装版 UI 由 Playwright 驱动内嵌服务 UI（非原生窗口坐标点击/托盘交互）；窗口标题与进程存活由真实安装版启动验证。
- 安装版数据是 fixtures 本地副本，不是 NAS 真实大库；NAS 另一条 8h 只读 soak（#1024/#1021）同时进行，不属本次出包冒烟。
- 未单独跑 MSI 安装包（使用 NSIS setup `/S`）；未执行 updater 实际升级（裁决 B 下 private 仓库自动更新不可用）。
- 残余登记 R228（docs RELEASE 自检数过时）、R229（原生命令窗口/托盘/安装向导未逐项点验）、R230（安装版 E2E 用本地夹具副本而非真实 NAS 大库）。