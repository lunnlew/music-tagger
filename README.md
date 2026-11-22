# 音橱 Music Shelf

本地优先的**音乐标签刮削与整理工具**。不播放音乐，只做一件事：把散落在硬盘里的曲目元数据弄对——并且弄错能退回来。

- **只补空、写入前确认**：默认 L1「只补空字段」，覆盖已有值必须显式确认；歧义永远进复核队列而不是硬写。
- **原子写入 + 可回退**：每个文件的写入是「复制 → 改标签 → 原子替换 → 回读校验」，操作前写日志与快照；历史里一键退回。
- **锁与回收区**：库/目录/专辑/曲目/字段五级锁；删除先进 `.mt-trash`，30 天内可整批恢复。
- **虚拟化大库**：5 万行曲库 60fps（桌面虚拟滚动，移动端卡片流）。

> 状态：M5 前端 21 屏全部完成（compare_design 全部 <3%，10 屏 0.0%）；后端 150+ 测试；M6 收尾中。详细路线见 `tasks/plan.md`。

## 快速开始

### 容器（推荐先跑这个）

```bash
docker compose up -d --build
# 浏览器打开 http://127.0.0.1:8080
docker logs music-tagger   # 首次启动会打印管理员密码
```

容器内是 headless 的 `mt-server`（axum）+ 已构建的前端静态资源；数据目录挂在 `./data`。

### 桌面（Tauri 2 壳）

```bash
cd web && npm ci && npm run build && cd ..
cargo run -p mt-app
```

### 刮削怎么用

扫描 → 标签 → 指纹 → 刮削建议 → 接受，每一步的开关、预期耗时（7 万首实测：指纹约 9 小时、刮削约 20 小时）和常见问题，见 [docs/08-scraping-usage.md](docs/08-scraping-usage.md)。

> Windows 下 Tauri 窗口需要真实的桌面会话（沙箱/无头环境会报 WebView2 命名管道被拒绝）。打包产物用 `cargo tauri build` 或在 CI 的 `Release` workflow 里出（wix/nsis、dmg/app、AppImage/deb）。

## 架构

```
mt-core      模型 / diff / 打分 / 对齐 / 模板 / 搜索键 / 候选决策（纯逻辑，无 IO）
mt-db        SQLite schema（v4，只追加迁移）+ repo（版本、搜索、指纹、回收、锁）
mt-scan      扫描（jwalk）/ 变化检测 / 离线 / 嵌套排除
mt-tagger    lofty 读写 + 编码探测（GB18030/BIG5/SJIS/CP1252）+ 原子写 + journal
mt-sidecar   .nfo / .mt.json / .lrc 生成与同步（所有权检查）
mt-sources   MusicBrainz / 本地 nfo / mtjson + 限速 + TTL 缓存
mt-api       DTO（ts-rs 生成前端类型，单一契约源）
mt-server    axum：鉴权（Bearer/Cookie + CSRF）、任务 SSE、评审、熔断、锁、导入导出、回收区、通知
mt-app       Tauri 2 桌面壳（复用 mt-server 的 router）
mt-cli       命令行（stub）
mt-eval      golden 回放与门禁（`cargo run -p mt-eval -- gate`）
```

设计文档：`docs/`（29 章）｜全量规格：`spec/`｜任务与证据：`tasks/`｜21 屏设计稿：`design/`（含 `design/handoff/HANDOFF.md`）。

## 安全不变量（任何改动都不得放宽）

1. 非空字段的覆盖必须经过 `ConfirmedPatch`；歧义（分差不足/编码歧义/对齐不唯一）永不自动写。
2. 写入原子化：copy → modify → atomic replace → verify；journal `prepared → swapped → done/aborted`，崩溃可恢复。
3. 删除只进回收区；回收区恢复不覆盖现有文件（重名加后缀）。
4. 版本超限是**删除**旧版本（不归档），保留 20 条。
5. 导入默认仅填空；覆盖需二次确认。
6. CSV 导出防公式注入（`=+-@` 前缀加 `'`）。

## 开发

```powershell
# 后端（容器里跑，C 依赖齐全）
powershell -ExecutionPolicy Bypass -File scripts/ctest.ps1 mt-server

# 前端
cd web; npm run build            # tsc + vite
# 注意：esbuild 在沙箱下需要项目内 TMP
$env:TMP="D:\workspace\music-tagger\web\.tmp"; $env:TEMP=$env:TMP

# 金标门禁 / 版本一致性
cargo run -p mt-eval -- gate
powershell -ExecutionPolicy Bypass -File scripts/check-versions.ps1
```

- CI：`.github/workflows/ci.yml`（fmt / clippy(-D warnings) / 三端 test / eval-gate / deny / web / docker healthz + tauri-linux）。
- 发布：`.github/workflows/release.yml`（tag `v*` → 三端安装包 draft release + ghcr 镜像）。
- 前端与设计稿逐屏比对用 `compare_design`（验收线 <3%）；交互回归用 ego-browser / Playwright。

## 已知限制（持续收敛）

- **WMA 不支持**：lofty 0.22 没有 WMA(ASF) 解析，`.wma` 会被扫描跳过并在报告计入「未读」；真实库里有 434 个 wma，需要换 tag 引擎或转码
- 桌面窗口内点击验收必须在真实桌面做（沙箱 WebView2 IPC 受限），见 `docs/SC9-DESKTOP.md`

- Tauri 窗口与托盘、i18n 词典尚未在真实窗口里验收（见 T47 待办）；Linux 打包需 `libwebkit2gtk-4.1`。
- `tag` 表缺 `isrc`/`mbid` 列（设计有、schema 漏），已记入 M7；导出字段暂不含这两项。
- golden v1 首批 15 张，300 张按 README 的节奏扩充；歧义样例（review/none）待补。
- 自动更新已预留配置位（`bundle`），签名密钥与 updater 插件在 M8 接。

## 许可

MIT（见各 crate 元数据）。
