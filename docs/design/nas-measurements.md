# NAS 实测（2026-11-24）：真实曲库端到端

> 环境：本机 Windows 跑 `mt-server`（release），曲库根
> `\\192.168.3.10\usbshare1\backup-20261121\music`，SMB 只读共享。
> 容器挂不了 UNC，所以改用本机二进制；扫描代码与容器完全一致。

## 1. 索引阶段（好消息）

`mt-cli scan --dir <NAS> --index-only`：

| 指标 | 数值 |
|---|---|
| 文件总数 | **114,738** |
| 音频文件 | **70,782** |
| 目录数 | **4,246** |
| 遍历耗时 | **109.3 s** |
| 首批可见延迟 | **82.5 s** |
| read_dir 累计 | 294,366 ms（平均每目录 **69.3 ms**） |

对照改造前（每文件一次 `stat`）：整库索引约 **61 分钟**。
现在 **109 秒**，约 33 倍。

服务端流式入库（边遍历边写库）做得更好：**首批数据 42.5 秒**就能在界面看到
（三次实测 42.6 / 45.6 / 42.5 秒）。

## 2. 读标签阶段（真正的瓶颈）

| 指标 | 数值 |
|---|---|
| 单文件读标签（SMB） | ~114 ms |
| 70,782 首串行推算 | **约 2 小时** |
| 实测（CLI 全量） | 45 分钟仍未结束 |

结论：**索引已经不是问题，读标签才是**。当前是串行读，SMB 上每文件一次网络往返，
必须并行化（或改成后台持续补读，让用户先看数据再慢慢补标签——
后者其实已经是设计的一部分，但"补完"要能控制在可接受时间）。

## 3. 这一轮发现并修掉的 bug

| # | 现象 | 根因 | 修复 |
|---|---|---|---|
| 1 | 任务进度永远 `0/0`，哪怕已入库 6 万首 | 遍历进度只在 **condvar 等待超时**时才回调；遍历活跃时 worker 不停 notify，主循环几乎不超时 → 进度几乎从不回报 | 改成每轮循环都按时间判断（≤900ms 一次） |
| 2 | 同上 | worker 攒够 64 个文件就交给主线程，但**计数只在 worker 退出时**才累加 → 整段遍历 `seen` 恒为 0 | 交接文件时同步移交计数（`guard.seen += local_seen; local_seen = 0`），并加单测守不变量 |
| 3 | 进度/消息可能永久写不进去 | `JobCtx` 用 `if let Ok(conn) = self.db.lock()`：std Mutex 一旦被毒化，**静默跳过**写入 | 全部改成 `unwrap_or_else(|e| e.into_inner())`（与 API 侧一致） |
| 4 | 新库建不起来：`duplicate column name: isrc` | M5 已加过 `isrc`，M19 又加一次 | 删掉 M19 里重复的那行 |
| 5 | 编译失败：`TagSet` 缺 15 个字段 | 并行改动加了字段，某处字面量没跟上 | 补 `..Default::default()` |
| 6 | 服务端在 NAS 扫描期间**静默死亡**（无 panic、无 stderr、无事件日志） | 工作线程栈：Rust 默认 **2 MiB**；Windows 上栈溢出是静默终止进程 | 后台线程统一给 64 MiB 栈 |

## 4. 未解决：服务端仍会静默死亡

修完栈之后仍然偶发（有过一次跑满 400 秒，也有几次几十秒就死）。已排除：

- **不是 Rust panic**：stderr 空、无 `thread ... panicked` 输出
- **不是指纹 worker**：`MT_NO_WORKERS=all` 关掉后照样死
- **不是单纯栈大小**：16 MiB 不够，64 MiB 有时能活 400 秒、有时几十秒就死
- **CLI 用同一套扫描代码不会死**（index-only 完整跑完 109 秒）

剩余差异：服务端在 tokio 运行时里跑、并发写 DB、且有 HTTP 请求同时读库。
下一步建议：

1. 用 `procdump -ma -e` 抓崩溃转储（能直接看出是 access violation 还是别的）
2. 或在可疑位置加 `std::panic::set_hook` + `catch_unwind`，把 panic 落到日志文件
3. 若确认是原生库（lofty / chromaprint）→ 把读标签/指纹放进**子进程**，崩了只死子进程

## 5. 复现脚本

- `target/nas-lib.mjs`：建/清理 NAS 曲库
- `target/nas-lifecycle.mjs`：扫描 → 等首批可见 → 暂停 → 恢复 → 取消
- `target/nas-pause2.mjs`：暂停的严谨采样（等待生效后两次采样对比）
- 启动方式（服务端必须与测试脚本在**同一个** shell 里，否则会被回收）：

```powershell
$env:MT_PASSWORD = "music"
Start-Process -FilePath "C:\mtt\release\mt-server.exe" `
  -ArgumentList '--bind','127.0.0.1:8093','--data','<data>','--dist','web\dist' `
  -RedirectStandardOutput '<out>.log' -RedirectStandardError '<err>.log' -WindowStyle Hidden
```
