# 桌面端排错

## 改路径失败（HTTP 409）或提示嵌套根 / 已经注册过了

先看界面展示的后端 `message`：它会说清撞了哪个库的哪个根，以及该怎么改。

- 同一库或其它库的根不能相同，也不能互为父/子目录（会重复扫描同一批文件）。
- **换盘符**（如 `X:\music` → `Y:\music`）、**目录搬迁**（包括搬进旧根的子目录
  或父目录）、只改大小写 / 斜杠方向 / 尾部 `\` 都是允许的；改完曲目记录保留并自动重扫。
- 0.2.4 及更早版本有两个问题：改变盘符会被误判成「已经注册过了」（路径比较丢掉了
  盘符与 UNC 前缀），且界面只显示 `HTTP 409`、丢掉了后端的原因。升级到包含本修复的
  版本后，前端会直接展示后端 `message`。
- 如果仍被拒，检查目标路径是否与**另一个**已注册根重叠（包括其它库的根）；
  按提示改选并列目录，或先移除/修改冲突的那个根。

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

## 安全软件按「程序所在位置」拦截（Windows 上最常见的一种）

**症状**：

- 装不上：「NSIS Error: Error writing temporary file. Make sure your temp folder is valid.」
- 装上了但打不开：窗口显示「无法访问此页面 / 127.0.0.1 拒绝连接」
- 或者应用直接没了窗口、控制台报 `sqlite 错误: unable to open database file`
- 或者 `WebView2 error: HRESULT(0x800700AA) 请求的资源在使用中`

**根因**：某些杀软（联想电脑管家 + 火绒引擎，或 Defender 受控文件夹访问）会拦
**未签名程序**往 `%LOCALAPPDATA%` / `%TEMP%` 写文件，而且**按程序所在位置判断**：

| 程序放在哪 | 能不能写 AppData / Temp |
|---|---|
| `<LOCAL_WORK>\...`（工作区、构建目录） | ❌ 被拦 |
| `C:\Users\<用户名>\Downloads` | ✅ |
| `%LOCALAPPDATA%\Programs` | ✅ |
| `%LOCALAPPDATA%\Music Shelf` | ✅ |

同一个可执行文件换个位置就正常 —— 所以**安装包和程序都要放在普通用户目录下**，
不要从工作区直接双击运行。

**怎么办**：

1. 把安装包挪到 `Downloads` 再双击（NSIS/MSI 都会被放行）；
2. 已装好的程序要放在 `%LOCALAPPDATA%\Music Shelf\` 这类正常位置；
3. 实在要放别处，给程序加信任：杀软的白名单/信任区，或 Defender 的
   `Add-MpPreference -ControlledFolderAccessAllowedApplications -FilePath "<exe>"`；
4. 数据目录要换地方：设环境变量 `MT_DATA_DIR=D:\MusicShelfData`（应用会读它）。

**判断是不是这个原因**：用仓库里的诊断工具直接开一次库——

```bash
cargo run -p mt-db --example probe_open -- "$env:LOCALAPPDATA/MusicShelf/music-shelf.db"
# 同一个文件：程序在 <LOCAL_WORK> 下跑 -> 打开失败
# 程序拷到 %LOCALAPPDATA% 下跑 -> 打开成功 -> 就是位置被拦
```

## 装上了但打不开：先看兜底错误页

0.2.3 起，内嵌服务起不来时，应用会在同一个端口起一个**兜底错误页**，
直接写明失败原因（路径、errno）和处理办法。注意：

- 兜底页**只在应用运行时存在**（它顶替了应用自己的服务）；
- 用浏览器访问 `http://127.0.0.1:18081/` 时如果显示「拒绝连接」，
  说明**应用根本没在运行**，不是兜底页的问题；
- 0.2.2 没有兜底页，只会显示「无法访问此页面」。

## 数据目录在哪

| 平台 | 路径 |
|---|---|
| Windows | `%LOCALAPPDATA%\MusicShelf` |
| Linux | `~/.local/share/MusicShelf` |
| macOS | `~/Library/Application Support/MusicShelf` |

音乐库**只读**挂载时应用会自动降级成只读模式（不写标签），日志里会有
`音乐目录不可写，自动降级为只读模式`。

## 大库点「整理归档」预览很慢，期间整站像卡住

**症状**：曲库有数万到十万首时打开「整理归档」，预演要几十秒到几分钟；期间曲库、
任务中心、`/healthz` 都超时，页面像死了一样。

**原因（已修复）**：旧实现 `POST /api/organize/plan` 在计算期间一直握着全局数据库
互斥锁，所有 `db.lock()` 接口跟着排队。现在预演改用独立只读连接（WAL 多连接可读）
并整段放进 `spawn_blocking`，慢只慢这一条请求。等待期间整理页显示「正在预演…」和
「—」占位，不再显示 0 统计或「没有发现同名文件冲突」。

## 任务中心：重启后刮削任务同时显示「进行中」和「失败」

**症状**：任务总数 3 个，顶栏却数出「进行中 1 · 已完成 1 · 失败 2」；同一任务在
列表里出现两次；正在运行的任务详情还挂着「进程中断（启动清理）」。

**原因（已修复）**：进程重启时启动清理会把中断的 running 任务标成 failed 并写入
错误；worker 复用同一行继续写进度时，旧版本只改 status 不清 error，前端又把
`error` 非空也当作失败，于是同一任务被数两次。现在恢复运行 / 完成时会清空 error，
前端只按 status 归类，错误只在真正 `failed` 时展示。

## 首次使用 `/library` 只有一排「—/0」；手输未知地址整页空白

- 还没建任何音乐库时，曲库页现在显示空态与「添加音乐库」「导入曲目」「库与根」入口；
- 未知路径会落到外壳内的 404 页，并给出「返回曲库」/「回到首页」入口；
- 匹配页失败时只显示后端 `message`（没有 message 时显示 HTTP 状态），不再把原始
  JSON 响应体贴到界面上；不存在的曲目访问 `POST /api/match` 或
  `GET /api/tracks/{id}/cover/candidates` 现在返回 404「曲目不存在」
  （`GET /api/tracks/{id}` 原本就是 404）。
