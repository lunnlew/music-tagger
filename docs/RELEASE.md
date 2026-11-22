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
- **自动更新签名未接**：需要生成 Tauri updater 密钥并把公钥写进 `tauri.conf.json`，私钥进 CI secret；未接前不做静默升级。
- **macOS 公证**：需要 Apple Developer 证书；当前产物可自用不可分发。
- **桌面窗口点击验收**：沙箱 WebView2 IPC 受限，必须在真实桌面按 `docs/SC9-DESKTOP.md` 执行。

## 回滚
- 镜像：`docker pull ghcr.io/.../music-tagger:<上一个 tag>` 后重起；
- 桌面：安装旧版安装包；数据库向下兼容依赖「迁移前自动备份 `*.db.bak-vN`」，必要时用它恢复。
