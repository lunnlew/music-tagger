# SC9 桌面验收清单（三端：Windows / macOS / Linux）

沙箱里 WebView2 IPC 被限制，**窗口内点击必须在真实桌面做一次**。下面是照做即可的步骤与期望结果；每步记下截图或录屏，附到 `tasks/evidence/sc9-<os>.md`。

## 0. 前置

| 平台 | 依赖 |
|---|---|
| Windows | Rust 1.96 MSVC、VS Build Tools、Node 20+、WebView2 Runtime（Win11 自带） |
| macOS | Xcode CLT、Node 20+（macOS 10.15+） |
| Linux | `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev`、Node 20+ |

## 1. 构建

```bash
cd web && npm ci && npm run build && cd ..
cargo build --release -p mt-app        # 产物：target/release/mt-app
```

期望：构建成功；`dist/` 里有 `index.html` 与 assets。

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
