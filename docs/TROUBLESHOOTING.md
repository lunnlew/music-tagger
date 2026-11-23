# 桌面端排错

## 装完启动是「找不到此 127.0.0.1 页 / HTTP ERROR 404」

**症状**：安装后双击启动，窗口里是浏览器式的 404 页面（不是白屏，是明确写着
`找不到此 127.0.0.1 页`，地址是 `http://127.0.0.1:18081/`）。

**原因**：桌面端把前端交给**内嵌的 mt-server** 提供（`http://127.0.0.1:18081`，
这样 API 与页面同源，不用处理 `tauri://` 下的跨域）。0.2.2 及之前的安装包**没有
带上 `web/dist`**：

- `crates/mt-app/tauri.conf.json` 里没有 `bundle.resources`，安装包里没有前端文件；
- 运行时 `dist_dir()` 只会去找 `<exe 同级>/web/dist` 或工作目录下的 `web/dist`，
  安装后两处都不存在；
- mt-server 的静态资源 fallback 在 `dist/index.html` 不存在时**根本不注册**
  （见 `router_with_assets`），于是 `/` 直接 404。

**现在的做法**：桌面端不再依赖安装目录布局 —— Tauri 会把 `frontendDist` 编译进
二进制，运行时用 `asset_resolver()` 取出来交给内嵌服务：

| 场景 | 前端来源 |
|---|---|
| 桌面端（安装后 / 绿色版） | 二进制内嵌资源（`handle.asset_resolver()`） |
| 桌面端（开发） | Tauri dev 模式回落到 `frontendDist` 目录 |
| Docker / 服务端 | `--dist` 指定的磁盘目录 |

**怎么自检**（不用装就能验）：

```bash
MT_CHECK_ASSETS=1 ./target/release/mt-app
# 正常输出：
#   ASSETS index.html = Some(1234)
#   ASSETS /index.html = Some(1234)
#   ASSETS_OK
# 取不到时输出 ASSETS_MISSING 并以退出码 1 结束
```

发布流水线里已经加了这一步（`release.yml` 的 `verify embedded frontend assets`），
以后再出现「装了没页面」会在发版前就被拦下。

### 构建端的关键前提：`custom-protocol` feature

Tauri 靠 **tauri crate 的 `custom-protocol` feature** 区分生产和开发
（`tauri/build.rs` 里 `dev = !custom_protocol`）。不带这个 feature 的构建**不会把
前端编进二进制**，资源表是空的：

```bash
# 正确（等价于 tauri build / tauri-action 的行为）
cargo build --release -p mt-app --features custom-protocol

# 错误：资源表为空，装完启动 404
cargo build --release -p mt-app
```

`crates/mt-app/Cargo.toml` 里已声明：

```toml
[features]
custom-protocol = ["tauri/custom-protocol"]
```

**如果还是白屏**：

1. 看看是不是端口被占：内嵌服务固定监听 `127.0.0.1:18081`，被别的程序占了就会
   起不来（窗口会显示「无法连接」而不是 404）。关掉占用者，或改 `mt-app` 里的
   `EMBED_PORT`。
2. 看日志：启动时的 `embedded mt-server failed: ...` 会打在标准错误里。
3. 用 `MT_CHECK_ASSETS=1` 确认二进制里到底有没有前端。

## 数据目录在哪

| 平台 | 路径 |
|---|---|
| Windows | `%LOCALAPPDATA%\MusicShelf` |
| Linux | `~/.local/share/MusicShelf` |
| macOS | `~/Library/Application Support/MusicShelf` |

音乐库**只读**挂载时应用会自动降级成只读模式（不写标签），日志里会有
`音乐目录不可写，自动降级为只读模式`。
