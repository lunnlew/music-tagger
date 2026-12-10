# 实现评审：当前代码与设计承诺的偏差

> 评审对象：`main` @ `9e7fdbe`（2026-12-10 14:46，工作树干净）
> 方法：按设计文档的六条关键决策逐条回读源码 + 在本地起 `target/release/mt-server.exe` 做黑盒实测（含造数据）
> 范围：`crates/` 全部 12 个 crate 的关键路径（写入门控、版本链、扫描、刮削、鉴权、静态资源）+ `web/src` 结构
> 不在范围：测试形状（已有 `accepted-residuals.md` R1–R131 管着）、性能调优细节、跨平台打包

---

## 一、结论

**架构是对的，安全边界的设计也在线；问题集中在「同一件事写了两遍，只改了一遍」和「写完了没接线」。**

| 维度 | 评价 |
|---|---|
| 分层与依赖方向 | 好。`mt-core` 零 IO、`mt-server` 单向依赖，`forbid(unsafe_code)` 到位 |
| 不变量落地（ConfirmedPatch / 只读 / append-only） | 大部分好；写盘路径的事务边界与接受路径不一致（P1-2） |
| 安全 | 一条真实漏洞：静态兜底目录穿越，容器形态下可未鉴权读任意文件（P0-1） |
| 崩溃恢复 | 文件层做到了（快照 + 原子替换）；`Journal::recover` 是死代码（P1-3） |
| 口径一致性 | 一处明确漂移：`no_match` 计数与筛选指向不同的表（P1-1，已实测复现） |
| 可维护性 | 单文件测试内联把 `scrape.rs` 撑到 9.5k 行（P2-3） |
| 测试与文档纪律 | 好，且罕见：1233 Rust + 664 web + 残余台账 |

四个 P0/P1 里有三个**不在** `accepted-residuals.md` 里。这不是遗漏，而是评审机器的盲区：现有流程按「切片 + 测试形状」审视，对**跨文件语义漂移**（同一个业务概念在两处 SQL 里各写一遍）和**未接线的实现**（函数写完没人调用）不敏感。建议在守卫轮次里加两条机械检查（见 §五）。

**跟踪**（已建单，均为 `needs-triage`，待维护者受理）：

| 发现 | Issue |
|---|---|
| P0-1 目录穿越 | [#1000](https://github.com/lunnlew/music-tagger/issues/1000) |
| P1-1 `no_match` 口径漂移 | [#1001](https://github.com/lunnlew/music-tagger/issues/1001) |
| P1-2 写盘落库事务边界 | [#1002](https://github.com/lunnlew/music-tagger/issues/1002) |
| P1-3 `Journal::recover` 未接线 | [#1003](https://github.com/lunnlew/music-tagger/issues/1003) |
| P2-2 鉴权面加固 | [#1004](https://github.com/lunnlew/music-tagger/issues/1004) |

P2-1（读端点走全局写锁）与 P2-3（巨型测试文件）未开单：前者已在 `docs/09-architecture-review.md` §五 第 8 条挂着，后者属「内部工作」、按 `docs/automation/README.md` §4 每轮限 1 张。

---

## 二、发现

### P0-1 静态资源兜底可目录穿越：未鉴权读服务器上任意文件

**现象**：`/api/*` 之外的路径完全不鉴权（`lib.rs:193`），而 SPA 兜底把 URI 直接拼进磁盘路径：

```rust
// crates/mt-server/src/lib.rs:258
let rel = req.uri().path().trim_start_matches('/').to_string();
// crates/mt-server/src/lib.rs:294
let candidate = dist.as_ref().map(|d| d.join(&rel)) ...;
match tokio::fs::read(&candidate).await { ... }
```

`Path::join` 不规范化，`..` 由操作系统在 `open` 时解析。

**实测**（`--bind 127.0.0.1:8123 --dist web/dist`）：

```
GET /../package.json                      → 200，返回 web/package.json 全文
GET /../../.tmp/rev-data/music-shelf.db   → 200，前 16 字节 = "SQLite format 3"
```

**影响**：
- 容器形态（`Dockerfile` CMD `--bind 0.0.0.0:8080`，`docs/12-deploy.md` §30.4 是一等部署形态）下，**未鉴权**的远程访问者可以拉走 `data/music-shelf.db`（整库元数据、路径、偏好）、`data/backups/*`、`data/logs/*`，以及进程可读的任何宿主文件。密码保护对这条路径完全不生效。
- 桌面形态是回环 + 同用户，实际风险低，但仍是同一个洞。

**建议修法**：在读取前对 `dist.join(rel)` 做 `canonicalize` 并断言 `starts_with(canonical_dist)`；或直接用 `tower_http::services::ServeDir`（自带路径校验）。仓库里 `routes/cover.rs:252` 已经有「拒绝 `/`、`\`、`..`」的写法，可复用同一判据。

**验收**：`GET /../../<data>/music-shelf.db` 返回 404 或 index.html，不返回文件内容；补一条路由级用例（`/../Cargo.toml` 不命中磁盘文件）。

---

### P1-1 「从未匹配」的计数与筛选指向两张不同的表（已实测复现）

同一个业务概念在两处 SQL 里各写了一遍：

| 位置 | 判据 |
|---|---|
| 徽标计数 `routes/library.rs:286` | `NOT EXISTS (... scrape_proposal WHERE status IN (handled))` —— 当前语义，正确 |
| 列表筛选 `routes/tracks.rs:197` / `:240` | `NOT EXISTS (... preference WHERE key='scrape.prop.'||t.id)` —— **废弃表** |

`scrape.prop.*` 已在迁移里被删（`mt-db/src/schema.rs:421`），`enqueue` 也只是再删一次（`routes/scrape.rs:1697`），**全仓没有任何写入方**。于是列表侧的「没有 AcoustID 命中 ⇒ 就是从未匹配」把「有提案但没有 AcoustID 命中」的曲目也算进了未匹配。

**实测**（同一首：有 `tag` 行 + `scrape_proposal.status='accepted'`）：

```
GET /api/libraries/42/counts                  → {"no_match":0, ...}
GET /api/tracks?library_id=42&no_match=true   → {"items":[{id:9001,...}],"total":1}
```

徽标写 0，点进去列表有 1 条。70k 真实库上，文本源命中、`noop`、`failed` 的曲目都会让这个差集变得很大。

**为什么没被测出来**：`tests.rs:2809` 只断言了 `counts` 端点，列表筛选没有对应用例；而 `smart=suggested` 在 `tracks.rs:99` 处恰好有一句注释记录过同类 bug（"preference 时代结束，这里曾指着旧表"）——修了那处，漏了紧邻的这处。

**建议修法**：把 `library.rs` 的判据抽成一份常量/函数（`patches::PROPOSAL_STATUS_HANDLED` 已是现成的单一来源），两处共用。

**验收**：造「accepted 提案 + 无 AcoustID 命中」的曲目，`counts.no_match` 与 `?no_match=true` 的 `total` 相等；补一条列表级用例。

---

### P1-2 写盘成功后，落库不在同一个事务：失败会「报错但文件已改」

接受建议的路径做对了（`patches.rs:1391-1430`，注释明确写了为什么不能用 `save_version_with_snapshot`，因为它在事务里会嵌套报错）。

写盘路径没有：

```rust
// patches.rs:1906 已经原子替换了文件
let commit = mt_db::create_commit(conn, library_id, "user", Some(reason))?;      // :1938
crate::scanim::upsert_tag(conn, track_id, &merged)?;                             // :1940
mt_db::save_version_with_snapshot(conn, ..., Some("file"))?;                     // :1941（自带事务）
mt_db::repo::set_pending_write(conn, track_id, still_ahead)?;                    // :1959
let _ = conn.execute("UPDATE tag_version SET decision_json=...");                // :1976（吞错）
```

五个独立提交，任何一个 `?` 失败都可能落在「文件已换掉」之后：

- 用户看到「写入失败」，但音频文件**已经被改写**——错误信息是假的；
- 若 `upsert_tag` 成功而 `save_version_with_snapshot` 失败：`tag` 行和 `track.tags_hash` 已更新，版本链却没有这一条 ⇒ **I6（写入数 == 版本数）当场破**，且这次写入不可回退；
- `decision_json` 用 `let _ =` 吞错，审计可能静默缺失。

**建议修法**：照抄同一文件 500 行前的做法——`unchecked_transaction`，版本行、`tag` 行、`tags_hash`、`pending_write` 写在同一个 tx 里（`save_version_with_snapshot` 不能在 tx 内用，改成内联 INSERT，接受路径已有先例）。

**验收**：注入「保存版本失败」的故障，断言 `tag` 行未变、无 `tag_version` 新增、`pending_write` 保持写入前的值。

---

### P1-3 `Journal::recover` 仍然没有生产调用点：`.mtpart` 与半截 journal 永远留着

`mt-tagger/src/journal.rs:120` 实现了完整的恢复（清 prepared 的 tmp、把可读的 swapped 补记 done、标记 suspicious），但**只在测试里被调用**（`journal.rs:241/259`、`write.rs:731/809`）。

`startup_recovery`（`routes/infra.rs:121`）只清 `%TEMP%/mt-fp-*`，不碰：

- 音频旁边的 `<file>.mtpart`（`write.rs:345` 的临时文件，硬杀后残留）；
- `data/journal/journal.jsonl` 里停在 `prepared` / `swapped` 的条目。

这与 `docs/09-architecture-review.md`「四、长时运行可靠性」里那条「journal 恢复从不执行」是同一条，至今未接线，也没进 `accepted-residuals.md`。

**影响**：崩溃窗口内文件可能已经是新内容，而 DB 没有对应版本行；下次扫描会把它当「外部改动」记一条 external commit，历史里出现一条来源不明的记录，用户无法解释。残留的 `.mtpart` 会一直躺在音乐目录里（不进回收区、不参与扫描）。

**建议修法**：`startup_recovery` 里 `data_dir/journal` 存在则跑一次 `Journal::recover()`，把 `completed`/`suspicious`/`removed_tmps` 计数写进日志与 `/healthz?deep=1`。

**验收**：`kill -9` 于 `after-copy` 与 `after-replace` 两个注入点后重启，`%MUSIC%` 无 `.mtpart`，journal 无 `prepared` 残留，`healthz` 报告恢复条数。

---

### P2-1 读端点仍走全局写锁，架构评审第 8 条未落地

- `st.db.lock()`：`routes/` 内 **191** 处；`read_conn()`：全仓 **16** 处。
- 复核 / 缺口 / 历史三个读密集页面：`review.rs` 13 处锁、0 处 `read_conn`；`gaps.rs` 6/0；`history.rs` 5/0。

任何长写（扫描批次、批量接受、整理、`VACUUM INTO`）期间，这三个页面会一起排队。`read_conn()` 已经写好了（`query_only` + 2s 快失败），只是没推广。

**建议**：按页面把只读 handler 逐个换成 `read_conn()`，先 `review` / `history` 两页（它们是「用户一天看几十次」的路径）。

---

### P2-2 鉴权面的三处加固缺口

1. **`/api/login` 没有速率限制**（`routes/misc.rs:133`）：单次 `!=` 比较密码，无延迟、无锁定、无失败计数。容器形态暴露在 LAN 时是可直接爆破的口令面。
2. **CSRF 用 `Origin.ends_with(host)`**（`auth.rs:85`）：`http://x127.0.0.1:8080` 这类主机名也能通过。`SameSite=Lax` 挡住了大部分场景，但这属于纵深防御写错了方向，应解析 Origin 后逐段比对 host:port。
3. **`/__app/window/{action}` 不鉴权**（`lib.rs:193` 只对 `/api` 前缀鉴权）：桌面端这是窗口控制（最小化/关闭），回环下影响有限；但它是「非 API 前缀一律放行」这条规则的副产物，建议收进 `/api` 或显式白名单。

---

### P2-3 两个巨型文件：生产代码只占小头

| 文件 | 总行 | 生产代码 | 测试 |
|---|---|---|---|
| `routes/scrape.rs` | 9544 | ~1915 | ~7629 |
| `patches.rs` | 7058 | ~686 | ~6372 |

`lib.rs` 从 4536 行拆出来是对的，但拆出来的载荷全落进了 `scrape.rs`。单文件 7.6k 行内联测试的代价是：增量编译单元过大、编辑器/评审无法按域浏览、`git blame` 噪声高。建议把 `mod tests` 移到 `tests/` 或独立 `*_tests.rs`（`#[path]`），生产代码不动——这类搬迁符合「搬迁不夹带行为变更」的约定。

---

### P3 观察（不单独开单）

- 前端单 bundle **969 kB**（`index-u6fUs84-.js`），21 条路由全静态 import，无 `React.lazy`。桌面端本地加载无感，容器/LAN 形态首屏要多解析 ~1 MB。
- `dir_writable`（`routes/static_assets.rs:80`）在音乐根**写探针文件**（`.mt-write-probe`），且 `is_dir()`/`write` 对不可达 UNC 会阻塞——这正是 trash 对账被赶到后台的那个坑。桌面端传 `music=None` 不受影响，CLI/容器形态 + 离线 NAS 时仍可能出现启动慢。
- `review_item` 表在 schema 里仍被创建（`schema.rs:312`），而设计文档已声明「已废弃」——空表不致命，但会让新读代码的人以为还有第二条路径。

---

## 三、做得好的地方（不是客套，是有证据的）

1. **类型级不变量**：`ConfirmedPatch` 私有构造 + `trybuild` 编译失败用例，把「写接口只收确认后的补丁」钉在编译器上，而不是靠 code review。
2. **策略判定单一来源**（`policy.rs:202-240`）：门槛映射只此一份，注释里记着「两份还正好相反」的历史；`NaN/∞` fail-closed 是显式检查而不是依赖比较语义。
3. **写盘安全契约**（`mt-tagger/write.rs:313-405`）：复制 → 改临时文件 → `sync_all` → 原子替换 → 回读校验，每条错误路径都 `abort` 清 tmp 并记 journal；崩溃注入测试真实存在。
4. **队列落在 DB**：`UPDATE ... RETURNING` 原子领取 + 启动回收 `claimed`，在没有优雅关闭的年代这是唯一靠谱的兜底；现在 `with_graceful_shutdown` 也补上了（`lib.rs:1572`）。
5. **连接角色分离**：写连接 `busy_timeout=30s`，读连接 `query_only` + `2s` 快失败（`routes/infra.rs:199-208`）——按「等不到就该报错」的语义分档，而不是一个数字用到底。
6. **残余台账**（R1–R131）：把「知道有问题但决定不修」显式化，并写清复检条件。这件事在多数团队里活不过两个月。

---

## 四、建议顺序（按收益/风险）

| 序 | 动作 | 解决 | 成本 |
|---|---|---|---|
| 1 | 静态兜底加 canonicalize 校验 | P0-1，容器形态的未鉴权任意文件读 | 低（10 行 + 1 用例） |
| 2 | `no_match` 两处共用同一判据 | P1-1，徽标与列表对不上 | 低（1 个函数 + 1 用例） |
| 3 | 写盘落库收进单事务 | P1-2，报错但已改文件 / I6 破裂窗口 | 中（照抄接受路径） |
| 4 | `startup_recovery` 接 `Journal::recover` | P1-3，崩溃残留与不可解释的历史 | 低（调用 + 计数上报） |
| 5 | `review` / `history` 换 `read_conn()` | P2-1，长写期间的页面排队 | 低-中 |
| 6 | 登录限速 + Origin 严格比对 | P2-2 | 低 |
| 7 | 测试模块外移 | P2-3 | 低（纯搬迁） |

---

## 五、给评审机制的两条机械检查（比再加十条残余更值钱）

这次四个真问题，三个是「同一概念写了两遍、只改了一遍」或「函数写完没人调用」。现有台账天然记不住这两类：

1. **口径漂移检查**：对同一业务词（`no_match` / `suggested` / `locked` / `duplicate`）在 `routes/*` 里的 SQL 判据做比对，出现两份不同判据就报警。低成本实现：把这几个词的表名/状态集合抽成常量，`grep` 到字面量就红。
2. **死代码检查**：`pub fn` 在非 test 代码里零调用点（`recover` / `prune_versions` 这类）定期列出。clippy 的 `dead_code` 对 `pub` 不生效，但 `cargo +nightly udeps` 或一个 20 行的脚本够用。

---

## 附：本次实测记录
环境：`target/release/mt-server.exe --bind 127.0.0.1:8123 --data .tmp/rev-data --dist web/dist`（exe 构建于 2026-12-09 03:36，与当前源码的差异仅限 `organize.rs` 的 keep-both 切片，不涉及本报告引用的路径）。

| 验证 | 命令 | 结果 |
|---|---|---|
| 目录穿越 | `curl --path-as-is .../../package.json` | 200 + 文件全文 |
| 数据库外泄 | `curl --path-as-is .../../../.tmp/rev-data/music-shelf.db` | 200，magic = `SQLite format 3` |
| 口径漂移 | 造 accepted 提案后比 `counts` 与 `?no_match=true` | 0 vs 1 |
| 规模基线 | 造 2 万首 + 2 万指纹，测列表/计数 | counts 23ms、duplicate 筛选 33ms、plain 11ms —— 该规模下无性能问题，故未列 P 级 |

验证用的临时库与进程已清理，工作树 `git status` 干净。

---

## 修复状态（2026-12-10 15:xx）

| 发现 | 提交 | 验证 |
|---|---|---|
| P0-1 目录穿越 | `a1595a70` | 变异性验证：改回 `d.join` 时用例红；全量 769 passed |
| P1-1 `no_match` 漂移 | `992c7f3f` | `counts.no_match == 列表 total == 1`（旧实现为 0 vs 1） |
| P1-2 写盘事务边界 | `48c45a3a` | 一次写盘 = 一个 commit、文件级版本带 `decision_json`；原子性由单事务构造保证（未做故障注入） |
| P1-3 `Journal::recover` | `e8ca1058` | 「prepared + `.mtpart`」现场 → tmp 清掉、条目录 `aborted`、healthz 报 1 条 |
| P2-2 鉴权加固 | `ac9c68c0` | 6 次失败后 429 且正确密码被拒；`x127.0.0.1` 等 Origin 全拒 |

门禁：`ctest mt-server` 769 passed / 0 failed；`gate.sh` 三标记齐全（FMT_APPLIED + CLIPPY_OK + WORKSPACE_CLIPPY_OK）。
已推送 `origin/main`（`9e7fdbe7..04db3415`）；#1000–#1004 均按「已修复」关单。

未覆盖、留作后续切片：
- #1002 的原子性由「单事务」构造保证，未做 DB 写失败的故障注入；
- #1000 的端到端复验只有路由级用例（宿主无法编 rusqlite，容器产物是 ELF，跑不了 Windows 二进制）；
- #1003 只清 journal 记过的 tmp——journal 文件丢失、只剩散落 `.mtpart` 的情况没扫。
