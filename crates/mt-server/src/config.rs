//! 统一配置层：界面配置 > 环境变量 > 默认值。
//!
//! 背景：仓库里散落着 20+ 个 `MT_*` 环境变量，用户改一项就得改启动脚本、
//! 重启进程。这一层把它们收敛成一张表，界面可改、可看当前生效值来自哪里。
//!
//! 生效规则（与代理配置一致）：
//! 1. 界面保存的值（`preference` 表，键就是配置项名本身）
//! 2. 环境变量（部署期兜底）
//! 3. 代码里的默认值
//!
//! 表只有一张、命名空间只有一套：早期版本给配置项的键加了 `config.` 前缀，
//! 于是同一开关出现两个键（`config.acoustid.enabled` 与 `acoustid.enabled`），
//! 两处各写各的。现在统一用裸键，旧键在启动时迁移一次。
//!
//! 生效时机用 `Apply` 精确描述，不是一句"需重启"：
//! - `Immediate`：改完下一次判断就用新值
//! - `NextRun`：改完对**下一次**任务/扫描生效，正在跑的不变
//! - `Restart`：启动时读一次的值，必须重启进程

use rusqlite::{Connection, params};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Text,
}

/// 改完什么时候生效。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// 立刻生效：下一次判断就用新值
    Immediate,
    /// 下次任务/扫描生效：正在跑的不受影响
    NextRun,
    /// 必须重启进程：启动时只读一次
    Restart,
}

impl Apply {
    pub fn as_str(self) -> &'static str {
        match self {
            Apply::Immediate => "immediate",
            Apply::NextRun => "next_run",
            Apply::Restart => "restart",
        }
    }

    /// 界面上显示的措辞。
    pub fn label_zh(self) -> &'static str {
        match self {
            Apply::Immediate => "立即生效",
            Apply::NextRun => "下次任务生效",
            Apply::Restart => "需重启",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub key: &'static str,
    pub env: &'static str,
    pub default: &'static str,
    pub kind: Kind,
    pub label: &'static str,
    pub group: &'static str,
    /// 改完什么时候生效
    pub apply: Apply,
}

/// `scrape.threads` 的取值边界（唯一来源）。
///
/// 这个键会**真开 OS 线程**，以前只挡了非正数（`filter(|n| *n > 0)`），填 1000
/// 就会 spawn 1000 个线程抢同一个 1 rps 限流器——既拖垮进程，也会把第三方
/// 限流额度打爆（#18 AC3 / #105 AC1 缺的「有上限」）。
///
/// 上限 16 的依据：单次查询约 2.5 秒、AcoustID 令牌桶 3/秒，16 路已经把桶喂满，
/// 再多只是排队占内存；下限 1 保证「设了也在慢慢刮」，而不是看起来卡死。
pub const SCRAPE_THREADS_MIN: i64 = 1;
pub const SCRAPE_THREADS_MAX: i64 = 16;
/// 与 `SPECS` 里 `scrape.threads` 的默认值保持一致（8：喂满 3 次/秒的令牌桶）。
pub const SCRAPE_THREADS_DEFAULT: i64 = 8;

/// 带边界的整数配置项：保存前夹进范围，运行时再夹一次。
///
/// 两处都要夹：库里的值可能是历史版本写进去的（那时还没有边界），
/// 只在保存时夹挡不住存量脏值。
pub fn int_bounds(key: &str) -> Option<(i64, i64)> {
    match key {
        "scrape.threads" => Some((SCRAPE_THREADS_MIN, SCRAPE_THREADS_MAX)),
        _ => None,
    }
}

/// 后台刮削线程数（生效值）。`lib.rs` 的 spawn 点按约定只经这一个入口拿分片数；
/// 那**一条接线**由 `tests::scrape_worker_spawn_reads_shard_count_from_config` 钉住
/// （纯函数测试管不到「调用点被换成常量」这种变异，见该用例说明）。
///
/// 取值规则见 `scrape_threads_from`：缺值回落默认，**任何**存量数字都夹进
/// `[SCRAPE_THREADS_MIN, SCRAPE_THREADS_MAX]`。这个函数本身不再夹——
/// 夹取只写在 `scrape_threads_from` 一处。本 PR 之前该函数对非正数回落默认 8，
/// 与设置页展示的下限 1 分叉（#464 残余 5）；越界上限的那一跳由同一处 clamp 管住。
pub fn scrape_threads() -> i64 {
    scrape_threads_from(cached_i64("scrape.threads"))
}

/// 连接作用域的生效刮削线程数：读**这条连接对应的库**，不碰进程级缓存。
///
/// 进程级 `CACHE` 只属于「本进程这一个库」；测试/多库共用同一进程时，
/// 用它读别的库写进去的值会串（同 `recognize_mode(conn)` 的坑）。
/// 请求内手里已有连接时一律走这个入口。
pub fn scrape_threads_for(conn: &Connection) -> i64 {
    scrape_threads_from(value_i64(conn, "scrape.threads"))
}

/// `scrape_threads` 的纯逻辑：缓存是进程级静态，边界判定单独测这里。
///
/// 「非正数」与「展示口径」必须给出**同一个数字**（#464 残余 5）：
/// 存量 `0` / `-3` 在设置页显示 1（`effective` 走 `clamp_bounded_int`），
/// 运行时也必须是 1 个分片，不能一边显示 1 一边跑 8。
/// 所以非正数统一按 `SCRAPE_THREADS_MIN` 处理；只有「没有值」才取默认。
pub fn scrape_threads_from(raw: Option<i64>) -> i64 {
    match raw {
        // 删掉 `.clamp(..)`（例如只留 `n.min(MAX)`）会让存量 0 跑 8 个分片、
        // 而设置页仍显示 1——`scrape_threads_is_always_within_bounds` 会红。
        Some(n) => n.clamp(SCRAPE_THREADS_MIN, SCRAPE_THREADS_MAX),
        None => SCRAPE_THREADS_DEFAULT,
    }
}

/// 生效的识别模式（#15 AC1）：`legacy` / `shadow` / `v2`。
///
/// 走**连接**而不是进程级缓存：模式决定「跑不跑专辑级对齐」，
/// 而批量刮削是**每请求开一条连接**跑的，读进程级静态缓存会拿到别的库的值；
/// 而且进程级缓存写一次就影响所有用例，并行跑会互相踩
/// （同 `policy.min_confidence` 那个坑，见 #775）。
///
/// 非法值回落 `legacy`（见 [`crate::recognize_mode::effective`]）。
pub fn recognize_mode(conn: &Connection) -> &'static str {
    let Some(spec) = find("recognize.mode") else {
        return crate::recognize_mode::LEGACY;
    };
    let (v, _from) = effective(conn, spec);
    crate::recognize_mode::effective(Some(v.as_str()))
}

pub const SPECS: &[Spec] = &[
    Spec {
        key: "watch.enabled",
        env: "MT_WATCH",
        // 默认关闭：文件监听天然会误报（下载中的半成品、网络盘抖动），
        // 而且轮询要真的去读目录，用户得知道自己在开什么。
        default: "0",
        kind: Kind::Bool,
        label: "启用文件监听",
        group: "文件监听",
        apply: Apply::Immediate,
    },
    Spec {
        key: "watch.interval_sec",
        env: "MT_WATCH_INTERVAL",
        // 默认 5 分钟：一轮要遍历所有库根目录，NAS 上不便宜。
        // 轮询靠 readdir 不 stat 单个文件，但目录多了仍然要时间。
        default: "300",
        kind: Kind::Int,
        label: "轮询间隔（秒）",
        group: "文件监听",
        apply: Apply::Immediate,
    },
    Spec {
        key: "scrape.enabled",
        env: "MT_SCRAPE",
        default: "1",
        kind: Kind::Bool,
        label: "启用刮削",
        group: "刮削",
        apply: Apply::Immediate,
    },
    Spec {
        key: "scrape.min_score",
        env: "MT_SCRAPE_MIN_SCORE",
        // 实测 200 首抽样：AcoustID 命中 108 首，其中 ≥0.95 的 91 首、≥0.90 的 97 首。
        // 0.95 会把 6 首已识别（且多为正确）的结果丢掉；这些提案本来就要人工确认，
        // 不值得为了「更稳」牺牲 3% 的覆盖率。beets 对同一件事用的是 0.5。
        default: "0.90",
        kind: Kind::Text,
        label: "指纹置信度阈值",
        group: "刮削",
        apply: Apply::Immediate,
    },
    Spec {
        key: "scrape.threads",
        env: "MT_SCRAPE_THREADS",
        // 4 线程 × 每次查询 2.5 秒 ≈ 1.6 次/秒，喂不满 AcoustID 允许的 3 次/秒；
        // 提到 8 之后由令牌桶（3/秒）兜底，多出来的线程只会排队。
        default: "8",
        kind: Kind::Int,
        label: "刮削线程数（1–16）",
        group: "刮削",
        apply: Apply::Restart,
    },
    Spec {
        key: "scrape.text_fallback",
        env: "MT_TEXT_FALLBACK",
        default: "1",
        kind: Kind::Bool,
        label: "启用 MB 文本兜底",
        group: "刮削",
        apply: Apply::Immediate,
    },
    Spec {
        key: "automation_level",
        env: "MT_AUTOMATION_LEVEL",
        // 规范策略键（旧文档里的别名已统一）：0=L0 只建议，3=L3 最松。
        // 实际写入前判定由 patches::effective_automation_level 读取，
        // 这里登记进统一配置注册表，避免再出现第二个键名。
        default: "1",
        kind: Kind::Int,
        label: "自动化级别（L0–L3）",
        group: "自动化",
        apply: Apply::Immediate,
    },
    Spec {
        key: "policy.min_confidence",
        env: "MT_POLICY_MIN_CONFIDENCE",
        // 自动写入的**总门槛**：分级阈值之外再加一道。
        // 只管 L1/L2：L3 的门槛（0.85）本来就低于地板默认值（0.90），
        // 地板若对 L3 生效，「调高自动化」在设置页就是假的（#9 AC1）。
        default: "0.90",
        kind: Kind::Text,
        label: "自动写入最低置信度",
        group: "自动化",
        apply: Apply::Immediate,
    },
    Spec {
        key: "circuit.enabled",
        env: "MT_CIRCUIT_ENABLED",
        default: "1",
        kind: Kind::Bool,
        label: "自动熔断",
        group: "自动化",
        apply: Apply::Immediate,
    },
    Spec {
        key: "circuit.manual_required",
        env: "MT_CIRCUIT_MANUAL_REQUIRED",
        // 默认关闭 = 熔断后**自然恢复**（#741 维护者裁决「减少人工判定，自然恢复」）。
        // 打开时仍按老口径：必须人工确认满 `probation_after_batches` 批才放回 Probation。
        default: "0",
        kind: Kind::Bool,
        label: "恢复需手动确认",
        group: "自动化",
        apply: Apply::Immediate,
    },
    Spec {
        key: "review.queue_max",
        env: "MT_REVIEW_QUEUE_MAX",
        default: "200",
        kind: Kind::Int,
        label: "复核队列上限",
        group: "自动化",
        apply: Apply::Immediate,
    },
    Spec {
        key: "batch.quiet_hours",
        env: "MT_BATCH_QUIET_HOURS",
        // 大批量任务只在窗口内跑；留空 = 不限制。格式 "02:00-06:00"。
        default: "",
        kind: Kind::Text,
        label: "大批量任务时段（留空=不限）",
        group: "自动化",
        apply: Apply::Immediate,
    },
    Spec {
        key: "batch.max_tracks",
        env: "MT_BATCH_MAX_TRACKS",
        default: "500",
        kind: Kind::Int,
        label: "单批上限（首）",
        group: "自动化",
        apply: Apply::Immediate,
    },
    Spec {
        key: "audit.sample_every",
        env: "MT_AUDIT_SAMPLE_EVERY",
        // 一批攒多少条自动写入后做一次分层抽检（Q24）。
        // 1% × 1000 = 10 条，足够覆盖「源 × 置信度段 × 文件类型」的主要层；
        // 上限 30 条（§19.7）。0 = 不抽检。
        default: "1000",
        kind: Kind::Int,
        label: "抽检批次大小（每 N 次自动写入分层抽一批）",
        group: "刮削",
        apply: Apply::Immediate,
    },
    Spec {
        key: "acoustid.daily_limit",
        env: "MT_ACOUSTID_DAILY_LIMIT",
        // 之前只有环境变量、默认 1000：7 万首的库按每天 1000 次要 70 天，
        // 而 AcoustID 官方只限「3 请求/秒」，没有每日上限。默认放到 10 万，
        // 保留这个开关是防跑飞，不是限制日常使用。
        default: "100000",
        kind: Kind::Int,
        label: "AcoustID 每日查询上限",
        group: "刮削",
        apply: Apply::Immediate,
    },
    Spec {
        key: "fp.threads",
        env: "MT_FP_THREADS",
        // 这是**上限**，不是实际线程数：实际并发由 iogov 按实测带宽自适应
        // （慢网自动降到 2~4，快网升到 32）。固定拍一个数必然错：
        // NAS 实测大文件顺序读 8 线程就饱和（19.3→44.0→49.3→45.5 MB/s，
        // 16 线程不升反降，每首 calc_ms 从 1.2s 涨到 14.6s）。
        default: "32",
        kind: Kind::Int,
        label: "指纹线程数",
        group: "指纹",
        apply: Apply::Restart,
    },
    Spec {
        key: "tags.threads",
        env: "MT_TAG_THREADS",
        // 同样是**上限**：实际并发由 iogov 自适应。补标签每首只读 1MB+64KB，
        // 是延迟受限（单读 p50 126ms），并发收益大（1 线程 6.95 → 32 线程 42.3 首/秒）。
        default: "32",
        kind: Kind::Int,
        label: "补标签线程数",
        group: "指纹",
        apply: Apply::Restart,
    },
    Spec {
        key: "stage",
        env: "MT_STAGE",
        default: "auto",
        kind: Kind::Text,
        label: "分阶段（auto/fp/tags/scrape）",
        group: "调度",
        apply: Apply::Immediate,
    },
    Spec {
        key: "stage.slot_secs",
        env: "MT_STAGE_SLOT",
        default: "180",
        kind: Kind::Int,
        label: "每阶段时长（秒）",
        group: "调度",
        apply: Apply::Immediate,
    },
    Spec {
        key: "acoustid.enabled",
        env: "MT_ACOUSTID_ENABLED",
        default: "1",
        kind: Kind::Bool,
        label: "启用 AcoustID",
        group: "数据源",
        apply: Apply::Immediate,
    },
    Spec {
        key: "discogs.enabled",
        env: "MT_DISCOGS_ENABLED",
        default: "0",
        kind: Kind::Bool,
        label: "启用 Discogs",
        group: "数据源",
        apply: Apply::Immediate,
    },
    Spec {
        key: "qq.fallback",
        env: "MT_QQ_FALLBACK",
        default: "1",
        kind: Kind::Bool,
        label: "启用 QQ 音乐兜底",
        group: "数据源",
        apply: Apply::Immediate,
    },
    Spec {
        key: "netease.fallback",
        env: "MT_NETEASE_FALLBACK",
        default: "1",
        kind: Kind::Bool,
        label: "启用网易云兜底",
        group: "数据源",
        apply: Apply::Immediate,
    },
    Spec {
        key: "scan.read_threads",
        env: "MT_SCAN_READ_THREADS",
        default: "4",
        kind: Kind::Int,
        label: "扫描读标签线程数",
        group: "扫描",
        apply: Apply::NextRun,
    },
    Spec {
        key: "health.stale_secs",
        env: "MT_HEALTH_STALE_SECS",
        default: "120",
        kind: Kind::Int,
        label: "后台停滞判定（秒）",
        group: "运维",
        apply: Apply::Immediate,
    },
    Spec {
        key: "cover.auto_after_match",
        env: "MT_COVER_AUTO_AFTER_MATCH",
        default: "1",
        kind: Kind::Bool,
        label: "匹配收尾后自动补封面",
        group: "封面",
        apply: Apply::Immediate,
    },
    Spec {
        key: "recognize.mode",
        env: "MT_RECOGNIZE_MODE",
        // 默认 legacy：专辑级对齐是「新识别规则」，按 #15 / #1 §13
        // 「新识别规则不直接上线」「默认 legacy」，默认档**不跑**它。
        // 切成 shadow 才跑影子（只记录分歧，结论不变）。
        default: "legacy",
        kind: Kind::Text,
        label: "识别模式（legacy / shadow / v2）",
        group: "识别",
        apply: Apply::Immediate,
    },
];

pub fn find(key: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.key == key)
}

/// 配置项在 `preference` 表里的键：**裸键，不加前缀**——一张表、一个命名空间。
///
/// 历史上这里写成 `config.<key>`，于是同一个开关出现了两个键
/// （`config.acoustid.enabled` 与 `acoustid.enabled`）：两处各写各的，
/// 「启用 AcoustID」在调优页改了完全不起作用。现在统一用裸键，
/// 旧键在启动时一次性迁移（`migrate_legacy_keys`）。
fn pref_key(key: &str) -> String {
    key.to_string()
}

/// 旧键名（只用于迁移）。
fn legacy_pref_key(key: &str) -> String {
    format!("config.{key}")
}

fn read_pref(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .ok()
}

/// 界面保存的值（没有则 None）。
/// 裸键没有、旧键还在时回落到旧键（迁移前的兼容读）。
pub fn stored(conn: &Connection, key: &str) -> Option<String> {
    if let Some(v) = read_pref(conn, &pref_key(key)) {
        return Some(v);
    }
    read_pref(conn, &legacy_pref_key(key))
}

/// 把历史上 `config.<key>` 的值搬到裸键（幂等，可在启动时反复调用）。
///
/// 裸键已有值时**以裸键为准**——那是真正生效的那个（数据源页写的），
/// 旧键直接删掉，免得两个命名空间再次分叉。
pub fn migrate_legacy_keys(conn: &Connection) -> usize {
    let mut moved = 0;
    for spec in SPECS {
        let legacy = legacy_pref_key(spec.key);
        let Some(v) = read_pref(conn, &legacy) else {
            continue;
        };
        if read_pref(conn, spec.key).is_none() {
            let _ = conn.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                params![spec.key, v],
            );
            moved += 1;
        }
        let _ = conn.execute("DELETE FROM preference WHERE key=?1", params![legacy]);
    }
    moved
}

/// 生效值 + 来源（ui / env / default）。
///
/// 带边界的整数项在这里就夹进范围（#464 残余 3）：设置页与 `/api/config` 显示的
/// 是**生效值**，不能出现「界面写 1000、实际只跑 16」的口径分叉。来源标签仍如实
/// 反映取值层级（ui / env / default），不因为夹取而改写。
pub fn effective(conn: &Connection, spec: &Spec) -> (String, &'static str) {
    let (raw, from) = if let Some(v) = stored(conn, spec.key) {
        (v, "ui")
    } else if let Ok(v) = std::env::var(spec.env)
        && !v.trim().is_empty()
    {
        (v, "env")
    } else {
        (spec.default.to_string(), "default")
    };
    (clamp_bounded_int(spec.key, raw, spec.default), from)
}

/// 展示口径的唯一夹取点：无边界登记的键、非整数项一律原样返回。
///
/// 解析不了的值（例如环境变量写了 `abc`）回落 `spec.default`——运行时
/// `scrape_threads` 侧 `cached_i64(...)` 解析失败同样是 `None` → 默认值，
/// 两边必须给出同一个数字。数字 parse 得出来但越界（存量 `1000` / `0`）时，
/// 这里与 `scrape_threads_from` 都按 `int_bounds` 夹进同一区间（#464 残余 5）。
fn clamp_bounded_int(key: &str, raw: String, default: &str) -> String {
    let Some((min, max)) = int_bounds(key) else {
        return raw;
    };
    match raw.trim().parse::<i64>() {
        Ok(n) => n.clamp(min, max).to_string(),
        Err(_) => default.to_string(),
    }
}

/// 便捷读取：只要生效值。走**连接**（不读进程级缓存），
/// 用于请求/写入路径：同一进程里可能有多个库（测试、多库切换），
/// 进程级缓存只代表启动/最近一次 reload 的那个库。
pub fn value(conn: &Connection, key: &str) -> Option<String> {
    find(key).map(|s| effective(conn, s).0)
}

/// 读整数配置（解析失败回退默认值）。走连接，同 [`value`]。
pub fn value_i64(conn: &Connection, key: &str) -> Option<i64> {
    let spec = find(key)?;
    effective(conn, spec).0.trim().parse().ok()
}

/// 读布尔配置：`0/false/no/off` 为假，其余为真。
#[allow(dead_code)]
pub fn value_bool(conn: &Connection, key: &str) -> Option<bool> {
    let spec = find(key)?;
    let v = effective(conn, spec).0.to_ascii_lowercase();
    Some(!matches!(v.trim(), "0" | "false" | "no" | "off" | ""))
}

/// 保存界面值；`None` 或空串表示清除（回落到环境变量/默认）。
///
/// 带边界的整数项（见 `int_bounds`）在这里就夹进范围：设置页保存后会把
/// 生效值读回来重画，用户看到的就是夹过的数字，不会以为「填了 1000 就 1000 路」。
pub fn save(conn: &Connection, key: &str, value: Option<&str>) -> rusqlite::Result<()> {
    let clamped = value.and_then(|raw| {
        let (min, max) = int_bounds(key)?;
        let n: i64 = raw.trim().parse().ok()?;
        Some(n.clamp(min, max).to_string())
    });
    let value = match clamped {
        Some(v) => Some(v),
        None => value.map(str::to_string),
    };
    match value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => {
            conn.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                params![pref_key(key), v],
            )?;
        }
        None => {
            conn.execute(
                "DELETE FROM preference WHERE key=?1",
                params![pref_key(key)],
            )?;
        }
    }
    // 旧键一起清掉：两个命名空间并存过一次，久了必然分叉
    let _ = conn.execute(
        "DELETE FROM preference WHERE key=?1",
        params![legacy_pref_key(key)],
    );
    Ok(())
}

/// 运行期缓存：worker 线程读配置时拿不到连接，也不该每次查库。
/// 启动时与界面保存后 `reload` 一次即可。
static CACHE: std::sync::OnceLock<std::sync::RwLock<std::collections::HashMap<String, String>>> =
    std::sync::OnceLock::new();

fn cache() -> &'static std::sync::RwLock<std::collections::HashMap<String, String>> {
    CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// 把当前生效值装进缓存（界面保存后调用）。
pub fn reload(conn: &Connection) -> usize {
    let mut map = std::collections::HashMap::new();
    for spec in SPECS {
        map.insert(spec.key.to_string(), effective(conn, spec).0);
    }
    let n = map.len();
    if let Ok(mut w) = cache().write() {
        *w = map;
    }
    n
}

/// 读缓存值；缓存没初始化时退回环境变量/默认值（保证首次启动也对）。
pub fn cached(key: &str) -> Option<String> {
    if let Some(v) = cache().read().ok().and_then(|m| m.get(key).cloned()) {
        return Some(v);
    }
    let spec = find(key)?;
    if let Ok(v) = std::env::var(spec.env)
        && !v.trim().is_empty()
    {
        return Some(v);
    }
    Some(spec.default.to_string())
}

pub fn cached_i64(key: &str) -> Option<i64> {
    cached(key)?.trim().parse().ok()
}

pub fn cached_bool(key: &str) -> bool {
    match cached(key) {
        Some(v) => !matches!(
            v.to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off" | ""
        ),
        None => false,
    }
}

/// 数据源开关的旧独立配置键：`/api/config` 设置页仍是这些键的唯一写入入口。
/// 统一判定必须读「活的」旧键，不能读迁移时留下的影子副本（issue #113）。
const SOURCE_ENABLED_LEGACY: &[(&str, &str)] = &[
    ("acoustid", "acoustid.enabled"),
    ("discogs", "discogs.enabled"),
    ("qq", "qq.fallback"),
    ("netease", "netease.fallback"),
    // #101 Background 点名的旧独立配置：MB 文本兜底也是用户可显式关闭的开关。
    // 单列为 `text-fallback` 判定（不折进 `musicbrainz`——那是「整源是否可用」，
    // 文本兜底只是其中一条查询路径）。#102 切换调用点时须让 textsource 的门闩
    // 继续读这个 id，否则显式关闭会在切换后丢失（issue #113 / R23-F112-1）。
    ("text-fallback", "scrape.text_fallback"),
];

/// 开关存在 `/api/sources` 的 `sources` JSON（`SourceInfo.enabled`）里的源。
const SOURCE_ENABLED_IN_SOURCES_JSON: &[&str] = &["musicbrainz", "nfo"];

/// 没有用户开关、始终可用的源：登记后调用方不必再用 `unwrap_or(true)` 兜底误开。
/// 覆盖断言引用 `coversource::CAA_SOURCE_ID`（候选实际发出的 id），`caa`/`coverart` 留作别名。
const SOURCE_ENABLED_ALWAYS_ON: &[&str] = &[
    "caa",
    "coverart",
    crate::coversource::CAA_SOURCE_ID,
    "itunes",
];

pub(crate) fn parse_enabled(v: &str) -> bool {
    !matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off" | ""
    )
}

/// 统一数据源开关判定。`None` 只表示未知 id；已登记 id 一律返回 `Some`，
/// 调用方不必 `unwrap_or(true)` 把用户已关的源误开。
///
/// 优先级（issue #113）：
/// 1. 界面写入的旧独立键——**活**的值，迁移后用户再切换或清回默认都必须立即生效；
/// 2. 旧 spec 默认值 / 环境变量。
///
/// 历史库可能残留的 `sources.<id>.enabled` 影子行不参与判定（唯一写入方
/// `migrate_source_enabled` 已删除，R24-F112-1）：影子键一旦被读取，用户在界面清空
/// （`PUT /api/config` 的 `value: null`）后旧值就会复活并冻结开关。
/// 这条「永不读影子键」的契约由 `tests::shadow_row_contract_guard` 显式守卫（issue #231）；
/// 「生产中不得有人再写这个命名空间」由 `tests::no_production_writer_for_shadow_enabled_keys`
/// 守卫（issue #326 / R298-L2）。
pub fn source_enabled(conn: &Connection, id: &str) -> Option<bool> {
    if let Some((_, legacy)) = SOURCE_ENABLED_LEGACY.iter().find(|(known, _)| *known == id) {
        if let Some(v) = stored(conn, legacy) {
            return Some(parse_enabled(&v));
        }
        return value_bool(conn, legacy);
    }
    if SOURCE_ENABLED_IN_SOURCES_JSON.contains(&id) {
        // sources JSON 里没有该条目时不猜「开」——用户从清单里移除就是关闭。
        return Some(
            crate::sources::load(conn)
                .iter()
                .find(|s| s.id == id)
                .is_some_and(|s| s.enabled),
        );
    }
    if SOURCE_ENABLED_ALWAYS_ON.contains(&id) {
        return Some(true);
    }
    None
}

/// #102 AC1：MusicBrainz **整源**当前是否可以出网。
///
/// 所有会向 MB 发请求的调用点（`/api/match` 的发行搜索与录音补全、后台刮削的
/// 专辑级/文本兜底查询）统一走这里，不再各自读 `sources` JSON 或用
/// `source_enabled(..).unwrap_or(false)` 手抄一遍判定——两处手抄一旦漂移，
/// 用户在 `/api/sources` 关掉 MB 也挡不住某一条路径出网。
///
/// 语义：显式关闭、或从 `/api/sources` 清单里移除（`sources` JSON 无该条目）
/// 都是「关」（见 `source_enabled` 对 `SOURCE_ENABLED_IN_SOURCES_JSON` 的处理）。
pub fn mb_source_enabled(conn: &Connection) -> bool {
    source_enabled(conn, "musicbrainz").unwrap_or(false)
}

/// #102 切换 MB 文本兜底调用点时应使用的合成门闩：MB 整源可用**且**文本兜底开关开。
/// 单独查 `source_enabled("musicbrainz")` 会丢掉用户显式关闭的 `scrape.text_fallback`
/// （issue #113 / R23-F112-1）；把两道门合成一个判定，调用点就不会漏掉其中一道。
pub fn mb_text_fallback_enabled(conn: &Connection) -> bool {
    mb_source_enabled(conn) && source_enabled(conn, "text-fallback").unwrap_or(false)
}

/// 可配代理的网络源（每源独立）。
pub const PROXY_SOURCES: &[(&str, &str)] = &[
    ("musicbrainz", "MusicBrainz"),
    ("acoustid", "AcoustID"),
    ("qq", "QQ 音乐"),
    ("netease", "网易云音乐"),
    ("itunes", "iTunes"),
    ("coverart", "Cover Art Archive"),
    ("discogs", "Discogs"),
];

fn proxy_pref_key(id: &str) -> String {
    format!("proxy.{id}")
}

/// 某源当前配置的代理（None = 未配置 → 走默认）。
pub fn proxy_of(conn: &Connection, id: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM preference WHERE key=?1",
        params![proxy_pref_key(id)],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .map(|v| v.trim().to_string())
    .filter(|v| !v.is_empty())
}

/// 保存某源的代理；`None` 或空串 = 清除（回落环境变量/直连）。
pub fn save_proxy(conn: &Connection, id: &str, value: Option<&str>) -> rusqlite::Result<()> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => {
            conn.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES (?1, ?2, unixepoch())
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
                params![proxy_pref_key(id), v],
            )?;
        }
        None => {
            conn.execute(
                "DELETE FROM preference WHERE key=?1",
                params![proxy_pref_key(id)],
            )?;
        }
    }
    Ok(())
}

/// 把界面里配置的每源代理注入运行时（界面优先于环境变量）。
pub fn apply_proxy(conn: &Connection) -> usize {
    let mut map = std::collections::HashMap::new();
    for (id, _) in PROXY_SOURCES {
        if let Some(v) = proxy_of(conn, id) {
            map.insert((*id).to_string(), v);
        }
    }
    let n = map.len();
    mt_sources::proxy::set_overrides(map);
    n
}

/// 全部配置项的现值（供 `/api/config`）。
pub fn snapshot(conn: &Connection) -> Vec<serde_json::Value> {
    SPECS
        .iter()
        .map(|s| {
            let (v, from) = effective(conn, s);
            serde_json::json!({
                "key": s.key,
                "env": s.env,
                "label": s.label,
                "group": s.group,
                "kind": match s.kind {
                    Kind::Bool => "bool",
                    Kind::Int => "int",
                    Kind::Text => "text",
                },
                "value": v,
                "from": from,
                "apply": s.apply.as_str(),
                "apply_label": s.apply.label_zh(),
                // 兼容旧字段
                "restart_required": s.apply == Apply::Restart,
            })
        })
        .collect()
}

/// 按源构造出网客户端：每个数据源的 ID 只在这里写一次，调用方一律用这些具名工厂，
/// 避免再次把 Discogs 接到 musicbrainz / 把 MB 接到 coverart 的复制粘贴错误（issue #34）。
macro_rules! source_client {
    ($fn_name:ident, $id:expr) => {
        // 这套工厂是代理映射登记表：部分源当前只在测试里被断言，供后续调用点统一接入。
        #[allow(dead_code)]
        pub fn $fn_name() -> mt_sources::UreqClient {
            mt_sources::UreqClient::for_source($id)
        }
    };
}
source_client!(client_musicbrainz, "musicbrainz");
source_client!(client_acoustid, "acoustid");
source_client!(client_qq, "qq");
source_client!(client_netease, "netease");
source_client!(client_itunes, "itunes");
source_client!(client_coverart, "coverart");
source_client!(client_discogs, "discogs");

#[cfg(test)]
mod tests {
    use super::*;

    /// 七个可配代理源逐一断言工厂绑定的 ID、实际解析出的代理，以及生产接线点。
    ///
    /// 只比较 `client_x().source()` 是自证的：工厂里的字面量与断言相同，调用点
    /// 改绑别的源也不会失败（issue #274）。这里给每源注入不同的代理地址，工厂
    /// 接错源时 `proxy()` 就会返回另一个源的地址；生产接线点则用源码守卫固定到
    /// 具名工厂，避免绕过登记表直接写 `for_source(...)`。
    #[test]
    fn every_proxy_source_has_its_own_client_mapping() {
        const IDS: [&str; 7] = [
            "musicbrainz",
            "acoustid",
            "qq",
            "netease",
            "itunes",
            "coverart",
            "discogs",
        ];
        let proxy_of = |id: &str| format!("http://proxy-{id}.test:18080");

        let mut overrides = std::collections::HashMap::new();
        for id in IDS {
            overrides.insert(id.to_string(), proxy_of(id));
        }
        // 与其他写全局 overrides 的用例串行；guard 在 Drop 时恢复原值并放锁。
        let _overrides_guard = crate::tests::ProxyOverridesGuard::acquire();
        mt_sources::proxy::set_overrides(overrides);

        let clients: [(&str, mt_sources::UreqClient); 7] = [
            ("musicbrainz", client_musicbrainz()),
            ("acoustid", client_acoustid()),
            ("qq", client_qq()),
            ("netease", client_netease()),
            ("itunes", client_itunes()),
            ("coverart", client_coverart()),
            ("discogs", client_discogs()),
        ];
        for (id, client) in clients {
            let expected_proxy = proxy_of(id);
            assert_eq!(client.source(), id, "客户端 {id} 接到了错误的代理源");
            assert_eq!(
                client.proxy(),
                Some(expected_proxy.as_str()),
                "客户端 {id} 没有解析到自己的代理配置"
            );
            assert!(
                PROXY_SOURCES.iter().any(|(known, _)| *known == id),
                "工厂绑定的 {id} 不在 PROXY_SOURCES 中"
            );
        }

        // 生产接线点必须用具名工厂，不能把某个 provider 接到别的源。
        let registry_src = include_str!("routes/config.rs");
        let start = registry_src
            .find("pub(crate) fn build_source_registry(")
            .expect("build_source_registry 必须存在");
        let tail = &registry_src[start..];
        let body = &tail[..tail.find("\n}\n").unwrap_or(tail.len())];
        for (provider, factory) in [
            ("MusicBrainzSource::with_factory", "client_musicbrainz()"),
            ("ITunesSource::with_factory", "client_itunes()"),
            ("DiscogsSource::with_factory", "client_discogs()"),
        ] {
            let at = body
                .find(provider)
                .unwrap_or_else(|| panic!("注册表必须注册 {provider}"));
            let after = &body[at..];
            let block = &after[..after.find("reg.register(").unwrap_or(after.len())];
            assert!(
                block.contains(factory),
                "{provider} 必须绑定 {factory}，当前接线：\n{block}"
            );
            assert!(
                !block.contains("for_source("),
                "{provider} 不得绕过具名工厂直接构造客户端：\n{block}"
            );
        }

        let fingerprint_src = include_str!("routes/fingerprint.rs");
        let start = fingerprint_src
            .find("pub(crate) async fn api_discogs_test(")
            .expect("api_discogs_test 必须存在");
        let tail = &fingerprint_src[start..];
        let handler = &tail[..tail.find("\npub(crate) async fn ").unwrap_or(tail.len())];
        let probe_at = handler
            .find("discogs_probe(")
            .expect("连接测试必须调用 discogs_probe");
        let after = &handler[probe_at..];
        let call = &after[..after.len().min(300)];
        assert!(
            call.contains("client_discogs()"),
            "discogs_probe 必须绑定 client_discogs()，当前接线：\n{call}"
        );
        assert!(
            !call.contains("for_source("),
            "discogs_probe 不得绕过具名工厂直接构造客户端：\n{call}"
        );
    }

    fn db() -> Connection {
        let c = mt_db::open_migrated(":memory:").unwrap();
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES ('probe','x',0)",
            [],
        )
        .ok();
        c
    }

    #[test]
    fn ui_value_beats_default_and_clears_back() {
        let c = db();
        let spec = find("fp.threads").unwrap();
        // 测试环境不起环境变量依赖（Rust 2024 里 set_var 是 unsafe，仓库禁用 unsafe）
        assert_eq!(effective(&c, spec).0, spec.default);
        save(&c, spec.key, Some("2")).unwrap();
        assert_eq!(effective(&c, spec), ("2".to_string(), "ui"));
        save(&c, spec.key, None).unwrap();
        // 清除界面值后回落到默认（环境变量优先级由 effective 的分支顺序保证）
        assert_eq!(effective(&c, spec).1, "default");
    }

    /// #18 AC3 / #105 AC1：刮削并发度「有上限」。
    ///
    /// `scrape.threads` 会真开 OS 线程。边界必须在**读**这一侧也成立：
    /// 库里可能留着上一个版本写进去的 0 或 1000（那时还没有边界），
    /// 只在保存时夹挡不住存量脏值。
    #[test]
    fn scrape_threads_is_always_within_bounds() {
        // 缺失 → 默认值
        assert_eq!(scrape_threads_from(None), SCRAPE_THREADS_DEFAULT);
        // #464 残余 5：非正数按**下限**处理，不是默认值。
        // 设置页 `effective` 把存量 0/-3 显示成 1，运行时也必须跑 1 个分片；
        // 这里若回落默认 8，就是「显示 1、实际 8」的假一致。
        assert_eq!(scrape_threads_from(Some(0)), SCRAPE_THREADS_MIN);
        assert_eq!(scrape_threads_from(Some(-3)), SCRAPE_THREADS_MIN);
        assert_eq!(scrape_threads_from(Some(i64::MIN)), SCRAPE_THREADS_MIN);
        // 范围内原样返回（1 与上限都要能精确命中）
        assert_eq!(scrape_threads_from(Some(1)), 1);
        assert_eq!(scrape_threads_from(Some(8)), 8);
        assert_eq!(
            scrape_threads_from(Some(SCRAPE_THREADS_MAX)),
            SCRAPE_THREADS_MAX
        );
        // 超上限夹住：1000 个线程抢一个 1 rps 限流器是这个键最坏的用法。
        // 删掉 `scrape_threads_from` 里的 `.clamp()` 本行立刻红（值域这一跳）。
        // 注意这只钉住「算出来的数字」，不钉 `lib.rs` 的 spawn 调用点——
        // 后者由 `tests::scrape_worker_spawn_reads_shard_count_from_config` 管。
        assert_eq!(scrape_threads_from(Some(1000)), SCRAPE_THREADS_MAX);
        assert_eq!(scrape_threads_from(Some(i64::MAX)), SCRAPE_THREADS_MAX);
        // 合法输入下结果只会落在 [MIN, MAX]，spawn 循环因此不会 0 次或 1000 次。
        for raw in [
            None,
            Some(0),
            Some(-1),
            Some(1),
            Some(8),
            Some(999),
            Some(-999),
        ] {
            let n = scrape_threads_from(raw);
            assert!(
                (SCRAPE_THREADS_MIN..=SCRAPE_THREADS_MAX).contains(&n),
                "raw={raw:?} 得到 {n}，越出 [{SCRAPE_THREADS_MIN}, {SCRAPE_THREADS_MAX}]"
            );
        }
    }

    /// #464 残余 5：「展示 = 运行」对非正数存量值也成立。
    ///
    /// 这条把两套口径钉在一起：设置页（`effective`）显示的数字，必须等于
    /// 后台真正拿去 spawn 的分片数（`scrape_threads_from(cached_i64(..))`）。
    /// 只断言其中一边都会漏——残余 5 正是「展示夹到 1、运行回落 8」。
    ///
    /// 喂给运行口径的必须是**存量的原值**（`raw`），不是 `effective` 夹过的
    /// 展示串：拿展示串再夹一次等于 `f(f(raw))`，在「只夹下限」的旧实现下
    /// 也恒真，钉不住任何东西（v1 判决指出过这一点）。
    #[test]
    fn display_and_runtime_agree_for_non_positive_stored_values() {
        let c = db();
        let spec = find("scrape.threads").unwrap();
        for (raw, want) in [("0", SCRAPE_THREADS_MIN), ("-3", SCRAPE_THREADS_MIN)] {
            c.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES ('scrape.threads', ?1, 0)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![raw],
            )
            .unwrap();
            let shown = effective(&c, spec).0;
            let run = scrape_threads_from(raw.parse::<i64>().ok());
            assert_eq!(shown, want.to_string(), "设置页对存量 {raw} 的展示口径不对");
            assert_eq!(
                run, want,
                "存量 {raw}：展示 {shown} 与实际 spawn 数 {run} 不一致"
            );
        }
    }

    /// 保存时也要夹：设置页保存后会把生效值读回来重画，
    /// 用户看到夹过的数字才不会被「填了 1000」骗。
    #[test]
    fn saving_scrape_threads_clamps_into_range() {
        let c = db();
        save(&c, "scrape.threads", Some("1000")).unwrap();
        assert_eq!(stored(&c, "scrape.threads").as_deref(), Some("16"));
        save(&c, "scrape.threads", Some("0")).unwrap();
        assert_eq!(stored(&c, "scrape.threads").as_deref(), Some("1"));
        save(&c, "scrape.threads", Some("-9")).unwrap();
        assert_eq!(stored(&c, "scrape.threads").as_deref(), Some("1"));
        // 范围内的值不被改写
        save(&c, "scrape.threads", Some("5")).unwrap();
        assert_eq!(stored(&c, "scrape.threads").as_deref(), Some("5"));
        // 无边界登记的键保持原样（本用例只夹 scrape.threads）
        save(&c, "watch.interval_sec", Some("999999")).unwrap();
        assert_eq!(stored(&c, "watch.interval_sec").as_deref(), Some("999999"));
        // 清除语义不受影响
        save(&c, "scrape.threads", None).unwrap();
        assert_eq!(stored(&c, "scrape.threads"), None);
    }

    /// #464 残余 3：展示口径与运行口径必须是同一个数字。
    ///
    /// 夹取原先只在保存侧与消费侧（`scrape_threads_from`），库里的存量脏值、
    /// 或环境变量写了 1000，设置页与 `/api/config` 仍原样显示 1000，而实际只跑
    /// 16 路——用户没法从界面判断自己填的值到底生效成什么。
    #[test]
    fn effective_value_for_bounded_int_is_clamped_for_display() {
        let c = db();
        let spec = find("scrape.threads").unwrap();
        // 旧版本写进去的存量值：绕过 save 的夹取，直接落库
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES ('scrape.threads','1000',0)",
            [],
        )
        .unwrap();
        assert_eq!(effective(&c, spec), (SCRAPE_THREADS_MAX.to_string(), "ui"));
        // 非正数夹到下限，范围内原样；非正数这两档正是 #464 残余 5 的复现位。
        for (raw, want) in [
            ("0", SCRAPE_THREADS_MIN),
            ("-3", SCRAPE_THREADS_MIN),
            ("5", 5),
            ("16", SCRAPE_THREADS_MAX),
        ] {
            // 绕过 save 的写侧夹取，模拟旧版本直接落库的存量值
            c.execute(
                "INSERT INTO preference (key, value, updated_at) VALUES ('scrape.threads', ?1, 0)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![raw],
            )
            .unwrap();
            assert_eq!(
                effective(&c, spec),
                (want.to_string(), "ui"),
                "库里存量值 {raw} 的展示口径不对"
            );
        }
        // 解析不了 → 默认值（运行时 `cached_i64` 也解析成 None → 默认值，
        // 两边给同一个数字，不能一边显示 abc 一边跑 8）
        c.execute(
            "UPDATE preference SET value='abc' WHERE key='scrape.threads'",
            [],
        )
        .unwrap();
        assert_eq!(effective(&c, spec), (spec.default.to_string(), "ui"));

        // 界面读的就是 snapshot：必须与 effective 一致
        let row = snapshot(&c)
            .into_iter()
            .find(|v| v["key"] == "scrape.threads")
            .expect("snapshot 必须包含 scrape.threads");
        assert_eq!(row["value"], spec.default);

        // 无边界登记的整数项保持原样，不被这条夹取误伤
        save(&c, "watch.interval_sec", Some("999999")).unwrap();
        let unbounded = find("watch.interval_sec").unwrap();
        assert_eq!(effective(&c, unbounded).0, "999999");
    }

    #[test]
    fn keys_live_in_one_namespace() {
        let c = db();
        let key = "scrape.min_score";
        save(&c, key, Some("0.88")).unwrap();
        // 裸键就是唯一的存储位置
        let raw: Option<String> = c
            .query_row(
                "SELECT value FROM preference WHERE key=?1",
                params![key],
                |r| r.get(0),
            )
            .ok();
        assert_eq!(raw.as_deref(), Some("0.88"));
        // 旧键不该被写出来
        let legacy: Option<String> = c
            .query_row(
                "SELECT value FROM preference WHERE key=?1",
                params![format!("config.{key}")],
                |r| r.get(0),
            )
            .ok();
        assert!(legacy.is_none(), "不该再写 config. 前缀的键");
        assert_eq!(stored(&c, key).as_deref(), Some("0.88"));
    }

    #[test]
    fn legacy_prefixed_keys_are_migrated_once() {
        let c = db();
        let key = "scrape.threads";
        // 老版本：值存在 config.<key> 里
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES (?1, '4', 0)",
            params![format!("config.{key}")],
        )
        .unwrap();
        // 迁移前也能读到（旧键回落）
        assert_eq!(stored(&c, key).as_deref(), Some("4"));

        assert_eq!(migrate_legacy_keys(&c), 1);
        // 值搬到裸键，旧键删除
        assert_eq!(stored(&c, key).as_deref(), Some("4"));
        let legacy_left: i64 = c
            .query_row(
                "SELECT count(*) FROM preference WHERE key=?1",
                params![format!("config.{key}")],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(legacy_left, 0);
        // 再跑一次没有可搬的了（幂等）
        assert_eq!(migrate_legacy_keys(&c), 0);
    }

    #[test]
    fn bare_key_wins_over_legacy_key() {
        let c = db();
        let key = "acoustid.enabled";
        // 裸键是「数据源页」写的、真正生效的那个
        save(&c, key, Some("0")).unwrap();
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES (?1, '1', 0)",
            params![format!("config.{key}")],
        )
        .unwrap();
        assert_eq!(migrate_legacy_keys(&c), 0, "裸键已有值就不搬");
        assert_eq!(stored(&c, key).as_deref(), Some("0"));
    }

    #[test]
    fn bool_parsing_is_forgiving() {
        let c = db();
        save(&c, "scrape.enabled", Some("off")).unwrap();
        assert_eq!(value_bool(&c, "scrape.enabled"), Some(false));
        save(&c, "scrape.enabled", Some("1")).unwrap();
        assert_eq!(value_bool(&c, "scrape.enabled"), Some(true));
    }

    #[test]
    fn source_enabled_distinguishes_unconfigured_off_and_default_off() {
        let c = db();
        // 未配置：沿用旧 spec 的默认值（AcoustID 默认开）
        assert_eq!(source_enabled(&c, "acoustid"), Some(true));
        // 默认关闭：Discogs 未配置时为关，不能被当成「未配置」误开
        assert_eq!(source_enabled(&c, "discogs"), Some(false));
        // 显式关闭
        save(&c, "acoustid.enabled", Some("0")).unwrap();
        assert_eq!(source_enabled(&c, "acoustid"), Some(false));
        // 未知源没有判定
        assert_eq!(source_enabled(&c, "not-a-source"), None);
    }

    // R298-L1：本用例原名带 `migration` 后缀 —— 迁移（`migrate_source_enabled`）已随
    // PR #298 删除，测试名不该再指向不存在的函数。
    #[test]
    fn source_enabled_keeps_explicit_off() {
        let c = db();
        save(&c, "acoustid.enabled", Some("0")).unwrap();
        assert_eq!(source_enabled(&c, "acoustid"), Some(false));
    }

    // R298-L1：本用例原名同样带 `migration` 后缀（那个迁移已删除）—— 这里只保留判定侧
    // 断言：默认关的源不被误开，默认开的源不被误关。
    #[test]
    fn source_enabled_does_not_enable_defaults() {
        let c = db();
        assert_eq!(source_enabled(&c, "discogs"), Some(false));
        assert_eq!(source_enabled(&c, "acoustid"), Some(true));
    }

    // issue #231 / R224-L1 —— 契约守卫（contract guard）：
    // 旧版本可能已在库里留下 `sources.<id>.enabled` 影子行（R24-F112-1 已删除其唯一写入方
    // `migrate_source_enabled`）；`source_enabled` **永不**读影子键，界面唯一入口是活旧键
    // SOURCE_ENABLED_LEGACY。若有人把判定改读影子键，下面的断言立刻失败（issue #113）。
    #[test]
    fn shadow_row_contract_guard() {
        assert_eq!(
            SOURCE_ENABLED_LEGACY.len(),
            5,
            "守卫须覆盖全部 5 个旧独立键；增删旧键须同步复核影子行契约"
        );
        for &(id, legacy) in SOURCE_ENABLED_LEGACY {
            // 两种初值都走一遍：即使库里残留影子行，判定也只读活旧键。
            for initial in ["0", "1"] {
                let flipped = if initial == "0" { "1" } else { "0" };
                let c = db();
                save(&c, legacy, Some(initial)).unwrap();
                let shadow = format!("sources.{id}.enabled");
                // 模拟旧版本迁移残留的影子行（唯一写入方已删除，但历史库可能仍存在）。
                save(&c, &shadow, Some(initial)).unwrap();

                let decided = source_enabled(&c, id);
                // 期望值用已知字面量换算，不复用生产的 parse_enabled，避免同义反复。
                assert_eq!(
                    decided,
                    Some(initial != "0"),
                    "{id}/{initial}: 判定只能读活旧键"
                );
                // 影子键翻到相反值、再翻回来，判定都必须纹丝不动。
                save(&c, &shadow, Some(flipped)).unwrap();
                assert_eq!(
                    source_enabled(&c, id),
                    decided,
                    "{id}: 翻转影子键不得改变判定"
                );
                save(&c, &shadow, Some(initial)).unwrap();
                assert_eq!(
                    source_enabled(&c, id),
                    decided,
                    "{id}: 影子键复位也不得改变判定"
                );
                // 界面改活旧键必须立即生效，哪怕影子键还停在旧值上。
                save(&c, legacy, Some(flipped)).unwrap();
                assert_eq!(
                    source_enabled(&c, id),
                    Some(flipped != "0"),
                    "{id}: 改活旧键必须立即生效"
                );
            }
        }
    }

    // issue #326 / R298-L2：**写侧**守卫——生产里不得有人往 `sources.<id>.enabled`
    // 命名空间写影子键。
    //
    // 背景：PR #298 删掉 `migrate_source_enabled` 影子键死写入后，`sources.<id>.enabled`
    // 的写入方只剩守卫自身的播种调用；全仓已无 `starts_with("sources…")` /
    // `LIKE 'sources%'` / 动态 `format!("sources…")` 的生产读写方。仓库层也没有
    // pref 键白名单守卫（`routes/config.rs` 只在 HTTP 边界拒未知键，
    // `config::snapshot()` 只遍历 SPECS），所以「重新引入影子键写入方」这类退化
    // 此前没有任何守卫能挡：读侧由 `shadow_row_contract_guard` 盯着，写侧无人看守。
    //
    // 本守卫只驱动两条落库路径：`config::save()`（= `PUT /api/config` 的落库路径，
    // 逐条 SPECS 写入再清除）与启动期 `migrate_legacy_keys()`。二者跑完后，
    // `preference` 表中 `sources.<id>.enabled`（含旧前缀命名空间
    // `config.sources.<id>.enabled`）的行数必须为 0。其它入口不在覆盖面内——
    // 例如 `/api/sources` 的 sources JSON、`proxy.<id>`、测试里的直接 SQL。
    //
    // R333-01：迁移只在旧键**有值**时才搬。若让迁移跑在空输入上，「迁移后不得出现
    // 影子行」恒真——复活一个「旧键有值才写影子行」的写入方（原 `migrate_source_enabled`
    // 的形态）也不会变红。所以下面在清空循环之后、迁移之前先播种迁移输入。
    //
    // 生产契约：`sources.<id>.enabled` 命名空间必须始终为空——不论写入方走不走
    // 统一配置层，只要落下这一行，本守卫立刻变红（守卫数的是行，不是调用点）。
    // 要开关某个源，用 SOURCE_ENABLED_LEGACY 里的活旧键或 `/api/sources` 的 sources JSON。
    //
    // 只用临时 SQLite（`db()` 走 `:memory:`），不触碰 NAS 真实库。
    #[test]
    fn no_production_writer_for_shadow_enabled_keys() {
        let c = db();
        // 每个 SPECS 配置项都走一遍「写入 → 清除」：`config::save()` 这条落库路径
        // 写了影子行就会在这里被抓到（其它入口不在覆盖面内，见上面的说明）。
        for spec in SPECS {
            save(&c, spec.key, Some("1")).unwrap();
            assert_eq!(
                shadow_enabled_row_count(&c),
                0,
                "保存 {} 后不得留下 sources.<id>.enabled 影子行",
                spec.key
            );
            save(&c, spec.key, None).unwrap();
            assert_eq!(
                shadow_enabled_row_count(&c),
                0,
                "清除 {} 后不得留下 sources.<id>.enabled 影子行",
                spec.key
            );
        }
        // R333-01：播种迁移的**真实输入**，否则迁移跑在空表上，下面「迁移后无影子行」
        // 恒真。顺序有讲究：`save()` 会顺手删掉同名旧 `config.<key>` 键，所以先播 5 个
        // 旧独立键，再播 26 个 SPECS 旧键，保证两者在迁移前同时就位。
        for &(_, legacy) in SOURCE_ENABLED_LEGACY {
            save(&c, legacy, Some("1")).unwrap();
        }
        for spec in SPECS {
            save(&c, &legacy_pref_key(spec.key), Some("1")).unwrap();
        }
        // 播种自证：先确认输入真的在库里，守卫才不是空转。
        for &(_, legacy) in SOURCE_ENABLED_LEGACY {
            assert_eq!(
                read_pref(&c, legacy).as_deref(),
                Some("1"),
                "播种：旧独立键 {legacy} 必须就位，否则迁移路径守不住影子写入方"
            );
        }
        for spec in SPECS {
            assert_eq!(
                read_pref(&c, &legacy_pref_key(spec.key)).as_deref(),
                Some("1"),
                "播种：{} 的旧键必须就位",
                spec.key
            );
        }
        // 启动期迁移路径同样不许写影子键。
        let moved = migrate_legacy_keys(&c);
        assert!(
            moved > 0,
            "迁移必须真的搬了数据（R333-01）：空输入下本用例发现不了影子写入方"
        );
        // 迁移确实消费了播种的输入：26 个裸键都拿到值，旧 `config.<key>` 键被清掉。
        for spec in SPECS {
            assert_eq!(
                stored(&c, spec.key).as_deref(),
                Some("1"),
                "迁移必须把 {} 的旧键值搬到裸键",
                spec.key
            );
            assert!(
                read_pref(&c, &legacy_pref_key(spec.key)).is_none(),
                "迁移后 {} 的旧键应被删除",
                legacy_pref_key(spec.key)
            );
        }
        assert_eq!(
            shadow_enabled_row_count(&c),
            0,
            "启动期迁移不得写 sources.<id>.enabled 影子行"
        );
    }

    /// `preference` 表里 `sources.<id>.enabled` 命名空间的行数（写侧守卫用）。
    ///
    /// R333-03：一并覆盖旧前缀命名空间 `config.sources.<id>.enabled`——那是同一批影子键
    /// 带 `config.` 前缀的形态，只认裸键会漏掉。加宽不会让断言假绿：播种的旧键是
    /// `config.<SPECS key>`（如 `config.watch.enabled`），两条 `LIKE` 都不匹配。
    fn shadow_enabled_row_count(c: &Connection) -> i64 {
        c.query_row(
            "SELECT COUNT(*) FROM preference \
             WHERE key LIKE 'sources.%.enabled' OR key LIKE 'config.sources.%.enabled'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    }

    // issue #113：所有已登记数据源都必须有判定，不能让 unwrap_or(true) 误开用户已关的源。
    #[test]
    fn source_enabled_covers_every_registered_source_id() {
        let c = db();
        for id in [
            "acoustid",
            "discogs",
            "qq",
            "netease",
            "musicbrainz",
            "nfo",
            "caa",
            "coverart",
            crate::coversource::CAA_SOURCE_ID,
            "itunes",
            "text-fallback",
        ] {
            assert!(source_enabled(&c, id).is_some(), "{id} 必须可判定");
        }
        assert_eq!(source_enabled(&c, "not-a-source"), None);
    }

    // issue #113：MB / NFO 的真开关在 /api/sources 的 sources JSON 里。
    #[test]
    fn source_enabled_reads_sources_json_switches() {
        let c = db();
        let mut list = crate::sources::defaults();
        list[0].enabled = false; // MusicBrainz
        crate::sources::save(&c, &list).unwrap();
        assert_eq!(source_enabled(&c, "musicbrainz"), Some(false));
        assert_eq!(source_enabled(&c, "nfo"), Some(true));
    }

    // issue #113 评审残留：清空界面值后回落到默认，不能从残留的影子键复活旧值。
    // 影子键的唯一写入方（R24-F112-1 已删除）不复存在，但历史库可能仍留有影子行。
    #[test]
    fn clearing_ui_value_returns_to_default_even_with_shadow_row() {
        let c = db();
        save(&c, "acoustid.enabled", Some("0")).unwrap();
        save(&c, "sources.acoustid.enabled", Some("0")).unwrap(); // 历史库残留的影子行
        save(&c, "acoustid.enabled", None).unwrap();
        assert_eq!(source_enabled(&c, "acoustid"), Some(true));
    }

    // issue #113 附带：旧键里的 "0 " 不能被当成开。
    #[test]
    fn source_enabled_trims_legacy_value() {
        let c = db();
        c.execute(
            "INSERT INTO preference (key, value, updated_at) VALUES ('acoustid.enabled', '0 ', 0)",
            [],
        )
        .unwrap();
        assert_eq!(source_enabled(&c, "acoustid"), Some(false));
    }

    // issue #113 新 High（R23-F112-1）：scrape.text_fallback 是 #101 点名要统一的旧独立配置，
    // 用户显式关闭 MB 文本兜底后统一判定必须反映，且切换必须立即生效。
    #[test]
    fn source_enabled_covers_text_fallback_gate() {
        let c = db();
        // 未配置：沿用 scrape.text_fallback 的 spec 默认值（1 = 开）
        assert_eq!(source_enabled(&c, "text-fallback"), Some(true));
        // 用户在 /api/config 显式关闭 MB 文本兜底
        save(&c, "scrape.text_fallback", Some("0")).unwrap();
        assert_eq!(source_enabled(&c, "text-fallback"), Some(false));
        // 界面重新打开，立即生效
        save(&c, "scrape.text_fallback", Some("1")).unwrap();
        assert_eq!(source_enabled(&c, "text-fallback"), Some(true));
    }

    // issue #113 / R23-F112-1：MB 源开着但文本兜底显式关闭时，合成门闩必须为关；
    // 切换开关后立即恢复，不能让 MB 文本兜底请求复活。
    #[test]
    fn mb_text_fallback_gate_keeps_explicit_off() {
        let c = db();
        assert_eq!(source_enabled(&c, "musicbrainz"), Some(true));
        assert!(mb_text_fallback_enabled(&c));
        save(&c, "scrape.text_fallback", Some("0")).unwrap();
        assert!(
            !mb_text_fallback_enabled(&c),
            "显式关闭后不发 MB 文本兜底请求"
        );
        save(&c, "scrape.text_fallback", Some("1")).unwrap();
        assert!(mb_text_fallback_enabled(&c), "重新打开后立即恢复");
    }
}
