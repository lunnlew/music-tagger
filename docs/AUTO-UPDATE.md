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

1. 本机已生成本项目的密钥对（`minisign` 格式）：

   ```
   target/updater/privkey.txt   ← 私钥（base64，作为 secret 的值）
   target/updater/pubkey.txt    ← 公钥（已写入 tauri.conf.json）
   ```

   > `target/` 会被 `cargo clean` 清掉。**请把 `privkey.txt` 复制到仓库外的地方保存**
   > （例如 `%LOCALAPPDATA%\MusicShelf\updater.key`），丢了就只能重新生成密钥，
   > 代价是：老版本无法自动更新，用户需要手动装一次新包。

2. 写入仓库 secret（也可在 GitHub 网页 Settings → Secrets 里加）：

   ```powershell
   # 需要 gh 已登录
   gh secret set TAURI_SIGNING_PRIVATE_KEY --repo lunnlew/music-tagger --body (Get-Content target/updater/privkey.txt -Raw).Trim()
   ```

   如果私钥带密码，再加一个 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。

3. 确认 `tauri.conf.json` 里的 `pubkey` 与私钥配对（本次已写入，长度 56 字符，`RWQ...` 开头）。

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

然后把新公钥写回 `tauri.conf.json` 的 `plugins.updater.pubkey`，把新私钥放进 secret。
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

## 已知限制

- 只有桌面壳能自动更新；服务端镜像靠 `docker pull`。
- Windows 安装模式设为 `passive`（不弹 UAC 交互向导，装完提示重启）。
- 构建仍未做代码签名（Windows SmartScreen / macOS Gatekeeper 会提示），
  自动更新与代码签名是两件事：前者已做（minisign），后者需要证书。
