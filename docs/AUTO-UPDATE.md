# 自动更新（GitHub Releases）

服务端/网页版没有自动更新通道；**只有桌面壳（Tauri）** 走这条链路。

## 工作原理

```
应用启动/点「检查更新」
      │
      ▼
GET https://github.com/lunnlew/music-tagger/releases/latest/download/latest.json
      │  （CI 用 tauri-action 生成，含各平台包地址 + minisign 签名）
      ▼
校验签名（公钥硬编码在 crates/mt-app/tauri.conf.json 的 plugins.updater.pubkey）
      │
      ▼
用户点「下载并安装」→ 下载 → 验签 → 安装 → 自动重启
```

- **不会静默升级**：必须用户点按钮。
- 验签失败一律拒绝安装。
- 版本比较在 `mt_core::version_is_newer`：同版本不提示；版本号解析不出来也**不提示**（宁可漏报不误报）。

## 代码位置

| 内容 | 位置 |
|---|---|
| 清单地址 / 公钥 / 安装模式 | `crates/mt-app/tauri.conf.json` → `plugins.updater` |
| 检查/安装命令 | `crates/mt-app/src/updater.rs`（`check_update` / `install_update`） |
| 版本比较（带单测） | `crates/mt-core/src/version.rs` |
| 界面入口 | 设置 → 常规 → 「关于更新」卡片（仅桌面壳显示按钮） |
| 发布流水线 | `.github/workflows/release.yml`（tauri-action + 签名密钥） |

## 一次性设置：私钥

签名私钥**不进仓库**，只放 GitHub Actions secret。

### 密钥长什么样（重点：两层 base64）

minisign 的密钥是**两行文本文件**，而 Tauri 的 CLI/插件都要求这些文本再**整体 base64 一次**：

```
私钥文件（2 行）：
  untrusted comment: rsign encrypted secret key
  RWRTY0Iy...（212 字符）

secret 里放的是：base64(上面整个 2 行文件，含换行)   → 约 344 字符
```

同理：

```
公钥文件（2 行）：
  untrusted comment: minisign public key: <16 位 HEX>
  RWTX...（56 字符）

tauri.conf.json 的 plugins.updater.pubkey 放的是：base64(上面整个 2 行文件)   → 152 字符
```

**千万不要**把裸的 `RW...` 行直接放进 pubkey 或 secret：
base64 解码出的是二进制（不是 UTF-8 文本），CI 会报
`failed to convert base64 to utf8: invalid utf-8 sequence of 1 bytes from index 2`。

> 注释里的 "encrypted" 是密钥文件的固定措辞，但它确实带密码——
> 所以必须同时配 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，
> 否则签名工具会尝试**交互式**索要密码，在 CI 里直接失败。

### 本项目当前的密钥

| | 位置 |
|---|---|
| 私钥（两行） | `%LOCALAPPDATA%\MusicShelf\updater-private.key`（仓库外备份） |
| 密码 | `%LOCALAPPDATA%\MusicShelf\updater-password.txt` |
| 公钥 | `crates/mt-app/tauri.conf.json` → `plugins.updater.pubkey`（base64 单行，56 字符） |

GitHub secrets（已设置）：

- `TAURI_SIGNING_PRIVATE_KEY` = **整份私钥文件内容（含注释行）**
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` = 密码

重新设置：

```powershell
$dir = "$env:LOCALAPPDATA\MusicShelf"
gh secret set TAURI_SIGNING_PRIVATE_KEY          --repo lunnlew/music-tagger --body (Get-Content "$dir\updater-private.key" -Raw).Trim()
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo lunnlew/music-tagger --body (Get-Content "$dir\updater-password.txt" -Raw).Trim()
```

> **丢私钥或密码 = 再也签不出能自动升级的包**。老版本会拒装新包（验签失败），
> 用户只能手动下载安装一次。请把这两个文件一起备份到密码管理器。

### 已验证的输入形态（2026-11-23，minisign 0.7.9 实测）

| 形态 | 结果 |
|---|---|
| 私钥 secret = base64(私钥文件全文) | ✅ 构建签名成功（实测，2026-11-23 v0.2.1） |
| 私钥 secret = 私钥原文 | ❌ 报告 `failed to decode base64 key: Invalid symbol 32`（空格在第 9 位） |
| 公钥 = base64(公钥文件全文) | ✅ CLI/运行时插件都接受 |
| 公钥 = 裸 `RW...` | ❌ `invalid utf-8 sequence of 1 bytes from index 2` |
| 私钥 base64 但缺密码 secret | ❌ 交互式索要密码 / 解不开 |
| 丢公钥/私钥配对 | ❌ 用户手机上更新验签失败拒装 |

> 2026-11-23 排错实录：第一次发布三端全挂，就是这两层 base64 的坑——
> 私钥塞了原文（空格炸了）、公钥塞了裸行（二进制不是 UTF-8）。

## 发布流程

```bash
git tag v0.2.1
git push origin v0.2.1
```

CI 会：三端打包 → 用私钥签名 → 生成 `latest.json` 挂到 Release。
之后已安装的旧版本点「检查更新」就能看到 0.2.1。

> 版本号来源：`crates/mt-app/tauri.conf.json` 的 `version`，
> 由 `scripts/check-versions.ps1` 保证与 workspace / web 一致（CI 会校验）。

## 重新生成密钥（谨慎）

```bash
# 需要 tauri CLI，或临时用 minisign 库生成同格式密钥
cargo tauri signer generate -w ~/.tauri/music-shelf.key
```

然后把新公钥（**base64 单行**，`to_base64()` 的结果）写回 `tauri.conf.json` 的 `plugins.updater.pubkey`，
把新私钥（**两行文本**，含注释行）与密码分别放进两个 secret。
**换密钥后，用旧密钥签名的版本无法自动升级到新版本**，需要用户手动安装一次。

## 本地自测

```bash
# 1) 起一个本地清单服务（把 latest.json 放这个目录）
npx http-server ./dist-manifest -p 8099

# 2) 临时把 tauri.conf.json 的 endpoints 指向 http://127.0.0.1:8099/latest.json
#    （只在本机调试时改，别提交）

# 3) 把版本号改小一号构建，装上去点「检查更新」
```

注意：`latest.json` 里的签名必须与 `pubkey` 配对，手写假清单会在验签阶段被拒——
这条路径就是用来验证「假清单进不来」的。

## 已知限制：仓库是私有的，更新通道暂不可用（2026-11-23）

当前仓库是 **private**，这直接决定了自动更新能不能用：

| 请求 | 结果 |
|---|---|
| 匿名访问 `github.com/.../releases/tag/v0.2.1` | **404** |
| 匿名访问 `.../releases/latest/download/latest.json` | **404** |
| 用 token 访问路径式下载 | **404**（HTML 端点不认 Bearer） |
| 用 token 访问 API asset 端点 | 200 ✅ |

桌面应用是匿名请求的，因此**私有仓库下的 GitHub Releases 不能作为更新通道**。
v0.2.1 的产物、`latest.json`、签名本身都是正确的（已用配置公钥做过 Ed25519 验签），
只是应用取不到。

### 决定（用户，2026-11-23）

> 「不用处理，等后续可能放开」

因此**不做改动**：配置里的 endpoint 保持 GitHub 原样。
一旦仓库转为 public（或另开一个 public 的 releases-only 仓库并把 endpoint 指过去），
这条链路会立刻生效——**不需要改代码、不需要重发版**（已发布版本里烧的 URL 到时候就通了）。

### 如果以后要放开，检查清单

1. 仓库 Settings → 改成 public（或建 public 的 releases-only 仓库 + PAT，把 tauri-action 的 release 发到那边）
2. 确认 `latest.json` 能匿名取到：`curl -L .../releases/latest/download/latest.json` 返回 200
3. 用旧版本装一次，点「检查更新」，应看到版本号
4. 装完在设置页确认版本变了（验签失败会明确报错，不会静默装坏包）

## 已知限制二：前端不是从 Tauri 协议加载，插件 API 不可用（2026-11-25）

这一条跟「仓库私有」是**两件独立的事**，就算仓库转公开也还在。

### 现象

- 应用内「检查更新」按钮点了没反应（与标题栏三个窗口按钮同样的症状）
- 前端任何 Tauri 插件能力都用不了（updater / 单实例通知 / 托盘交互等）

### 根因

桌面端把前端交给**内嵌的 mt-server** 提供，窗口加载的是
`http://127.0.0.1:18081`：

```
crates/mt-app/tauri.conf.json
  app.windows[0].url = "http://127.0.0.1:18081"
```

这样做的初衷是**同源**：页面与 API 同源，不用处理 CORS，也不用处理
`tauri://` 协议下的跨域。代价是**这个页面的 origin 不是 Tauri 自己的协议**，
于是：

- Tauri 的 IPC 桥虽然会注入（所以 `__TAURI_INTERNALS__` 存在，
  前端也会据此渲染「桌面端专属」控件），但**插件 API 的调用会被按来源拒掉**；
- 表现就是「控件在、调用发不出去、也没有任何报错」——极难自查。

已经在 `crates/mt-app/capabilities/default.json` 里声明了
`remote.urls: ["http://127.0.0.1:18081"]`，**单靠它没解决问题**；
实测（2026-11-25）窗口按钮依然不响应。

### 已经绕过去的那一半：窗口按钮（已修）

窗口操作不需要插件，改为**同源 HTTP**：

```
POST /__app/window/{minimize|maximize|close}
  -> mt-server 调宿主回调 -> mt-app 用 Tauri 窗口 API 执行
```

实现见 `crates/mt-server/src/lib.rs`（`WindowControl` / `router_with_hooks`）、
`crates/mt-app/src/main.rs`、`web/src/components/Appbar.tsx`；
单测 `window_control_endpoint_calls_host_hook`。

### 还欠的一半：更新检查（待办 T86）

要真正用上 Tauri 的 updater 插件，只有两条路：

**路线 A：前端改从 Tauri 协议加载**（更正的做法）

- 窗口去掉显式 `url`，改由 `frontendDist` 提供（`tauri://localhost`）
- 前端 API 改成绝对地址：`http://127.0.0.1:18081`（`window.__MT_BASE__` 已支持）
- 服务端为该 origin 开 CORS（含 `Access-Control-Allow-Credentials`，因为登录态是 cookie）
- 好处：IPC、插件 API、`__TAURI_INTERNALS__` 全部按官方姿势工作，以后加插件不用再绕
- 代价：动前端 API 基址 + 服务端 CORS + 登录 cookie 的跨域策略；要做回归（登录、扫描、写标签）

**路线 B：更新检查不走插件，改成自建通道**

- 应用内「检查更新」改成调用后端接口，后端带 token 去 GitHub API 拉 Release
- 下载与验签仍在 Rust 侧做（minisign 公钥已有），只是不走 Tauri updater 插件
- 好处：不碰前端 origin，改动面小
- 代价：自己实现「下载 + 替换 + 重启」，比插件重；且仍是私有仓库就取不到（见上一节）

**已按路线 A 落地（2026-11-25，T86）**：窗口去掉显式 url（前端由 Tauri 协议提供）、
API 基址走绝对地址、服务端开 CORS（单测盯着）、桌面端切 HashRouter。
实测：IPC 通了（invoke 返回 IPC_OK）、DOM 层点最小化按钮窗口真的最小化、
CORS 预检与放行正常。窗口按钮因此改回 Tauri 命令为主、HTTP 端点兜底。

### 验收标准（做的时候照这个验）

1. `window.__TAURI_INTERNALS__` 在页面里可用，且 `invoke('plugin:app|version')` 能返回版本
2. 「检查更新」在有新版本时能看到版本号，没有时明确说「已是最新」
3. 验签失败的包被拒（不能装坏包）
4. 登录态在跨域改造后仍然有效（刷新不掉线）
5. 标题栏三按钮仍工作（别把刚修好的东西改回去）

## 已知限制

- 只有桌面壳能自动更新；服务端镜像靠 `docker pull`。
- Windows 安装模式设为 `passive`（不弹 UAC 交互向导，装完提示重启）。
- 构建仍未做代码签名（Windows SmartScreen / macOS Gatekeeper 会提示），
  自动更新与代码签名是两件事：前者已做（minisign），后者需要证书。
