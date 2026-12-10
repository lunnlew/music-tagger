# 发布流程（M8）

## 版本号
三处必须一致，任一改了三处一起改：
- `Cargo.toml` 的 `[workspace.package] version`
- `crates/mt-app/tauri.conf.json` 的 `version`
- `web/package.json` / `web/package-lock.json` 的 `version`

门禁：`pwsh -File scripts/check-versions.ps1`（CI 的 `versions` job 也跑）。

## 发布前检查
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --exclude mt-app --all-targets -- -D warnings`（mt-app 由 `tauri-linux` job 单独跑）
3. `cargo test --workspace --exclude mt-app`
4. `cargo run -p mt-eval -- gate`（歧义误判必须 0）
5. `cd web && npm ci && npm run build`
6. 按 `docs/SMOKE.md` A–I 走一遍（D 写入安全一条不过就不发）
7. 桌面端按 `docs/SC9-DESKTOP.md` 三端各点一遍
8. `docs/ACCEPTANCE.md` SC1–SC11 全部可勾

## 本机（Windows）手动出包 —— 已验证跑通的流程

CI 只在打 tag 时跑（省额度），日常出包在开发机做。**唯一可靠入口**是
`scripts/tauri-build.ps1`（CLI 参数一大堆，手敲必错）：

```powershell
# 完整出包（含前端构建 + 签名）
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts\tauri-build.ps1
# 前端已经构建过，只要壳和安装包
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts\tauri-build.ps1 -SkipFrontend
```

产物（`target\release\bundle\`）：

| 文件 | 说明 |
|---|---|
| `nsis\Music Shelf_<ver>_x64-setup.exe` | 桌面安装包（推荐分发这个） |
| `msi\Music Shelf_<ver>_x64_en-US.msi` | WiX 版 |
| `*.sig` ×2 | Tauri updater 签名 |
| `latest.json` | 更新清单（`research/ego/gen_latest_json.py` 生成） |

### 签名密钥怎么喂（踩过 4 次坑才对）

- 变量名必须是 **`TAURI_SIGNING_PRIVATE_KEY`**（不是 `TAURI_PRIVATE_KEY`）。
- 值必须是 **整个密钥文件的 base64**（`[Convert]::ToBase64String([IO.File]::ReadAllBytes($keyFile))`），
  不是密钥原文，也不是密钥里的裸 base64 行：
  - 原文 → `Invalid symbol 32, offset 9`
  - 裸 base64 行 → `invalid utf-8 sequence of 1 bytes from index 6`
- 口令走 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，**读文件后必须 `Trim()`**
  （文件末尾的换行会让口令带上 `\r\n`）。
- 密钥在 `%LOCALAPPDATA%\MusicShelf\updater-private.key`；`scripts/tauri-build.ps1` 已封装上面全部细节。
- 出包后**独立验签**（不要只看构建日志说成功）：
  `python research/ego/verify_installer_sig.py` → 期望 `Ed25519 验签 True` + `key_id` 匹配。
  公钥 blob 是 42 字节（`ED` + keyid8 + pubkey32），公钥在 `[10:42]`。

### 出包后自查（30 秒，能挡掉「装完打不开」）

```powershell
$env:MT_CHECK_ASSETS = "1"; & target\release\mt-app.exe   # 期望 ASSETS total = 3 / ASSETS_OK
```
取不到会打印 `ASSETS_MISSING` 并以退出码 1 结束 —— 这时先查 `custom-protocol` feature
（见 `docs/TROUBLESHOOTING.md`「构建端的关键前提」），别急着发。

### 交付

把 `setup.exe` / `.msi` / `*.sig` / `latest.json` 拷到 `%USERPROFILE%\Downloads\MusicShelf-<ver>\`
再给用户 —— 工作区路径下的未签名二进制容易被安全软件拦（见 `docs/TROUBLESHOOTING.md`）。

## 构建环境的硬约束（本机 Win + Docker，踩过都记在这）

### 测试一律走容器

宿主**不能**编译 `rusqlite` 的 `sqlite3.c`（MSVC），所以：

```powershell
pwsh -File scripts\ctest.ps1 mt-server        # 单 crate
```

手工等价命令（要同时挂 registry 与 target 两个卷）：

```powershell
docker run --rm -v "D:/workspace/music-tagger:/app" `
  -v "mt-cargo-reg:/usr/local/cargo/registry" -v "mt-target:/target" `
  -e CARGO_TARGET_DIR=/target -w /app rust:1.96 `
  bash -lc 'export PATH=/usr/local/cargo/bin:/usr/bin:/bin:$PATH && cargo test -p mt-server'
```

- Docker Desktop 没起时 docker 会报 `npipe:////./pipe/dockerDesktopLinuxEngine ... cannot find the file`。
  启动 `C:\Program Files\Docker\Docker\Docker Desktop.exe` 后等 ~45 秒再用。
- 容器内产物写在 **`mt-target` 卷**里，**不是宿主 `target/`**；而且是 **Linux ELF，Windows 上跑不了**。
  想跑二进制必须在宿主编译。

### 宿主编译（只用来产出可运行的 Windows 二进制）

```powershell
Get-Process mt-server -EA SilentlyContinue | Stop-Process -Force
Remove-Item target\release\mt-server.exe -Force -EA SilentlyContinue   # 关键：先删
cargo build --release -p mt-server
```

- 不先删会遇到 `拒绝访问 (os error 5)`——链接阶段替换正在被占用/被安全软件盯着的 exe 失败。
- **不要换新的 `CARGO_TARGET_DIR`**（如 `target-alt`）：全新目录会让 `zstd-sys` 现编 C 代码，
  宿主 MSVC 编不过（`cl.exe` exit code 2）。复用现有 `target/` 的缓存才编得动。
- 宿主 `cargo build`（debug profile）同样会在 `zstd-sys` 上失败；**只为出 Windows 二进制时用 release**。
- `mt-server` 常驻会锁住自己的 exe：改完代码先杀进程再编。

### 用命令行起服务端（冒烟/验证）时的引号陷阱

`Start-Process -ArgumentList` 会按空格切分，路径里有空格（尤其中文目录名）会被拆碎，
报 `unexpected argument '29张' found`。必须传**一个带内嵌引号的字符串**：

```powershell
$music = '\\192.168.3.10\usbshare1\backup-20261121\music\02.周杰伦 29张 wma 320kbps (转存即听)'
$argsLine = '--bind 127.0.0.1:8690 --data target\smoke --music "' + $music + '" --read-only --dist web/dist'
Start-Process -FilePath "target\release\mt-server.exe" -ArgumentList $argsLine -WindowStyle Hidden
```

### PowerShell / 脚本层的坑（反复踩）

- PowerShell 5.1 **没有三元 `?:`，也没有 `??`**；写了会整条命令解析失败。
- `.ps1` 含中文注释必须存成 **UTF-8 with BOM**，否则解析报错。
- `python -c` / `node -e` 里塞多行中文 + 反斜杠（UNC 路径）极易被 shell 吃掉引号 →
  **写成 `.py` / `.mjs` 文件再执行**，别内联。
- `git commit -m "中文……」` 遇到中文标点会被 PowerShell 拆成非法路径（`Invalid path '/、'`）→
  把提交信息写进文件用 `git commit -F <file>`。
- `set /p` 与 `for /f` 读**没有结尾换行**的文件会静默拿到空值。

### 部署/自测的两个语义提醒

- 桌面端内嵌服务：**绑定端口之前不能做任何可能阻塞的工作**。真实事故：启动时同步遍历库根做
  回收区对账，`Path::exists()` 对离线的 `\\host\share\...` 会阻塞 60~70 秒 → 端口永不绑定 →
  窗口只有「无法连接本地服务（Failed to fetch）」。这类工作一律放后台 worker
  （见 `crates/mt-server/src/routes/infra.rs::reconcile_trash_roots`）。
- 修完桌面端行为，**必须**覆盖安装后从界面走一遍（`docs/verification/installed-app-e2e-nas.md`），
  只跑 `cargo test` 不算数：本轮 P0/P1（深链变下载、统计不刷新）都是接口对、界面错。

## 打标签
```bash
git tag -a v0.2.0 -m "v0.2.0"
git push origin v0.2.0
```
`release.yml` 触发：三端 bundle（wix/notarize/appimage+deb）+ `ghcr.io/<owner>/music-tagger:v0.2.0` 镜像。

## 产物
| 平台 | 文件 | 说明 |
|---|---|---|
| Windows | `.msi` | WebView2 缺失时按 `downloadBootstrapper` 引导 |
| macOS | `.dmg` | 未签名时需右键打开；正式发布需 notarize（T49 遗留） |
| Linux | `.AppImage` / `.deb` | deb 依赖 webkit2gtk-4.1 / appindicator |
| 容器 | `ghcr.io/.../music-tagger:v0.2.0` | 非 root，数据卷挂 `/data`，端口容器内 8080 |

## 已知遗留
- **自动更新**：签名链路已在本机跑通（`scripts/tauri-build.ps1` + 独立验签脚本），
  但**还没接到 CI**（私钥不能进仓库）；未接前不做静默升级，用安装包覆盖安装。
- **macOS 公证**：需要 Apple Developer 证书；当前产物可自用不可分发。
- **桌面窗口点击验收**：沙箱 WebView2 IPC 受限，必须在真实桌面按 `docs/SC9-DESKTOP.md` 执行。

## 回滚
- 镜像：`docker pull ghcr.io/.../music-tagger:<上一个 tag>` 后重起；
- 桌面：安装旧版安装包；数据库向下兼容依赖「迁移前自动备份 `*.db.bak-vN`」，必要时用它恢复。

### 安装器 exit code 2 = WebView2 引导包没下来（不是权限问题）

现象：`Music Shelf_*_setup.exe /S` 退出码 **2**，且 `%LOCALAPPDATA%\Music Shelf` 一个文件都不写；
换目录、先卸载再装、用 MSI 都一样。卸载日志里也看不出原因。

根因：`bundle.windows.webviewInstallMode` 是 `downloadBootstrapper`——安装器在**安装那一刻**
联网下载 WebView2 引导包。代理环境/离线机上这一步失败，NSIS 走 `.onInstFailed` → `SetErrorLevel 2`，
**在写文件之前就退出了**，所以看起来像"静默失败"。

对策（已采用）：改成 `embedBootstrapper`（引导包内嵌进安装包，安装包 +2MB，不再联网）；
`nsis.installMode` 保持 `currentUser` 以免 UAC（代价是装在 `%LOCALAPPDATA%\Music Shelf`）。

排查顺序：① 看退出码是不是 2；② 确认配置里是不是 `downloadBootstrapper`；③ 再怀疑权限。
