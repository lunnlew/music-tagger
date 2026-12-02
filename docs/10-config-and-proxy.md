# 配置与代理

音乐橱的所有可调项都收敛到**设置 → 调优**（`/settings-tuning`），统一生效顺序：

```
界面配置  >  环境变量  >  代码默认值
```

界面优先，是因为它就在用户眼前、改完立刻生效；环境变量作为换机器部署时的兜底。
每项旁边会显示当前值来自哪一层（界面 / 环境变量 / 默认）。

## 一、每源代理

不同数据源可能需要不同出口：MusicBrainz 直连更稳、QQ/网易云可能需要代理、
Discogs 在部分地区不通。所以代理是**每个源独立**的开关。

| 源 | id |
|---|---|
| MusicBrainz | `musicbrainz` |
| AcoustID | `acoustid` |
| QQ 音乐 | `qq` |
| 网易云音乐 | `netease` |
| iTunes | `itunes` |
| Cover Art Archive | `coverart` |
| Discogs | `discogs` |

取值含义：

| 填什么 | 意思 |
|---|---|
| 留空 | 不覆盖。若设了环境变量 `MT_PROXY` 则用它，否则直连 |
| `http://127.0.0.1:7890` | 走该代理 |
| `direct` / `off` / `none` | 明确直连，不受全局 `MT_PROXY` 影响 |

环境变量等价写法（界面留空时生效）：

```
MT_PROXY=http://127.0.0.1:7890       # 所有源的默认
MT_PROXY_QQ=http://127.0.0.1:7890    # 仅 QQ
MT_PROXY_MUSICBRAINZ=direct          # 仅 MB，明确直连
```

## 二、运行参数

| 分组 | 配置项 | 环境变量 | 默认 | 需重启 |
|---|---|---|---|---|
| 刮削 | 启用刮削 | `MT_SCRAPE` | 1 | 否 |
| 刮削 | 指纹置信度阈值 | `MT_SCRAPE_MIN_SCORE` | 0.95 | 否 |
| 刮削 | 刮削线程数（1–16） | `MT_SCRAPE_THREADS` | 8 | **是** |
| 刮削 | 启用 MB 文本兜底 | `MT_TEXT_FALLBACK` | 1 | 否 |
| 指纹 | 指纹线程数 | `MT_FP_THREADS` | 4 | **是** |
| 指纹 | 补标签线程数 | `MT_TAG_THREADS` | 8 | **是** |
| 调度 | 分阶段 | `MT_STAGE` | auto | **是** |
| 调度 | 每阶段时长（秒） | `MT_STAGE_SLOT` | 180 | **是** |
| 数据源 | 启用 AcoustID | `MT_ACOUSTID_ENABLED` | 1 | 否 |
| 数据源 | 启用 Discogs | `MT_DISCOGS_ENABLED` | 0 | 否 |
| 数据源 | 启用 QQ 音乐兜底 | `MT_QQ_FALLBACK` | 1 | 否 |
| 数据源 | 启用网易云兜底 | `MT_NETEASE_FALLBACK` | 1 | 否 |
| 扫描 | 扫描读标签线程数 | `MT_SCAN_READ_THREADS` | 4 | **是** |
| 运维 | 后台停滞判定（秒） | `MT_HEALTH_STALE_SECS` | 120 | 否 |

「需重启」的项目在启动时读取，改了要重启服务才生效；其余改完下一次判断就生效。
界面上会标出「需重启」，避免以为改了没反应。

`分阶段` 的取值：

| 值 | 意思 |
|---|---|
| `auto` | 自动轮换（默认）：fp 与 tags 轮流占用磁盘带宽，刮削始终放行 |
| `fp` / `tags` / `scrape` | 只跑指定阶段 |
| `all` | 全部同时跑（不建议：会抢网络盘带宽） |

## 三、接口

```
GET  /api/config          → { items: [{ key, env, label, group, kind, value, from, restart_required }] }
PUT  /api/config          { key, value }        value 为 null/空 = 清除界面值
GET  /api/proxy           → { items: [{ id, name, proxy }] }
PUT  /api/proxy           { id, proxy }         proxy 为 null/空 = 清除
```

## 四、实现要点

- 界面值存在 `preference` 表：`config.<key>` 与 `proxy.<source>`
- 运行期有一份缓存（`config::reload`），worker 线程不必每次查库
- 启动时加载一次；界面保存后立即刷新缓存
- 代理解析顺序：界面 → `MT_PROXY_<SOURCE>` → `MT_PROXY` → 直连
