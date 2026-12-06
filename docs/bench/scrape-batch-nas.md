# 批量刮削基准：逐曲 vs 聚合批量（#18 AC5）

> 这份记录回答 #18 的最后一条验收：
> 「提供基准脚本或命令，可在真实 NAS 只读目录上对比聚合前后耗时，并给出可复现的数字。」
>
> **结论先说**：命令有了，数字也测了——但在本机当前的源状态下，
> 「聚合批量」比「逐曲」快 **1.03–1.37 倍，波动很大**，不足以支撑 issue 里
> 「13 首同专辑 30–50s → 约 1 次查询」那套预期。原因见文末「这组数字说明不了什么」。

## 怎么跑

```powershell
# 1) 构建服务端（本机只有 PowerShell 5.1；sqlite3.c 只能在容器里编，服务端本身能本机构建）
cargo build -p mt-server

# 2) 跑基准（音乐目录只读，脚本内部以 --read-only 启动服务端）
#    -Report 写到 target\ 下**别指向 tasks\evidence\**——那是入库证据，
#    覆盖了就把可核的证据弄没了（要更新证据时才刻意覆盖）。
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\bench-scrape-batch.ps1 `
  -Music "\\192.168.3.10\usbshare1\backup-20261121\music\豆瓣音乐TOP榜 无损音乐合集\002 Viva La Vida - Coldplay 2008" `
  -Tracks 10 -Report target\bench-scrape-batch\report.json
```

脚本做的事（`scripts/bench-scrape-batch.ps1`）：

1. 以 `--read-only` 启动 `mt-server`，把 `-Music` 指的目录建成库并扫描（NAS 只读，索引写本地）；
2. 等标签阶段落齐，按 **标签里的 (album, artist)** 分组——批量路径就是按这个键聚合的，
   没有 album 标签就没有可聚合的组；
3. 选最大的同专辑组（默认取 10 首，服务端批量上限也是 10；`-Tracks` 超过 10 会被夹到 10，
   否则逐曲臂跑满 N 首、聚合臂只处理前 10 首，两臂工作量不等、倍数不可比）；
4. **把「刚扫完」的库目录复制成两份**，一条路径一份：两边都从零缓存出发，
   否则第二次会白捡 AcoustID 指纹缓存与专辑级发行查询缓存的便宜
   （后者是 mt-sources 的进程级 1 小时 MB 响应 TTL 缓存，按 URL 命中；不是 `preference` 表）；
5. 关闭后台自动刮削（它会抢同一个速率预算，两条路径就不可比了）；
6. 逐曲路径 = 10 次 `POST /api/scrape/propose`（= #18 之前界面逐首串行做的事）；
   聚合路径 = 1 次 `POST /api/scrape/batch`（= 现在的批量路径）；
7. 把两次耗时写进 JSON 报告。

## 实测数字

数据源：`\\192.168.3.10\usbshare1\backup-20261121\music\豆瓣音乐TOP榜 无损音乐合集\002 Viva La Vida - Coldplay 2008`
（只读），专辑组 `Viva La Vida|Coldplay`，10 首，`min_score=0.90`（产品默认）。

| 轮次 | 逐曲（10 × propose） | 聚合（1 × batch） | 倍数 | 报告 |
|---|---|---|---|---|
| 1 | 38.12s（ok=6） | 27.86s（ok=4/10） | **1.37×** | `tasks/evidence/scrape-batch-nas.json` |
| 2 | 32.29s（ok=6） | 28.95s（ok=3/10） | **1.12×** | `tasks/evidence/scrape-batch-nas-run2.json` |
| 3 | 37.31s（ok=3） | 36.39s（ok=6/10） | **1.03×** | `tasks/evidence/scrape-batch-nas-run3.json` |

> `ok` 是服务端 payload 的 `ok` 字段，意思是「这次调用成功且匹配置信度达标」，
> **不等于**「有建议」——`ok=true` 时 `proposals` 仍可能是空数组
> （见 `crates/mt-server/src/routes/scrape.rs` 的候选为空分支）。
> 逐曲臂的 `ok` 与 `no_proposal_or_error` 相加等于 10。

**可核的只有上面三份**（JSON 已入库，字段与脚本 schema 一一对应）。
同一台机器、同一份数据另有两次手工运行测到 1.97× 与 2.83×，但那两轮的 JSON 没有入库，
所以**只能当作未经证实的旁证**：
可核区间是 **1.03–1.37 倍**，中位数 **1.12 倍**（只按入库的三份算）；
把两次未入库的也算进去，中位数是 1.37 倍。

## 这组数字说明不了什么（必须一起读）

1. **本机没有 AcoustID key**（`/api/acoustid/config` → `has_key=false`）。
   于是每条建议都落到文本召回（MB 文本检索 + QQ + 网易云），而这些文本源当前是坏的
   （见 #272）。**被测时间的大头是失败源的超时与重试，不是聚合逻辑本身。**
2. **MB 是进程级 1 rps 全局限速**，两条路径共享同一条预算。
   逐曲路径串行走完 N 首要 N × 1.1s；批量路径并行，但 MB 出网次数几乎没少，所以两条路径的
   MB 耗时几乎一样。
   去重**不是**由 `preference` 表干的（先前的说法有误，此处更正）：`albumsource.rs:173` 只在
   `pick_best_release` 选中候选后才 `store(...)`；本轮 `Viva La Vida` 没选出候选，跑完三遍后
   `preference` 表里只有 `scrape.enabled` 一行，没有任何 `mb.release.v2.*`。
   真正在去重的是 **mt-sources 的进程级 1 小时 MB 响应 TTL 缓存**（按 URL 命中，
   `crates/mt-sources/src/musicbrainz.rs:83` 的 `TtlCache::new(Duration::from_hours(1))`）——
   同一条专辑查询在 1 小时内第二次就走缓存，所以逐曲路径的 N 首实际上也只出网一次。
   （量到的残余差异：专辑级 `Viva La Vida` 发行查询在逐曲臂 2 次尝试／聚合臂 1 次——逐曲臂多了
   一次 503 重试；MB release 总尝试 13 vs 10，逐曲臂每首还各多 1 次。）
3. 于是批量路径真正省下的只有「非 MB 部分的重叠等待」，而在当前源状态下这部分本身在抖。

## 结论 / 下一步

- **#18 AC5 的交付物已就位**：可复跑的基准命令 + 真实 NAS 只读目录上的数字（上面三份 JSON 已入库）。
- **#18 issue 里「13 首同专辑从 ~13 次发行查询降到 ~1 次」的说法，在网络请求层面并不成立**：
  专辑级查询请求本身早被 **mt-sources 的进程级 1 小时 MB 响应缓存**按 URL 吸收
  （见上一节第 2 条的更正），所以逐曲路径本来也基本只出网一次；
  `album_sources_by_group` 省掉的是**进程内的重复取数**，不是网络请求。
  AC1 的单测（`batch_groups_same_album_into_one_source_lookup`）量的是「取数 seam 被调用了几次」，
  不是「出了几次网」。
- **要拿到能站得住的提速数字，需要换成「查询次数」而不是墙钟时间**：给源层加一个进程级请求计数器，
  断言「同专辑 N 首 ⇒ 发行查询 1 次、逐曲查询 N 次」。这比测时间稳定得多，也才是 #18 AC1 的本意。
  建议开单跟踪（fingerprint `review:crates/mt-server/src/routes/scrape.rs:album-group-request-count`，
  **尚未开单**；本轮已作为残余写入验证判决）。
- 恢复 AcoustID key、文本源恢复之后，再按本脚本重跑一次，数字才有产品参考价值。
