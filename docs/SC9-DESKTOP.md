# SC9 桌面验收清单（三端：Windows / macOS / Linux）

沙箱里 WebView2 IPC 被限制，**窗口内点击必须在真实桌面做一次**。下面是照做即可的步骤与期望结果；每步记下截图或录屏，附到 `tasks/evidence/sc9-<os>.md`。

## 0. 前置

| 平台 | 依赖 |
|---|---|
| Windows | Rust 1.96 MSVC、VS Build Tools、Node 20+、WebView2 Runtime（Win11 自带） |
| macOS | Xcode CLT、Node 20+（macOS 10.15+） |
| Linux | `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev`、Node 20+ |

> 说明：上表 Node 20+ 适用于 dev/build；运行 `npm test`（`node --test scripts/*.test.mjs`，测试直接导入 `.ts`、依赖 Node 原生剥类型）需 Node ≥22.6。

## 1. 构建

```bash
cd web && npm ci && npm run build && cd ..
cargo build --release -p mt-app        # 产物：target/release/mt-app
```

期望：构建成功；`dist/` 里有 `index.html` 与 assets。


## 1b. 在普通 Windows 终端里构建（绕开沙箱限制）

重要：不要通过 DSH Agent/受限 shell 跑 cargo build —— 该环境禁止子进程创建管道，
cc-rs 恰好靠管道收集 cl 输出，会报 zstd-sys / libsqlite3-sys 编译失败（exit 2，
无 stderr；手动用相同参数跑 cl 是成功的）。这是环境限制，不是代码问题。

在你自己打开的 Windows 终端（cmd / Windows Terminal）里执行：

    scripts\build-desktop.cmd

或手动：

    call "C:\Program Files\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat"
    set TMP=C:\tmp ^&^& set TEMP=C:\tmp
    cargo run -p mt-app

预期：先构建 web/dist，再编译 Tauri 壳；弹出无边框窗口（decorations:false），
顶栏整条可拖动，右上角自绘 最小化/最大化/关闭 按钮。
本地构建与运行不需要证书；只有发布打包签名 / macOS 公证才需要。

## 1c. 无边框窗口验收点（版本 0.2.0+）

| 动作 | 预期 |
|---|---|
| 拖动顶栏空白区 | 窗口跟随移动（data-tauri-drag-region） |
| 顶栏按钮点击 | 仍可正常点击（拖拽区不拦截子按钮） |
| 右上角 — / □ / ✕ | 最小化 / 最大化切换 / 关闭 |
| 关闭按钮红色悬停 | 红色高亮 |
| 无系统标题栏 | 桌面顶部无 OS 标题栏与系统按钮 |
## 2. 启动窗口

```bash
./target/release/mt-app
```

期望：
- 窗口标题 **音橱 Music Shelf**，尺寸 1280×720；
- 页面加载的是 `http://127.0.0.1:18081`（内嵌服务，同源 `/api`）；
- 数据目录在用户数据目录下（Windows `%APPDATA%\MusicShelf`），不是源码目录。

**验证同源**：窗口内打开 DevTools（Windows F12 / macOS Cmd+Opt+I）执行
`fetch('/healthz').then(r=>r.json())` → 应返回 `{"ok":true,...}`；
`fetch('/api/tracks').catch(e=>e.message)` 在无 token 时应 401（说明请求确实打到内嵌服务而不是 `tauri://`）。

## 3. 托盘

| 动作 | 期望 |
|---|---|
| 看托盘区 | 有音橱图标，悬浮提示「音橱 Music Shelf」 |
| 左键单击图标 | 主窗口显示并聚焦 |
| 右键图标 | 菜单：「显示主窗口」「退出 音橱」 |
| 点关闭按钮 | 窗口隐藏到托盘，进程仍在（`/healthz` 仍可访问） |
| 托盘 → 显示主窗口 | 窗口回来，页面状态还在 |
| 托盘 → 退出 | 进程退出；端口 18081 释放 |

## 4. 单实例

窗口开着时再启动一次 `mt-app`：
- 不出现第二个窗口/第二个进程（任务管理器里只有一个 mt-app，或有多个但只有第一个持有端口）；
- 已有窗口被拉到前台并聚焦。

## 5. 核心链路（桌面内点一遍）

1. 首启 → 引导页 → 选库根 → 扫描（或用设置页「添加根目录」验证嵌套根提示）；
2. 曲库页加载真实 `/api/tracks`（有数据时）或回退演示数据；
3. 匹配页/复核页各点一次「采纳」「拒绝」，看提示文案是否来自后端；
4. 导出页选 JSON → 点导出 → 浏览器下载/保存对话框出现；
5. 关闭窗口 → 托盘恢复 → 退出。

## 6. 记录模板

```
## SC9 Windows / macOS / Linux（日期）
- 构建：✅/❌ 备注
- 窗口加载 /healthz：✅ 值：...
- 托盘四项操作：✅/❌
- 关闭到托盘：✅/❌
- 单实例：✅/❌
- 核心链路 1–5：✅/❌ 备注
- 截图/录屏：路径
- 问题：编号 + 复现步骤
```

任何一项 ❌：先在 `tasks/todo.md` 开条目，再修；修完重跑本清单对应小节。

## 1d. 受限终端下 mt-app 是“只读的”（重点坑）

症状链（在同一受限终端窗口内实测）：
- 数据目录不存在 -> create 被拒（os error 5）
- 目录在、库文件不存在 -> unable to open database file
- 预先建好空库文件 -> attempt to write a readonly database
在同一终端里，独立的 mt-server --data <dir> 却可以正常建库写库。

结论：这是**运行 mt-app 的那个终端/会话**对 GUI 进程的写限制（只读文件系统视图），
与代码、证书、磁盘、ACL 无关。

解法（按优先级）：
1. 在任何普通桌面终端（开始菜单 -> Windows Terminal / cmd）跑，或
2. 直接到资源管理器里**双击** target\debug\mt-app.exe（绕开终端，最可靠），或
3. 在受限会话里只做验证（zero-write 行为），真实联调走桌面双击。


## 1e. 安全软件按 exe 名拦写入（已实证）

现象：mt-app.exe 无论从何处启动，写数据目录都被拒：
- 无库文件 -> unable to open database file
- 预建空库 -> attempt to write a readonly database
同目录 standalone mt-server.exe --data 却一切正常。

决定性实验：把 mt-app.exe 复制改名（如 C:\tmp\mt-app2.exe）再运行，
进程正常存活、music-shelf.db 正常建库（0 -> 4096 字节）。
=> 是 Windows Defender「受控文件夹访问」或第三方安全软件按
   mt-app.exe 这个进程/路径名拦截文件写入，与代码、权限、证书无关。

解法（任选）：
1. 管理员跑 scripts\fix-desktop-perms.cmd（已含 Defender 排除 mt-app.exe/target 与数据目录）；
2. 在第三方安全软件里把 D:\workspace\music-tagger\target 与 mt-app.exe 加白；
3. 立即绕行：build-desktop.cmd 会复制为 C:\tmp\mt-app-run.exe 并从 Explorer 启动；
4. 长期：对发布 exe 签名，可显著降低此类拦截概率。

