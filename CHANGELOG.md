# Changelog

## 未发布

### 界面：扫描结果显示「同名不同大小写的目录」

- 库页扫描完成提示后追加「· 库里有 N 对同名但大小写不同的目录（只算了一份）」；
- 任务中心的扫描结果多一格「重复目录」，只在 >0 时出现；
- 补 en / zh-hant 词典。

不加这个提示的话，「文件数比资源管理器少」永远是个谜。实测本库为 1
（`BEYOND` / `Beyond` 是同一个目录，遍历只算一份）。

### 标签读取：扫描不再整读文件

扫描原先对 ≤64 MB 的文件「整块读进内存」，一首 10~40 MB 的 flac 就要传几十 MB。
现在一律只读头（1 MB），**头里没标签才去读尾**（256 KB）：

- FLAC 元数据块、ID3v2、ASF Header 都在开头，绝大多数文件一次头读就结束；
- 兜底整读只在「解析失败」时触发，且排除 `NoTag`——那是「解析成功但没标签」，
  整读一遍也变不出标签（WMA 全是这种情况，白读几十 MB）；
- 新增等价性测试：头尾读法与整读在 fixtures 上必须给出完全一致的标签/格式/时长。

实测（真实 NAS 全库 70,772 音频）：标签阶段约 **42 首/秒**（整库约 28 分钟）。
再往上就是每文件 3 次 SMB 往返的地板（open / metadata / read），靠少读数据压不动了。

### 扫描报告：带出「同名不同大小写的目录」数

服务端扫描的 payload 里现在有 `case_aliases`（实测本库为 1，即 BEYOND / Beyond）。
之前只有 mt-cli 看得到，服务端一直是 0——`scan_streaming` 没把这个字段抄进统计。
界面可以据此提示「库里有 N 对同名不同大小写的目录（只算了一份）」，而不是静默少算。

### 无标签文件：按文件名/目录名推断（并标明来源）

很多文件转存时标签被剥掉了（本库抽样 400 个里 50 个无标签，周杰伦那批 wma
更是 434 个全空），但文件名和目录名里有信息。新增 `mt-core::infer`：

- 拆「艺术家 - 标题」，剥掉前导 `- ` 和名字两侧的连字符；
- 音轨号只认明确分隔符（`-` `.` `、` `_`）或「两位以内数字 + 空格」——
  真实翻车案例：乐队名 `163 braces` 被当成音轨号 163；
- 标题里残留的曲号也剥（`周杰伦 - 01.可爱女人`）；
- 副标题（`-《…》电影主题曲`、`- (Live)`）单独放 comment；
- 专辑取上一级目录，但「其他单曲」这类合集名不当专辑；
- 年份从 `(2019)` / `[1998]` / `2007.08.13 - 专辑名` 这类前缀里取；
  日期不会冒充歌手；
- 纯 ID 文件名（连续 10 位以上数字，如 `1754827482118493005_video.mp3`）
  直接放弃，避免把垃圾写进库；
- 拆不准宁可不拆：`屋顶-周杰伦_温岚.wma` 整体当标题，不瞎猜歌手。

推断结果带 `extras.InferredFrom = "filename"`——全库 SQL 靠它区分「真标签」和
「推断值」，刮削队列据此把它们挑出来。服务端原有的 `inferred_tags` 已合并到
这一份实现，不再有两套规则。

另有 `mt-cli infer --dir <root> [--sample N]` 只读预览：抽样读标签 → 报告多少
文件无标签、推断能填哪些字段、给出可采纳/不可采纳的例子，写库前先看规则准不准。

在真实 NAS（114,723 文件 / 70,772 音频 / 1.21 TB）上做只读验证后补的四项。

### 遍历：网络盘上不再静默丢文件

同一个库连跑三次，遍历到的文件数是 114,756 / 114,848 / 114,930——每次都不同。
三个叠加原因，都堵掉了：

1. `read_dir` 失败直接整目录跳过，且只在内部计数里、命令行看不见。
   现在：就地重试一次 → 排回队尾错峰重试（最多 4 轮）→ 收尾时单线程再补扫一轮；
   仍失败才记 `skipped`，并在命令行逐个列出。
2. `entries.flatten()` 把单条目录项错误静默吞掉（既不计数也不记 skip）。现在显式处理并记录。
3. 主循环只看 `active==0` 就退出，worker「先减计数、后交尾批」的空窗里会丢尾批。
   现在等所有 worker 收尾（`workers_done`）才退出。

### 重复目录：同一目录的大小写两种名字

库里同时有 `BEYOND` 和 `Beyond`，Windows 端解析到同一个目录：走两遍会**重复计数**
（多算 108 个文件），第二个名字下的子路径还会解析失败被当成「目录不可读」。
现在用 `same-file`（卷序列号 + 文件索引）判定是不是同一个目录，跳过重复的并记进
`skipped`；大小写敏感的服务端上两个目录确实不同，则都保留。

### 标签读取：WMA 可读 + 只读头尾

- **WMA/ASF**：`lofty` 0.22 的格式枚举里没有 ASF，WMA 一律报「No format could be
  determined」。新增 `mt-tagger/src/asf.rs`，解析 Header Object 下的 Content
  Description / Extended Content Description / File Properties。
  注：实测本库的 434 个 WMA **本身就没有标签**（ContentDescription 段长 2/2/0/0/0），
  读出来仍是空——不是解析失败，是文件里没写。
- **只读头尾**：标签只在文件头（FLAC 元数据 / ID3v2 / ASF Header）或文件尾（ID3v1
  128 字节）。改成读 1 MB 头 + 256 KB 尾，成本从 O(文件大小) 降到常数。
  实测 7.1 MB 的 wma：整读 578 ms → 头尾 127 ms（4.6 倍）；200 MB 稀疏文件的测试
  确认不会整读。扫描的大文件分支、服务端后台补标签、CLI 抽样都切到了这条路。

## 0.2.3 — 2026-11-24

修一个**装完打不开**的问题。

### 桌面端：启动后窗口是「找不到此 127.0.0.1 页 / HTTP ERROR 404」

根因有三层，缺一层都不会犯：

1. 安装包没带前端（`tauri.conf.json` 没有 `bundle.resources`）；
2. 运行时只找 `<exe 同级>/web/dist` 或工作目录下的 `web/dist`，安装后两处都不存在；
3. 内嵌服务的静态资源 fallback 在 `dist/index.html` 不存在时**整个不注册**，于是 `/` 直接 404。

改法：桌面端不再依赖安装目录布局 —— Tauri 本来就会把 `frontendDist` 编进二进制，
运行时用 `asset_resolver()` 取出来交给内嵌服务。

- mt-server：新增 `AssetProvider`（宿主注入的内存资源）与 `router_with_assets` /
  `run_server_with_assets`；磁盘目录仍可用于 Docker / 开发
- mt-app：内嵌资源交给内嵌服务；窗口比 `setup()` 先创建，第一次请求可能早到，
  provider 会等资源解析器就绪（最多 10 秒）
- 新增 `MT_CHECK_ASSETS=1` 自检：打印内嵌前端能否取到，取不到直接退出码 1
- 发布流水线在 `tauri-action` **之前**跑这个自检 —— 坏包发不出去

### 其它

- `rust-version` 改为 1.91（代码用了 `Duration::from_hours`，之前声明 1.85 与实际不符）
- 新增 `docs/TROUBLESHOOTING.md`：白屏 / 404 的排查步骤
- 任务中心：繁忙判定改看消息，不再受进程全局冷却影响

## 0.2.2 — 2026-11-23

这一版主要解决**大库（NAS/SMB）慢**和**任务中心不听话**两件事。

### 扫描性能（NAS 实测）
- **索引阶段不再逐文件 stat**：SMB 上单文件 stat 实测 67ms，9.5 万文件就是数小时。
  改为复用目录枚举结果 → 整库索引 **61 分钟 → 2.6 分钟**
- **遍历即入库**：边遍历边交付元数据，大库曲目**秒级可见**（扫描中每 ~3 秒刷新列表与计数）
- 实测背景：music 根目录一层就有 94,897 个文件，单次 readdir 需 84 秒（协议层，无法并行）

### 任务中心
- 耗时任务统一后台化（补封面、导入、回收区清理），统一走 `JobCtx`/`spawn_job`
- 任务中心自动刷新
- 修复：**暂停/取消对「裸 SQL 建行」的任务完全无效** —— `scrape-recheck` 从上线起
  就不理会暂停（`JobHub::pause` 里 `if let Some(ctl)` 落空后什么都不做）
- 修复：**冷却等待期间不可取消** —— 原来一次睡满整个冷却，实测 90 秒才停；
  改为 1 秒分片检查，实测 **0.26 秒**生效
- 新增 `MT_MB_BASE`（打桩/自建镜像用），并用 503 桩做了完整端到端复现

### 封面
- **Discogs `images[]` 作第三封面源**：取原图（不再只用 `cover_image` 小图），
  primary 优先、面积大优先；合并顺序 **CAA > Discogs > iTunes**

### CI
- **端到端冒烟进 CI**：`fixtures/audio`（4 个 1 秒静音，共 23KB）+ 16 项断言，
  全程不联网（封面用本地 1×1 PNG），覆盖扫描 → 列表 → 封面增删 → 缺封面计数 → 浏览器渲染

### 依赖与安全
- `cookie` 0.18.2 → 0.18.3（RUSTSEC-2026-0594）

### 自动更新
- 更新通道在**私有仓库**下不可用（GitHub 对私有仓库 Release 路径一律 404）。
  代码与签名链路已验证正确，仓库转 public 后无需改代码即可生效；详见 `docs/AUTO-UPDATE.md`

## 0.2.1 — 2026-11-23

首个带**自动更新**的版本。

### 自动更新（T49）
- 桌面壳接 `tauri-plugin-updater`：清单 `releases/latest/download/latest.json`，minisign 验签，用户确认后才安装
- `bundle.createUpdaterArtifacts` + CI 用私钥签名；公钥在 `tauri.conf.json`，私钥/密码只进 Actions secret
- 设置 → 常规 →「关于更新」：检查更新 / 下载并安装（网页版显示说明，不提供按钮）
- 版本比较 `mt_core::version_is_newer`：同版本不提示；解析失败**不提示**（宁可漏报不误报）
- 错误提示说人话：还没发过版（404）、验签失败、连不上 GitHub

### 抓取与封面
- 曲序建议（T51）：Discogs 曲目单里标题归一化后**完全相等且唯一**才采纳，不猜
- 补封面可同时写入音频（T52）：默认关，只读模式禁用，报告里给出写入数量
- 数据源繁忙改为**冷却结束自动续跑**（T53）：等待期间仍可暂停/取消，超预算才收手
- 内嵌封面状态入库（T54）：M16 `track.cover_embedded`，不再每次都读音频文件；`?refresh=1` 可强制重读
- 封面响应加长缓存 + ETag：换封面靠 URL 版本号失效，来回切视图不重复读盘

### 兼容性
- 数据库迁移到 M16（自动迁移，无需手工操作）

## 0.2.0 — 2026-11-22

### 写入链路（唯一写入口）
- 新增 `POST /api/patches`：`PatchRequest → ConfirmedPatch → 原子写（copy→改→replace→回读校验）+ journal/snapshot → tag_version`
- `request_id` 幂等：重放返回同一版本，不重复写盘；只读模式 403；未知字段 400；曲目/文件缺失分类错误
- 修复：lofty 对 ID3v2（含 WAV 的 ID3 chunk）写 `ItemKey::Year` 会被保存时静默丢弃 → 改写入 `TDRC(RecordingDate)`，读侧同时映射 `Year | RecordingDate`（TDRC 带日期时取前 4 位）

### 整理归档（SC6）
- `POST /api/organize/plan|apply|reverse`：模板渲染预演、只移动 `ok` 行、逐条先写反向清单再 rename、倒序一键恢复
- 修复：`render_file` 不补扩展名，由组织层追加 `.ext`

### 多库（T48）
- `GET/POST /api/libraries`（含根清单 / 曲目数 / 离线标记）；创建库自动登记 `base_dir` 为根
- 根对话框接真校验：嵌套根 409 文案原样展示；后端明确拒绝不写本机
- 修复：`RootsDialog` 的 `useState` 位于 `if (!open) return null` 之后 → 打开时 React 抛 "Rendered more hooks than during the previous render" 整树崩溃

### 回收区 / 复核
- `POST /api/trash/{id}/restore`（不存在先 404；缺库根 409）、`POST /api/trash/purge`（多根逐个清，只删 `.mt-trash` 内文件）
- 复核页 A/R 接 `/api/review/{id}/resolve`（done / dismissed），成功后刷新队列
- 修复：JSX 文本 `\\` 不转义，`D:\\Music\\.mt-trash` 被渲染成双反斜杠

### 桌面壳
- 托盘：显示/退出菜单 + 左键单击显示；关闭窗口收进托盘
- 窗口直连内嵌服务 `http://127.0.0.1:18081`（修复 `tauri://` 页面下 `/api` 打不到后端）
- 单实例插件：再次启动聚焦已有窗口
- `docs/SC9-DESKTOP.md`：三端窗口/托盘/单实例验收清单

### 增量扫描与基准（SC2）
- `mt-cli watch`（notify RecommendedWatcher）：5 万文件树空闲 3s 零遍历，注册 1.68s，总 4.68s < 5s；写文件事件捕获正常
- release 全量 5 万：冷缓存 38.4s（目标 90s）、热重扫 5.27s

### 评测与工具
- golden 增歧义样例 `ambiguous.jsonl`（4 review + 2 auto 边界）；门禁要求 0 失败
- `mt-cli`：`version` / `scan`（扩展名直方图）/ `tags`（只读 dry-run 抽样）/ `eval-gate` / `watch`
- 真实库（NAS 只读、零写入）：99,128 文件盘点；抽样 600 首缺专辑 2.5%、无 U+FFFD、58 个读失败（56 invalid frame）

### 容器与部署
- 新增 `mt-server --probe`：二进制自己打 `/healthz`（distroless 无 curl/wget），compose healthcheck 改用它
- 音乐目录只读挂载（`:ro`）或不可写时**自动降级只读模式**并记 warn（spec §30.4）
- `/healthz` 返回 `read_only` 字段，可据此判断当前是否可写

### 其它
- 三处版本升到 0.2.0（`scripts/check-versions.ps1` 门禁通过）
- `docs/ACCEPTANCE.md`：SC1–SC11 全映射（SC9 需真实桌面点击）

## 0.1.0 — 早期
- 设计 21 屏实现（compare_design 全部 <3%）、扫描/匹配/写入核心、版本链、回收区、容器与 Tauri 骨架。
