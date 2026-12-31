//! 整理归档（SC6）：模板渲染 → 预演 → 原子移动 → 一键反向。
//!
//! 规则：
//! - 目标必须落在库根之内（模板产出的相对路径 join root）；
//! - 目标已存在 → 默认跳过（`skip`）；`keep-both` 时唯一化目标名再移动，文件不丢失（#998）；
//! - 移动单文件原子（同卷 rename），失败不中断整批；反向清单记在 data_dir。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use mt_core::{Template, TrackId};

/// 默认整理模板。
///
/// 两个「常常缺失」的字段——年份与碟号——收进条件段 `[...]`：条件段内任一字段为空就
/// 整段丢弃，所以字段为空时只少那一段，不会把旁边的字面量 `-` 孤零零留下。
/// 改前 `{year} - {album}` 与 `{disc:02}-{track:02}` 里的 `-` 会留在原处，于是
/// 无年份的专辑进「- 叶惠美」、无碟号的曲目变成「-01 晴天.flac」——以破折号开头的
/// 畸形路径段（#498 验收 5）。
///
/// 字段齐全时渲染结果与旧模板**逐字一致**（`2003 - 叶惠美/01-01 晴天.flac`），
/// 所以已经整理好的库不会被判成「还能再移一次」。
pub const DEFAULT_TEMPLATE: &str =
    "{album_artist}/[{year} - ]{album}/[{disc:02}-]{track:02} {title}";

#[derive(Debug, Clone, serde::Serialize)]
pub struct PlanRow {
    pub track_id: i64,
    pub old_rel: String,
    pub new_rel: String,
    /// ok | skip-in-place | skip-exists | skip-conflict | keep-both | skip-missing-field | skip-locked | skip-no-root
    pub status: String,
    /// 同批里先占住目标的那首的 track_id；只有 `skip-conflict` 有值。
    pub conflict_with: Option<i64>,
}

/// 整理冲突策略（#998 第一步：后端支持「保留两份」）。
///
/// - [`OrganizeStrategy::Skip`]：现状——目标已存在一律跳过（逐字节不变）。
/// - [`OrganizeStrategy::KeepBoth`]：目标已存在时唯一化目标名（`Song (2).flac`）再移动，
///   文件绝不丢失；反向清单记实际新路径，一键反向仍可还原。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrganizeStrategy {
    Skip,
    KeepBoth,
}

impl OrganizeStrategy {
    /// 接口层的策略字符串（#1030）：未提供时调用方按 `Skip` 处理；
    /// 这里只认 `skip` / `keep-both`，其余（含旧的 `overwrite`）返回 `None` 由路由回 400。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "skip" => Some(Self::Skip),
            "keep-both" => Some(Self::KeepBoth),
            _ => None,
        }
    }
}

/// 执行结果的逐行记录：每首受影响的曲目一行，成功/失败/跳过都能归属到具体曲目。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ApplyRow {
    pub track_id: i64,
    pub old_rel: String,
    pub new_rel: String,
    /// moved | failed | skipped
    pub status: String,
    pub reason: Option<String>,
    /// 机器可读的原因码（#514 第 4 条）。
    ///
    /// `reason` 是后端写死的中文串，英文/繁体界面直接铺给用户就是中文——
    /// 同一类问题在复核页已经用「原因码 → i18n 键」解过
    /// （`web/src/features/review/reasonLabel.ts`）。这里给出同样的码，
    /// 前端翻成 i18n 键再交给 `t()`；查不到码时原样显示 `reason`。
    ///
    /// 只在原因**整句固定**时给码；带运行时细节的（OS 错误文本）不给码，
    /// 以免把「为什么失败」的细节换成一句泛泛的标签。
    pub reason_code: Option<String>,
    /// 同批里先占住目标的那首的 track_id；只有批内冲突（batch-conflict）有值。
    pub conflict_with: Option<i64>,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct ApplyReport {
    pub moved: usize,
    pub failed: usize,
    pub skipped: usize,
    /// 兼容旧前端：失败摘要（“<路径>: <原因>”），逐行原因另见 rows。
    pub failures: Vec<String>,
    pub rows: Vec<ApplyRow>,
    pub journal: String,
}

impl ApplyReport {
    fn record(&mut self, row: &PlanRow, status: &str, reason: Option<String>, code: Option<&str>) {
        self.record_to(row, &row.new_rel, status, reason, code);
    }

    /// 与 [`Self::record`] 相同，但允许覆盖实际目标路径（keep-both 唯一化后，
    /// 实际落点与 `row.new_rel` 不同，逐行结果要反映真实路径）。
    fn record_to(
        &mut self,
        row: &PlanRow,
        actual_new: &str,
        status: &str,
        reason: Option<String>,
        code: Option<&str>,
    ) {
        self.rows.push(ApplyRow {
            track_id: row.track_id,
            old_rel: row.old_rel.clone(),
            new_rel: actual_new.to_string(),
            status: status.to_string(),
            reason,
            reason_code: code.map(|c| c.to_string()),
            conflict_with: row.conflict_with,
        });
    }

    /// 失败：同时写兼容用的 failures 摘要与该行的逐行原因。
    fn fail(&mut self, row: &PlanRow, summary: String, reason: String, code: Option<&str>) {
        self.failed += 1;
        self.failures.push(summary);
        self.record(row, "failed", Some(reason), code);
    }

    fn skip(&mut self, row: &PlanRow, reason: String, code: Option<&str>) {
        self.skipped += 1;
        self.record(row, "skipped", Some(reason), code);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OrganizeError {
    #[error("数据库: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("模板: {0}")]
    Template(#[from] mt_core::TemplateError),
    #[error("版本链: {0}")]
    Repo(#[from] mt_db::RepoError),
}

/// 冲突状态：Skip 时保留 `skip-exists` / `skip-conflict`，KeepBoth 时统一为 `keep-both`（待唯一化）。
fn conflict_status(strategy: OrganizeStrategy, skip_status: &'static str) -> &'static str {
    match strategy {
        OrganizeStrategy::Skip => skip_status,
        OrganizeStrategy::KeepBoth => "keep-both",
    }
}

/// 唯一化目标路径（#998 keep-both）：`base.ext` → `base (2).ext` → `base (3).ext`…
/// 直到既不在磁盘上、也没被本批更早的行占住为止。
///
/// 返回 `(绝对路径, 相对路径)`。`used` 是本批已认领的目标绝对路径集合，
/// 用于防止批内两首算到同一个唯一名（文件系统状态在顺序 rename 后已足够，
/// 这里再存一份内存集合只是防御性加固）。
///
/// 相对路径一律用 `/` 分隔（DB 列 `rel_path`、前端预览与逐行结果都按 POSIX 口径），
/// 不能直接返回 `PathBuf::join` 的产物——它在 Windows 上会给出 `\`。
fn unique_target_with<F: Fn(&Path) -> bool>(
    root: &Path,
    new_rel: &str,
    used: &mut std::collections::HashSet<PathBuf>,
    exists: F,
) -> (PathBuf, PathBuf) {
    let candidate = root.join(new_rel);
    if !exists(&candidate) && !used.contains(&candidate) {
        used.insert(candidate.clone());
        return (candidate, PathBuf::from(new_rel));
    }
    let path = Path::new(new_rel);
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let parent_text = parent.to_string_lossy();
    let parent_text = parent_text.trim_end_matches(['/', '\\']);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let ext = path.extension().and_then(|e| e.to_str());
    let mut n: u32 = 2;
    loop {
        let mut name = format!("{stem} ({n})");
        if let Some(e) = ext {
            name.push('.');
            name.push_str(e);
        }
        let rel = if parent_text.is_empty() {
            PathBuf::from(&name)
        } else {
            PathBuf::from(format!("{parent_text}/{name}"))
        };
        let abs = root.join(&rel);
        if !exists(&abs) && !used.contains(&abs) {
            used.insert(abs.clone());
            return (abs, rel);
        }
        n += 1;
    }
}

fn unique_target(
    root: &Path,
    new_rel: &str,
    used: &mut std::collections::HashSet<PathBuf>,
) -> (PathBuf, PathBuf) {
    unique_target_with(root, new_rel, used, |p| p.exists())
}

fn root_of(conn: &Connection, track_id: i64) -> Result<Option<PathBuf>, OrganizeError> {
    let library_id: i64 = conn.query_row(
        "SELECT library_id FROM track WHERE id=?1",
        params![track_id],
        |r| r.get(0),
    )?;
    let root: Option<String> = conn
        .query_row(
            "SELECT path FROM library_root WHERE library_id=?1 AND is_active=1 ORDER BY id LIMIT 1",
            params![library_id],
            |r| r.get(0),
        )
        .ok();
    Ok(root.map(PathBuf::from))
}

/// 预演：为每首（含标题/艺术家/专辑字段的）曲目渲染目标路径。
///
/// 两遍：第一遍算目标路径与锁/缺字段状态；第二遍按 `(库根, 目标相对路径)`
/// 分组判冲突——目标已在磁盘上则整组 `skip-exists`，否则组内第一首
/// （track_id 最小，查询已按 id 排序）保持 `ok`，其余标 `skip-conflict`
/// 并用 `conflict_with` 指向它。同批多首渲染到同一目标不再谎报 0 冲突。
pub fn plan_organize(conn: &Connection, template: &str) -> Result<Vec<PlanRow>, OrganizeError> {
    plan_organize_with_strategy(conn, template, OrganizeStrategy::Skip)
}

/// [`plan_organize`] 的带策略版本（#998）：默认走 [`OrganizeStrategy::Skip`]，
/// 行为与 `plan_organize` 逐字节一致；`KeepBoth` 时把冲突行标成 `keep-both`（待唯一化）。
pub fn plan_organize_with_strategy(
    conn: &Connection,
    template: &str,
    strategy: OrganizeStrategy,
) -> Result<Vec<PlanRow>, OrganizeError> {
    let tpl = Template::parse(template)?;
    let tracks: Vec<(i64, String)> = {
        let mut stmt =
            conn.prepare("SELECT id, rel_path FROM track WHERE status != 'trashed' ORDER BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    // 第一遍：目标路径 + 锁/缺字段。`pending` 表示还要等第二遍判磁盘/批内冲突。
    let mut staged: Vec<(PlanRow, Option<PathBuf>)> = Vec::new();
    for (tid, rel) in tracks {
        let Some(mut tags) = mt_db::current_tags(conn, TrackId(tid))? else {
            continue;
        };
        // 标签惯例：单艺人专辑的 album_artist 常缺省，回退用 artist
        if tags.album_artist.is_none() {
            tags.album_artist = tags.artist.clone();
        }
        let missing = tags.title.is_none() || tags.album_artist.is_none() || tags.album.is_none();
        let ext = Path::new(&rel).extension().and_then(|e| e.to_str());
        let mut rendered = tpl.render_file(&tags, ext);
        // render_file 不追加扩展名（设计模板里文件名部分不带 .ext），由组织层补上
        if let Some(e) = ext {
            let with_ext = format!(".{e}");
            if !rendered.ends_with(&with_ext) {
                rendered.push_str(&with_ext);
            }
        }
        let new_rel = rendered;
        let locked = crate::locks::blocked_for_track(
            conn,
            tid,
            crate::locks::library_of(conn, tid).unwrap_or(0),
            false,
            crate::locks::Op::Move,
            None,
            false,
        )
        .unwrap_or(None)
        .is_some();
        let root = root_of(conn, tid)?;
        let status = if locked {
            "skip-locked"
        } else if missing {
            "skip-missing-field"
        } else if root.is_none() {
            // 没有可写库根：单独一个状态，不与「目标已存在」共用（#601 R4）。
            //
            // 旧实现把它并进 `skip-exists`，执行层于是给出
            // `reason_code = "target-exists"` / 「目标已存在」，
            // 英文界面显示 "Target already exists" —— 而磁盘上根本没有那个文件，
            // 用户会去找一个不存在的同名冲突。真实成因是库根缺失（不可写/未挂载），
            // 修法是挂回库根，不是删除某个文件。
            //
            // 前端无需改动：`reasonLabel.ts` 早已有 `no-root` →「无库根」的映射，
            // 且它不计入「首冲突」（冲突只数 `skip-exists` / `skip-conflict`）。
            "skip-no-root"
        } else {
            "pending"
        };
        staged.push((
            PlanRow {
                track_id: tid,
                old_rel: rel,
                new_rel,
                status: status.to_string(),
                conflict_with: None,
            },
            root,
        ));
    }

    // 第二遍：同一 (库根, 目标相对路径) 归为一组，批内重复目标也是冲突。
    let mut groups: BTreeMap<(PathBuf, String), Vec<usize>> = BTreeMap::new();
    for (i, (row, root)) in staged.iter().enumerate() {
        if row.status != "pending" {
            continue;
        }
        if let Some(root) = root {
            groups
                .entry((root.clone(), row.new_rel.clone()))
                .or_default()
                .push(i);
        }
    }
    for ((root, new_rel), idxs) in groups {
        // 已就位的曲目（当前相对路径就是模板算出的目标）不需要移动，
        // 也不该被当成「目标已存在」的冲突——否则执行完重新预演会显示
        // 「0 首将移动、N 首冲突」（#483 现象里那句重算结果的直接原因）。
        //
        // 「已就位」按**路径相等 + 文件确实在磁盘上**定义（#518 第 3 条）：
        // 只按路径相等的话，库外删掉的文件会被报成「已就位」，执行时又走
        // `apply_organize` 的 `源不存在` 失败——预览与执行两套口径。这里只认
        // 真的还在的那一首，缺失的落回下面的正常路径，由执行阶段如实报失败。
        let in_place: Vec<usize> = idxs
            .iter()
            .copied()
            .filter(|&i| staged[i].0.old_rel == new_rel && root.join(&staged[i].0.old_rel).exists())
            .collect();
        if !in_place.is_empty() {
            for i in in_place {
                staged[i].0.status = "skip-in-place".to_string();
            }
            // 目标已被那首「已就位」的曲目占住：同组其他曲目按策略处理——
            // Skip 仍按已存在跳过，KeepBoth 则标待唯一化。
            for i in idxs {
                if staged[i].0.status == "pending" {
                    staged[i].0.status = conflict_status(strategy, "skip-exists").to_string();
                }
            }
            continue;
        }
        if root.join(&new_rel).exists() {
            for i in idxs {
                staged[i].0.status = conflict_status(strategy, "skip-exists").to_string();
            }
            continue;
        }
        // 行按 track_id 升序，组内第一首占住目标，其余指向它。
        let mut it = idxs.into_iter();
        let Some(first) = it.next() else {
            continue;
        };
        let first_id = staged[first].0.track_id;
        staged[first].0.status = "ok".to_string();
        for i in it {
            staged[i].0.status = conflict_status(strategy, "skip-conflict").to_string();
            staged[i].0.conflict_with = Some(first_id);
        }
    }
    // KeepBoth 预演（#1083/R138）：按 apply 的行序模拟一次移动，把 keep-both 行的
    // new_rel 直接算成实际唯一化落点（目标已占用 / 批内冲突 / (2) 也占用…）。
    // apply 会重新预演再对 new_rel 调 unique_target；预测名本身可用时 idempotent，
    // 因此预览与执行落点一致。Skip 策略不进入此段，行为不变。
    if strategy == OrganizeStrategy::KeepBoth {
        let mut used = std::collections::HashSet::<PathBuf>::new();
        // 前序行移走的旧路径：顺序执行到后面的 unique_target 时这些路径已不存在。
        let mut vacated = std::collections::HashSet::<PathBuf>::new();
        for (row, root) in staged.iter_mut() {
            let Some(root) = root.as_ref() else {
                continue;
            };
            if row.status == "ok" {
                let abs = root.join(&row.new_rel);
                if used.contains(&abs) {
                    // 后序 ok 行的目标已被前序 keep-both 的预测唯一化名占用：按 KeepBoth
                    // 语义改成保留两份并预测下一个唯一名，否则执行时该 ok 行会因目标
                    // 已存在而失败（#1093/R200）。
                    row.status = "keep-both".to_string();
                    let (new_abs, rel) = unique_target_with(root, &row.new_rel, &mut used, |p| {
                        p.exists() && !vacated.contains(p)
                    });
                    row.new_rel = rel.to_string_lossy().into_owned();
                    used.insert(new_abs);
                } else {
                    used.insert(abs);
                }
                vacated.insert(root.join(&row.old_rel));
            } else if row.status == "keep-both" {
                let (abs, rel) = unique_target_with(root, &row.new_rel, &mut used, |p| {
                    p.exists() && !vacated.contains(p)
                });
                row.new_rel = rel.to_string_lossy().into_owned();
                used.insert(abs);
                vacated.insert(root.join(&row.old_rel));
            }
        }
    }
    Ok(staged.into_iter().map(|(row, _)| row).collect())
}

fn journal_path(data_dir: &Path) -> PathBuf {
    data_dir.join("organize-journal.jsonl")
}

/// 是否存在待撤销的整理（反向清单存在且非空）。
///
/// 只做只读检查，不动任何文件；供前端在「恢复上次」没有可撤销内容时禁用按钮
/// （#487 验收 1 后半：0 数据一律禁用）。
pub fn has_reverse_journal(data_dir: &Path) -> bool {
    std::fs::metadata(journal_path(data_dir))
        .map(|m| m.len() > 0)
        .unwrap_or(false)
}

/// 执行（只移动 status=ok 的行）；每动一步先记反向清单再 rename。
///
/// 每一行（移动 / 失败 / 跳过）都会产出一条 [`ApplyRow`]，失败原因随之归属到具体曲目；
/// 旧的 `failures` 摘要继续保留以兼容既有调用方。
pub fn apply_organize(
    conn: &Connection,
    data_dir: &Path,
    rows: &[PlanRow],
) -> Result<ApplyReport, OrganizeError> {
    apply_organize_with_strategy(conn, data_dir, rows, OrganizeStrategy::Skip)
}

/// [`apply_organize`] 的带策略版本（#998）：默认走 [`OrganizeStrategy::Skip`]，
/// 行为与 `apply_organize` 逐字节一致；`KeepBoth` 时把 `keep-both` 行唯一化后移动。
pub fn apply_organize_with_strategy(
    conn: &Connection,
    data_dir: &Path,
    rows: &[PlanRow],
    strategy: OrganizeStrategy,
) -> Result<ApplyReport, OrganizeError> {
    let jp = journal_path(data_dir);
    let mut rep = ApplyReport {
        journal: jp.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut jout = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&jp)?;
    // keep-both 已认领的目标绝对路径（防御性：文件系统状态在顺序 rename 后已足够，
    // 这里再存一份内存集合防止批内两首算到同一个唯一名）。
    let mut used: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for row in rows {
        let is_keep_both = strategy == OrganizeStrategy::KeepBoth && row.status == "keep-both";
        if row.status != "ok" && !is_keep_both {
            let (reason, code) = match row.status.as_str() {
                "skip-in-place" => ("已就位".to_string(), Some("in-place")),
                "skip-exists" => ("目标已存在".to_string(), Some("target-exists")),
                "skip-conflict" => match row.conflict_with {
                    Some(id) => (format!("与第 {id} 首目标相同"), Some("batch-conflict")),
                    None => (
                        "与同批其他曲目的目标相同".to_string(),
                        Some("batch-conflict"),
                    ),
                },
                "skip-locked" => ("被锁阻止".to_string(), Some("locked")),
                "skip-missing-field" => ("缺字段".to_string(), Some("missing-field")),
                // 库根缺失是独立成因，不能借用 `target-exists` 的码与文案（#601 R4）。
                "skip-no-root" => ("无库根".to_string(), Some("no-root")),
                other => (format!("预演状态 {other}"), Some("plan-status")),
            };
            rep.skip(row, reason, code);
            continue;
        }
        let root = match root_of(conn, row.track_id)? {
            Some(r) => r,
            None => {
                rep.fail(
                    row,
                    format!("{}: 无库根", row.old_rel),
                    "无库根".to_string(),
                    Some("no-root"),
                );
                continue;
            }
        };
        let library_id = match crate::locks::library_of(conn, row.track_id) {
            Some(id) => id,
            None => {
                rep.fail(
                    row,
                    format!("{}: 无所属库", row.old_rel),
                    "无所属库".to_string(),
                    Some("no-library"),
                );
                continue;
            }
        };
        // nomove（以及 readonly / engine / selfprotect）拦整理归档的移动。
        match crate::locks::blocked_for_track(
            conn,
            row.track_id,
            library_id,
            false,
            crate::locks::Op::Move,
            None,
            false,
        ) {
            Ok(Some(reason)) => {
                rep.fail(
                    row,
                    format!("{}: {reason}", row.old_rel),
                    reason,
                    Some("locked"),
                );
                continue;
            }
            Err(e) => {
                // 与 `create_dir_all` / `rename` 同口径：`e` 是数据库错误原文，
                // 细节本身就是「为什么失败」，放在 `reason` 里原样透传、不给原因码。
                // 不给码还有一层原因：`reason` 若拼上中文前缀「锁查询失败」，
                // 英文/繁体界面就会漏出中文（正是本切片要解决的问题），
                // 而 `e` 本身是语言中立的。完整中文摘要仍在 `failures[]` 里。
                rep.fail(
                    row,
                    format!("{}: 锁查询失败 {e}", row.old_rel),
                    e.to_string(),
                    None,
                );
                continue;
            }
            Ok(None) => {}
        }
        let src = root.join(&row.old_rel);
        // keep-both：目标已存在时唯一化目标名（`Song (2).flac`）；skip 保持原目标。
        let (dst, actual_new_rel) = if is_keep_both {
            let (abs, rel) = unique_target(&root, &row.new_rel, &mut used);
            (abs, rel.to_string_lossy().into_owned())
        } else {
            (root.join(&row.new_rel), row.new_rel.clone())
        };
        if !src.exists() {
            rep.fail(
                row,
                format!("{}: 源不存在", row.old_rel),
                "源不存在".to_string(),
                Some("source-missing"),
            );
            continue;
        }
        // 第三道防线：预演后到执行前目标可能刚被别人占住。
        // keep-both 的 `unique_target` 已保证 dst 不存在，这条对 keep-both 恒不触发。
        if dst.exists() {
            rep.fail(
                row,
                format!("{}: 目标已存在", row.new_rel),
                "目标已存在".to_string(),
                Some("target-exists"),
            );
            continue;
        }
        if let Some(parent) = dst.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            // 原因里带 OS 原文（为什么失败），不给原因码——泛化标签会盖掉细节
            rep.fail(row, format!("{}: {e}", row.new_rel), e.to_string(), None);
            continue;
        }
        // 先记反向清单（旧 → 新），保证故障时也能反向；keep-both 记实际唯一化后的新路径。
        let line = serde_json::json!({
            "old": row.old_rel,
            "new": actual_new_rel,
            "track": row.track_id
        });
        if jout
            .write_all(line.to_string().as_bytes())
            .and_then(|_| jout.write_all(b"\n"))
            .is_err()
        {
            rep.fail(
                row,
                format!("{}: 记反向清单失败", row.old_rel),
                "记反向清单失败".to_string(),
                Some("journal-failed"),
            );
            continue;
        }
        match std::fs::rename(&src, &dst) {
            Ok(()) => {
                conn.execute(
                    "UPDATE track SET rel_path=?2, path_key=?3 WHERE id=?1",
                    params![
                        row.track_id,
                        actual_new_rel.replace('\\', "/"),
                        actual_new_rel.to_lowercase()
                    ],
                )?;
                rep.moved += 1;
                rep.record_to(row, &actual_new_rel, "moved", None, None);
            }
            Err(e) => {
                // 同上：OS 原文是失败原因本身，不给原因码
                rep.fail(row, format!("{}: {e}", row.old_rel), e.to_string(), None);
            }
        }
    }
    Ok(rep)
}

/// 一键反向：按清单把文件移回旧路径（目标已不存在则跳过，不覆盖）。
pub fn reverse_organize(conn: &Connection, data_dir: &Path) -> Result<ApplyReport, OrganizeError> {
    let jp = journal_path(data_dir);
    let mut rep = ApplyReport {
        journal: jp.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let text = std::fs::read_to_string(&jp).unwrap_or_default();
    let mut lines: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    // 新 → 旧，倒序执行
    lines.reverse();
    for line in &lines {
        let old = line["old"].as_str().unwrap_or("").to_string();
        let new = line["new"].as_str().unwrap_or("").to_string();
        let track = line["track"].as_i64().unwrap_or(0);
        let root = match root_of(conn, track) {
            Ok(Some(r)) => r,
            _ => {
                rep.failed += 1;
                continue;
            }
        };
        let src = root.join(&new);
        let dst = root.join(&old);
        if !src.exists() {
            continue; // 已不在原位，跳过（不破坏现状）
        }
        if dst.exists() {
            rep.failed += 1;
            rep.failures.push(format!("{old}: 目标已存在"));
            continue;
        }
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::rename(&src, &dst) {
            Ok(()) => {
                let _ = conn.execute(
                    "UPDATE track SET rel_path=?2, path_key=?3 WHERE id=?1",
                    params![track, old.replace('\\', "/"), old.to_lowercase()],
                );
                rep.moved += 1;
            }
            Err(e) => {
                rep.failed += 1;
                rep.failures.push(format!("{old}: {e}"));
            }
        }
    }
    let _ = std::fs::remove_file(&jp);
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        dir: PathBuf,
        conn: Connection,
    }

    fn env(name: &str) -> Env {
        let dir = std::env::current_dir()
            .unwrap()
            .join("target/tmp-test")
            .join(format!("mt-org-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let conn = mt_db::open_migrated(dir.join("data/t.db")).unwrap();
        conn.execute(
            "INSERT INTO library (name, base_dir) VALUES ('主库', ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO library_root (library_id, path) VALUES (1, ?1)",
            params![dir.join("root").to_string_lossy()],
        )
        .unwrap();
        Env { dir, conn }
    }

    fn seed_track(
        conn: &Connection,
        rel: &str,
        title: &str,
        artist: &str,
        album: &str,
        year: i32,
    ) -> i64 {
        seed_track_disc(conn, rel, title, artist, album, Some(year), Some(1))
    }

    fn seed_track_disc(
        conn: &Connection,
        rel: &str,
        title: &str,
        artist: &str,
        album: &str,
        year: Option<i32>,
        disc: Option<u32>,
    ) -> i64 {
        conn.execute(
            "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, ?1, ?2)",
            params![rel.to_lowercase(), rel],
        )
        .unwrap();
        let tid = conn.last_insert_rowid();
        let commit = mt_db::create_commit(conn, Some(1), "test", Some("seed")).unwrap();
        let tags = mt_core::TagSet {
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            album_artist: Some(artist.to_string()),
            album: Some(album.to_string()),
            track_no: Some(1),
            disc_no: disc,
            year,
            ..Default::default()
        };
        mt_db::save_version(conn, TrackId(tid), commit, &tags).unwrap();
        tid
    }

    /// #498 验收 5 的端到端形态：无碟号曲目用默认模板真的**移动一次**，
    /// 落点是 `01 晴天.flac`（不是 `-01 晴天.flac`），移动后重新预演必须是「已就位」
    /// ——既不报冲突也不报「还要再移一次」。
    #[test]
    fn default_template_moves_without_disc_and_then_reports_in_place() {
        let e = env("default-apply-nodisc");
        std::fs::write(e.dir.join("root/a.flac"), b"x").unwrap();
        let tid = seed_track_disc(
            &e.conn,
            "a.flac",
            "晴天",
            "周杰伦",
            "叶惠美",
            Some(2003),
            None,
        );
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].new_rel, "周杰伦/2003 - 叶惠美/01 晴天.flac");

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 1, "应移动 1 首: {:?}", rep.failures);
        let moved_to: String = e
            .conn
            .query_row(
                "SELECT rel_path FROM track WHERE id=?1",
                params![tid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(moved_to, "周杰伦/2003 - 叶惠美/01 晴天.flac");
        assert!(
            e.dir
                .join("root/周杰伦/2003 - 叶惠美/01 晴天.flac")
                .exists(),
            "目标文件应真的落在磁盘上"
        );

        // 重新预演：曲目已在目标位置 → skip-in-place，不该再报「还能移 1 首」。
        let again = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].status, "skip-in-place");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 同一条规则的另一半：**缺年份**的专辑也不能留下字面量 `-`。
    /// `{year} - {album}` 在 year 为空时渲染成「- 叶惠美」，于是整张专辑的路径
    /// 都以「- 」开头。年份与碟号必须连分隔符一起放进条件段。
    #[test]
    fn default_template_omits_year_segment_when_no_year() {
        let e = env("default-noyear");
        std::fs::write(e.dir.join("root/a.flac"), b"x").unwrap();
        seed_track_disc(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", None, Some(1));
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].new_rel, "周杰伦/叶惠美/01-01 晴天.flac",
            "无年份时不应出现「- 」前缀目录：{}",
            rows[0].new_rel
        );
        assert!(
            !rows[0].new_rel.split('/').any(|seg| seg.starts_with('-')),
            "目标路径不应有以 `-` 开头的段：{}",
            rows[0].new_rel
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    #[test]
    fn plan_renders_and_skips_conflicts() {
        let e = env("plan");
        std::fs::write(e.dir.join("root/a.flac"), b"x").unwrap();
        seed_track(&e.conn, "a.flac", "以父之名", "周杰伦", "叶惠美", 2003);
        // 占住目标
        std::fs::create_dir_all(e.dir.join("root/周杰伦/2003 - 叶惠美")).unwrap();
        std::fs::write(
            e.dir.join("root/周杰伦/2003 - 叶惠美/01-01 以父之名.flac"),
            b"y",
        )
        .unwrap();
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].new_rel, "周杰伦/2003 - 叶惠美/01-01 以父之名.flac");
        assert_eq!(rows[0].status, "skip-exists");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #498 验收 5：默认模板在**没有碟号**时必须整段省掉碟号，而不是留下字面量 `-`，
    /// 否则单碟专辑的曲目会被整理成 `-01 晴天.flac` 这种畸形文件名。
    #[test]
    fn default_template_omits_disc_segment_when_no_disc() {
        let e = env("default-nodisc");
        std::fs::write(e.dir.join("root/a.flac"), b"x").unwrap();
        seed_track_disc(
            &e.conn,
            "a.flac",
            "晴天",
            "周杰伦",
            "叶惠美",
            Some(2003),
            None,
        );
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].new_rel, "周杰伦/2003 - 叶惠美/01 晴天.flac",
            "无碟号时不应出现 `-` 前缀：{}",
            rows[0].new_rel
        );
        assert!(
            !rows[0].new_rel.split('/').any(|seg| seg.starts_with('-')),
            "目标路径不应有以 `-` 开头的文件名段：{}",
            rows[0].new_rel
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 有碟号时默认模板与改动前完全一致（碟号-曲序），避免把多碟专辑的路径改掉。
    #[test]
    fn default_template_keeps_disc_segment_when_present() {
        let e = env("default-disc");
        std::fs::write(e.dir.join("root/a.flac"), b"x").unwrap();
        seed_track_disc(
            &e.conn,
            "a.flac",
            "晴天",
            "周杰伦",
            "叶惠美",
            Some(2003),
            Some(2),
        );
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].new_rel, "周杰伦/2003 - 叶惠美/02-01 晴天.flac");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    #[test]
    fn reverse_journal_detection_tracks_pending_undo() {
        let e = env("journal-detect");
        let data = e.dir.join("data");
        assert!(!has_reverse_journal(&data), "无清单时应判不可撤销");
        std::fs::write(journal_path(&data), b"").unwrap();
        assert!(!has_reverse_journal(&data), "空清单不应判可撤销");
        std::fs::write(journal_path(&data), b"{\"track\":1}\n").unwrap();
        assert!(has_reverse_journal(&data), "有清单内容应判可撤销");
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// nomove（business 也算）拦整理归档：预演标 skip-locked，执行不动文件。
    #[test]
    fn nomove_lock_blocks_organize() {
        let e = env("nomove");
        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        e.conn
            .execute(
                "INSERT INTO lock (kind, effect, scope, target_key, owner)
                 VALUES ('business','nomove','track',?1,'u')",
                params![tid.to_string()],
            )
            .unwrap();

        let mut rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows[0].status, "skip-locked");
        // 即使调用方绕过预演强行传 ok，执行层也要再拦一次
        rows[0].status = "ok".to_string();
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 0, "nomove 必须拦住移动");
        assert!(
            std::fs::metadata(e.dir.join("root/a.flac")).is_ok(),
            "源文件不能被移走"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    #[test]
    fn apply_moves_and_reverse_restores() {
        let e = env("apply");
        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows[0].status, "ok");
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 1);
        assert!(
            e.dir
                .join("root/周杰伦/2003 - 叶惠美/01-01 晴天.flac")
                .exists()
        );
        assert!(!e.dir.join("root/a.flac").exists());

        let rel: String = e
            .conn
            .query_row("SELECT rel_path FROM track WHERE id=?1", [tid], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(rel.contains("晴天"));

        // 再预演一次：#483 的症状——已经移到目标位置的曲目必须认成「已就位」，
        // 不能因为目标文件存在就被算成冲突。
        let again = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].status, "skip-in-place");
        assert_eq!(again[0].conflict_with, None);

        let back = reverse_organize(&e.conn, &e.dir.join("data")).unwrap();
        assert_eq!(back.moved, 1);
        assert!(e.dir.join("root/a.flac").exists());
        assert!(
            !e.dir
                .join("root/周杰伦/2003 - 叶惠美/01-01 晴天.flac")
                .exists()
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 同批 3 首渲染到同一目标（同 album/artist/disc/track_no/title）：
    /// 预演只留 1 首 ok、另 2 首 skip-conflict 并指向它；执行只移 1 首，
    /// 逐行结果 3 条、冲突行原因能归属到具体曲目，反向能还原。
    #[test]
    fn same_batch_target_conflicts_are_reported_and_only_one_moves() {
        let e = env("batch-same-target");
        for name in ["a.flac", "b.flac", "c.flac"] {
            std::fs::write(e.dir.join("root").join(name), b"data").unwrap();
        }
        let t1 = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let t2 = seed_track(&e.conn, "b.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let t3 = seed_track(&e.conn, "c.flac", "晴天", "周杰伦", "叶惠美", 2003);
        assert!(t1 < t2 && t2 < t3, "查询按 id 升序，组内第一首应是 t1");

        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 3);
        // 3 首渲染出的目标路径必须相同（这是本条用例的前提，手算自模板）
        let target = "周杰伦/2003 - 叶惠美/01-01 晴天.flac";
        for r in &rows {
            assert_eq!(r.new_rel, target);
        }
        assert_eq!(rows[0].track_id, t1);
        assert_eq!(rows[0].status, "ok");
        assert_eq!(rows[0].conflict_with, None);
        assert_eq!(rows[1].track_id, t2);
        assert_eq!(rows[1].status, "skip-conflict");
        assert_eq!(rows[1].conflict_with, Some(t1));
        assert_eq!(rows[2].track_id, t3);
        assert_eq!(rows[2].status, "skip-conflict");
        assert_eq!(rows[2].conflict_with, Some(t1));
        // 预演阶段目标还没落盘，不能谎报「目标已存在」
        assert!(!e.dir.join("root").join(target).exists());

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 1);
        assert_eq!(rep.failed, 0);
        assert_eq!(rep.skipped, 2);
        assert!(rep.failures.is_empty());
        assert_eq!(rep.rows.len(), 3, "逐行结果要覆盖每一首");
        assert_eq!(rep.rows[0].track_id, t1);
        assert_eq!(rep.rows[0].status, "moved");
        assert_eq!(rep.rows[0].reason, None);
        for (row, tid) in rep.rows[1..].iter().zip([t2, t3]) {
            assert_eq!(row.track_id, tid);
            assert_eq!(row.status, "skipped");
            let reason = row.reason.as_deref().unwrap_or_default();
            assert!(
                reason.contains(&t1.to_string()),
                "冲突行原因要能归属到具体曲目，实际是 {reason:?}"
            );
        }

        // 磁盘结果：只有第一首被移走，目标目录里只有一个文件；
        // 被跳过的两首仍留在原路径（跳过 = 不动文件）
        assert!(e.dir.join("root").join(target).exists());
        assert!(!e.dir.join("root/a.flac").exists(), "a.flac 应已移走");
        for name in ["b.flac", "c.flac"] {
            assert!(
                e.dir.join("root").join(name).exists(),
                "{name} 被跳过，必须留在原路径"
            );
        }
        let in_target_dir = std::fs::read_dir(e.dir.join("root/周杰伦/2003 - 叶惠美"))
            .unwrap()
            .count();
        assert_eq!(in_target_dir, 1, "同批同目标只能落一个文件");

        // 反向：只还原实际移动的那一首
        let back = reverse_organize(&e.conn, &e.dir.join("data")).unwrap();
        assert_eq!(back.moved, 1);
        assert_eq!(back.failed, 0);
        assert!(e.dir.join("root/a.flac").exists());
        assert!(!e.dir.join("root").join(target).exists());
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 目标在磁盘上已存在时，同批指向它的整组都标 skip-exists，谁都不动。
    #[test]
    fn existing_target_marks_whole_batch_group_skip_exists() {
        let e = env("batch-exists");
        for name in ["a.flac", "b.flac", "c.flac"] {
            std::fs::write(e.dir.join("root").join(name), b"data").unwrap();
        }
        seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        seed_track(&e.conn, "b.flac", "晴天", "周杰伦", "叶惠美", 2003);
        seed_track(&e.conn, "c.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let target = e.dir.join("root/周杰伦/2003 - 叶惠美/01-01 晴天.flac");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"occupied").unwrap();

        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 3);
        for r in &rows {
            assert_eq!(r.status, "skip-exists");
            assert_eq!(r.conflict_with, None);
        }

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 0);
        assert_eq!(rep.failed, 0);
        assert_eq!(rep.skipped, 3);
        assert_eq!(rep.rows.len(), 3);
        for r in &rep.rows {
            assert_eq!(r.status, "skipped");
            assert_eq!(r.reason.as_deref(), Some("目标已存在"));
        }
        // 已有目标没被覆盖，源文件都还在
        assert_eq!(std::fs::read(&target).unwrap(), b"occupied");
        for name in ["a.flac", "b.flac", "c.flac"] {
            assert!(e.dir.join("root").join(name).exists(), "{name} 不能被动");
        }
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 已就位（old_rel == new_rel）的曲目标 skip-in-place：既不算可移动，也不算冲突。
    /// #483 里「执行完重新预演变成 0 首将移动、16 首冲突」就是缺了这条口径。
    #[test]
    fn already_in_place_is_not_reported_as_conflict() {
        let e = env("in-place");
        let target = "周杰伦/2003 - 叶惠美/01-01 晴天.flac";
        std::fs::create_dir_all(e.dir.join("root/周杰伦/2003 - 叶惠美")).unwrap();
        std::fs::write(e.dir.join("root").join(target), b"data").unwrap();
        seed_track(&e.conn, target, "晴天", "周杰伦", "叶惠美", 2003);

        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].new_rel, target);
        assert_eq!(rows[0].status, "skip-in-place");
        assert_eq!(rows[0].conflict_with, None);
        let movable = rows.iter().filter(|r| r.status == "ok").count();
        let conflicts = rows
            .iter()
            .filter(|r| r.status == "skip-exists" || r.status == "skip-conflict")
            .count();
        assert_eq!((movable, conflicts), (0, 0), "已就位不能算可移动或冲突");

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!((rep.moved, rep.failed, rep.skipped), (0, 0, 1));
        assert_eq!(rep.rows.len(), 1);
        assert_eq!(rep.rows[0].status, "skipped");
        assert_eq!(rep.rows[0].reason.as_deref(), Some("已就位"));
        assert!(
            e.dir.join("root").join(target).exists(),
            "已就位的文件不能被移动"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 同组里有一首已就位时，其他曲目仍按「目标已存在」跳过，不能覆盖它。
    #[test]
    fn in_place_sibling_keeps_other_tracks_from_overwriting() {
        let e = env("in-place-sibling");
        let target = "周杰伦/2003 - 叶惠美/01-01 晴天.flac";
        std::fs::create_dir_all(e.dir.join("root/周杰伦/2003 - 叶惠美")).unwrap();
        std::fs::write(e.dir.join("root").join(target), b"occupied").unwrap();
        seed_track(&e.conn, target, "晴天", "周杰伦", "叶惠美", 2003);
        std::fs::write(e.dir.join("root/b.flac"), b"data").unwrap();
        seed_track(&e.conn, "b.flac", "晴天", "周杰伦", "叶惠美", 2003);

        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].status, "skip-in-place");
        assert_eq!(rows[1].status, "skip-exists");
        assert_eq!(rows[1].conflict_with, None);

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!((rep.moved, rep.failed, rep.skipped), (0, 0, 2));
        assert_eq!(
            std::fs::read(e.dir.join("root").join(target)).unwrap(),
            b"occupied"
        );
        assert!(e.dir.join("root/b.flac").exists());
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #518 第 3 条：路径已就位、但文件已被库外删掉时，不能报「已就位」。
    ///
    /// 「已就位」是用户眼里的「这首已经放好了、不用管」。文件其实不在时，
    /// 报「已就位」等于把缺失伪装成完成；执行阶段又会给出 `failed: 源不存在`，
    /// 预览与执行两套口径。钉住的口径：缺失的文件不算「已就位」，而是回到
    /// 正常可移动路径，由执行阶段如实逐行报 `failed: 源不存在`（与 base 行为一致）。
    #[test]
    fn in_place_without_file_is_not_reported_in_place() {
        let e = env("in-place-missing");
        let target = "周杰伦/2003 - 叶惠美/01-01 晴天.flac";
        // 故意不落盘：track 记着这个 rel_path，但库外文件已经没了。
        seed_track(&e.conn, target, "晴天", "周杰伦", "叶惠美", 2003);

        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].new_rel, target);
        assert_ne!(
            rows[0].status, "skip-in-place",
            "文件不在磁盘上时不能报「已就位」（用户会以为已经放好了）"
        );

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.moved, 0);
        assert_eq!(
            rep.failed, 1,
            "缺失的文件要如实失败，而不是伪装成跳过: {:?}",
            rep.rows
        );
        assert_eq!(rep.rows[0].status, "failed");
        assert_eq!(rep.rows[0].reason.as_deref(), Some("源不存在"));
        assert_eq!(
            rep.rows[0].track_id, rows[0].track_id,
            "失败行要归属到具体曲目"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #514 第 4 条：逐行原因要带**机器码**，前端才能翻成 i18n 键。
    ///
    /// 旧实现只给一句中文（「已就位」「与第 N 首目标相同」「源不存在」…），
    /// 英文与繁体界面直接显示中文——同一类问题在复核页已经用
    /// 「原因码 → i18n 键」解过（`web/src/features/review/reasonLabel.ts`），
    /// 整理页用同一口径：后端给稳定码 + 归属信息，中文原文留在 `reason` 里。
    #[test]
    fn apply_rows_carry_machine_reason_codes() {
        // (1) 已就位 → in-place
        let e = env("code-in-place");
        let target = "周杰伦/2003 - 叶惠美/01-01 晴天.flac";
        std::fs::create_dir_all(e.dir.join("root/周杰伦/2003 - 叶惠美")).unwrap();
        std::fs::write(e.dir.join("root").join(target), b"data").unwrap();
        seed_track(&e.conn, target, "晴天", "周杰伦", "叶惠美", 2003);
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.rows.len(), 1);
        assert_eq!(rep.rows[0].reason_code.as_deref(), Some("in-place"));
        assert_eq!(rep.rows[0].conflict_with, None);
        let _ = std::fs::remove_dir_all(e.dir);

        // (2) 批内冲突 → batch-conflict + conflict_with（前端才写得出「第 N 首」）
        let e = env("code-batch-conflict");
        for name in ["a.flac", "b.flac"] {
            std::fs::write(e.dir.join("root").join(name), b"data").unwrap();
        }
        let t1 = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let t2 = seed_track(&e.conn, "b.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        let moved = rep.rows.iter().find(|r| r.track_id == t1).unwrap();
        assert_eq!(moved.status, "moved");
        assert_eq!(moved.reason_code, None, "成功的行没有原因");
        let conflict = rep.rows.iter().find(|r| r.track_id == t2).unwrap();
        assert_eq!(conflict.status, "skipped");
        assert_eq!(conflict.reason_code.as_deref(), Some("batch-conflict"));
        assert_eq!(
            conflict.conflict_with,
            Some(t1),
            "批内冲突要带上先占住目标的那首，失败原因才能归属到具体曲目"
        );
        let _ = std::fs::remove_dir_all(e.dir);

        // (3) 源缺失 → source-missing（失败行同样要给码）
        let e = env("code-source-missing");
        let target = "周杰伦/2003 - 叶惠美/01-01 晴天.flac";
        seed_track(&e.conn, target, "晴天", "周杰伦", "叶惠美", 2003);
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.rows[0].status, "failed");
        assert_eq!(rep.rows[0].reason_code.as_deref(), Some("source-missing"));
        let _ = std::fs::remove_dir_all(e.dir);

        // (4) 预演判定「目标已存在」→ target-exists
        //     与 in-place 的区别是「目标 != 当前路径，但目标文件已在磁盘上」。
        let e = env("code-target-exists");
        std::fs::create_dir_all(e.dir.join("root/周杰伦/2003 - 叶惠美")).unwrap();
        std::fs::write(
            e.dir.join("root/周杰伦/2003 - 叶惠美/01-01 晴天.flac"),
            b"occupied",
        )
        .unwrap();
        seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows[0].status, "skip-exists");
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.rows[0].status, "skipped");
        assert_eq!(rep.rows[0].reason_code.as_deref(), Some("target-exists"));
        let _ = std::fs::remove_dir_all(e.dir);

        // (5) 缺字段 → missing-field
        let e = env("code-missing-field");
        std::fs::write(e.dir.join("root/a.flac"), b"x").unwrap();
        e.conn
            .execute(
                "INSERT INTO track (library_id, path_key, rel_path) VALUES (1, 'a.flac', 'a.flac')",
                [],
            )
            .unwrap();
        let tid = e.conn.last_insert_rowid();
        let commit = mt_db::create_commit(&e.conn, None, "test", None).unwrap();
        // 只给 title，缺 album / album_artist
        let tags = mt_core::TagSet {
            title: Some("晴天".to_string()),
            ..Default::default()
        };
        mt_db::save_version(&e.conn, TrackId(tid), commit, &tags).unwrap();
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(rows[0].status, "skip-missing-field");
        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        assert_eq!(rep.rows[0].status, "skipped");
        assert_eq!(rep.rows[0].reason_code.as_deref(), Some("missing-field"));
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #601 R4：库根缺失不能报成「目标已存在」。
    ///
    /// 用户可见差别：英文界面上，库根缺失原先显示 "Target already exists"，
    /// 于是人会去找一个磁盘上并不存在的同名文件、甚至去删别的曲目；
    /// 真实成因是库根不可写/未挂载，确实的修法是挂回库根。
    ///
    /// 断言三件事：预演状态是独立的 `skip-no-root`（不再混进 `skip-exists`）、
    /// 执行行给 `no-root` 码、以及**不计入冲突**（前端「首冲突」只数
    /// `skip-exists` / `skip-conflict`，这里直接按同一口径验，防止将来把状态并回去）。
    #[test]
    fn missing_library_root_is_not_reported_as_target_exists() {
        let e = env("no-root-differs-from-exists");

        // 让曲目所属库「没有活跃库根」：停用唯一那一条库根记录。
        e.conn
            .execute("UPDATE library_root SET is_active=0 WHERE library_id=1", [])
            .unwrap();

        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);

        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        let row = rows.iter().find(|r| r.track_id == tid).unwrap();

        assert_eq!(
            row.status, "skip-no-root",
            "库根缺失要单独一个预演状态，不能混进 skip-exists"
        );

        // 同一口径：前端「首冲突」只数这两种状态。
        let conflicts = rows
            .iter()
            .filter(|r| r.status == "skip-exists" || r.status == "skip-conflict")
            .count();
        assert_eq!(
            conflicts, 0,
            "库根缺失不是冲突——磁盘上没有与之同名的目标文件"
        );

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        let applied = rep.rows.iter().find(|r| r.track_id == tid).unwrap();
        assert_eq!(applied.status, "skipped");
        assert_eq!(
            applied.reason_code.as_deref(),
            Some("no-root"),
            "库根缺失要有自己的码；借用 target-exists 会让英文界面说「目标已存在」"
        );
        assert_eq!(
            applied.reason.as_deref(),
            Some("无库根"),
            "reason 仍是中文原文（保留给 failures 摘要与旧调用方）"
        );

        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 回归：库根存在时，「目标已存在」仍必须报 `skip-exists` / `target-exists`。
    ///
    /// 上面那条用例把 `root.is_none()` 从 `skip-exists` 拆了出来，
    /// 这条钉住另一半——别把真实的磁盘冲突也一起搬走。
    #[test]
    fn real_disk_conflict_still_reports_target_exists() {
        let e = env("no-root-regression-exists");
        std::fs::create_dir_all(e.dir.join("root/周杰伦/2003 - 叶惠美")).unwrap();
        std::fs::write(
            e.dir.join("root/周杰伦/2003 - 叶惠美/01-01 晴天.flac"),
            b"occupied",
        )
        .unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);

        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        let row = rows.iter().find(|r| r.track_id == tid).unwrap();
        assert_eq!(row.status, "skip-exists");

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        let applied = rep.rows.iter().find(|r| r.track_id == tid).unwrap();
        assert_eq!(applied.reason_code.as_deref(), Some("target-exists"));

        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #601 R1：锁查询失败时**不给原因码**，`reason` 只放数据库原文、不拼中文前缀。
    ///
    /// 用户可见差别：英文/繁体界面读到的是 `reason`。若这一行像其它失败一样
    /// 拿 `locked` 之类的码，界面会把细节（`no such table: lock` 这类数据库
    /// 原文）换成一句泛泛的「被锁阻止」/“Blocked by a lock”，用户与支持人员
    /// 都看不出真实成因；反过来若把中文前缀「锁查询失败」拼进 `reason`，
    /// 英文界面就直接漏中文——这正是 #514 第 4 条要消灭的那类泄漏。
    ///
    /// 造错法：把 `lock` 表改掉，`effective_locks` 的 `prepare` 就会返回 `Err`。
    #[test]
    fn lock_query_failure_keeps_raw_error_without_reason_code() {
        let e = env("lock-query-failure");
        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);

        // 预演要先跑通：它只在库根/目标存在性上看磁盘，不查锁表。
        let rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        let row = rows.iter().find(|r| r.track_id == tid).unwrap();
        assert_eq!(row.status, "ok", "预演不受影响，得先有一行可执行");

        // 让锁查询失败（真实故障形态：库被降级/迁移中断后 lock 表缺失）。
        e.conn.execute("DROP TABLE lock", []).unwrap();

        let rep = apply_organize(&e.conn, &e.dir.join("data"), &rows).unwrap();
        let applied = rep.rows.iter().find(|r| r.track_id == tid).unwrap();

        assert_eq!(applied.status, "failed", "锁查不到就不能动文件");
        // 「不动文件」是这条分支的实质后果，必须直接钉在磁盘与统计上：
        // 少了它，把 `continue` 去掉（锁失败后继续走 rename）测试仍会全绿——
        // 那种情况下列表里会同时出现 failed 与 moved 两行，而 `find()` 只取第一条。
        assert_eq!(rep.moved, 0, "锁查询失败时一首都不能被移动");
        assert!(
            e.dir.join("root/a.flac").exists(),
            "锁查询失败后源文件必须留在原地（绕过锁闸门就是数据事故）"
        );
        assert_eq!(
            rep.rows.len(),
            1,
            "锁失败只该留下一行结果，不能再往下走一遍移动流程"
        );
        assert_eq!(
            applied.reason_code, None,
            "数据库原文本身就是「为什么失败」，套一个原因码只会把它盖成泛化标签"
        );

        let reason = applied.reason.as_deref().unwrap_or_default();
        assert!(!reason.is_empty(), "失败行必须有原因，不能只留一个红点");
        assert!(
            reason.contains("lock"),
            "reason 要保留数据库原文（这里应提到缺失的 lock 表），实际是 {reason:?}"
        );
        assert!(
            !reason
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "reason 会原样铺到英文/繁体界面，不能含中文前缀，实际是 {reason:?}"
        );

        // 中文细节仍留在兼容用的 failures 摘要里（旧调用方与日志要看得到）。
        assert_eq!(rep.failed, 1);
        assert!(
            rep.failures.iter().any(|f| f.contains("锁查询失败")),
            "failures[] 仍要给出中文摘要，实际是 {:?}",
            rep.failures
        );

        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #998 验收：`keep-both` 在目标已存在时唯一化目标名再移动，原目标不被覆盖，
    /// 反向清单记实际新路径，一键反向能移回旧路径。默认 `skip` 策略逐字节不变。
    #[test]
    fn keep_both_renames_conflicting_target_and_reverses() {
        let e = env("keep-both-exists");
        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        // 占住目标
        let target_dir = e.dir.join("root/周杰伦/2003 - 叶惠美");
        std::fs::create_dir_all(&target_dir).unwrap();
        let target = target_dir.join("01-01 晴天.flac");
        std::fs::write(&target, b"occupied").unwrap();

        // 默认 skip：目标已存在 → skip-exists，不动文件（现状逐字节一致）。
        let skip_rows = plan_organize(&e.conn, DEFAULT_TEMPLATE).unwrap();
        assert_eq!(skip_rows.len(), 1);
        assert_eq!(skip_rows[0].status, "skip-exists");
        let skip_rep = apply_organize(&e.conn, &e.dir.join("data"), &skip_rows).unwrap();
        assert_eq!(
            (skip_rep.moved, skip_rep.failed, skip_rep.skipped),
            (0, 0, 1)
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"occupied");

        // keep-both：预演把冲突行标成 keep-both（待唯一化），不再是 skip-exists。
        let rows =
            plan_organize_with_strategy(&e.conn, DEFAULT_TEMPLATE, OrganizeStrategy::KeepBoth)
                .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].status, "keep-both",
            "keep-both 不应再输出 skip-exists"
        );
        assert_eq!(
            rows[0].new_rel, "周杰伦/2003 - 叶惠美/01-01 晴天 (2).flac",
            "预演应显示实际唯一化落点"
        );

        let rep = apply_organize_with_strategy(
            &e.conn,
            &e.dir.join("data"),
            &rows,
            OrganizeStrategy::KeepBoth,
        )
        .unwrap();
        assert_eq!(rep.moved, 1, "keep-both 应移动 1 首: {:?}", rep.failures);
        assert_eq!(rep.failed, 0);
        // 原目标文件没被覆盖
        assert_eq!(std::fs::read(&target).unwrap(), b"occupied");
        // 新文件落到唯一化路径
        let unique = target_dir.join("01-01 晴天 (2).flac");
        assert!(unique.exists(), "唯一化文件应存在: {}", unique.display());
        assert!(!e.dir.join("root/a.flac").exists(), "源文件应被移走");
        // 逐行结果反映实际唯一化路径
        assert_eq!(rep.rows.len(), 1);
        assert_eq!(rep.rows[0].status, "moved");
        assert_eq!(
            rep.rows[0].new_rel,
            "周杰伦/2003 - 叶惠美/01-01 晴天 (2).flac"
        );
        // DB 记的是唯一化后的实际路径
        let rel: String = e
            .conn
            .query_row("SELECT rel_path FROM track WHERE id=?1", [tid], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(rel, "周杰伦/2003 - 叶惠美/01-01 晴天 (2).flac");

        // 一键反向：移回旧路径
        let back = reverse_organize(&e.conn, &e.dir.join("data")).unwrap();
        assert_eq!(back.moved, 1);
        assert!(e.dir.join("root/a.flac").exists(), "反向应还原到旧路径");
        assert!(!unique.exists(), "唯一化文件应被反向移走");

        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// #998 边界：批内两首渲染到同一目标（目标不在磁盘上）时，keep-both 让第一首
    /// 落原目标、第二首唯一化，不互相覆盖；反向各自还原。
    #[test]
    fn keep_both_batch_conflict_uniquifies_second() {
        let e = env("keep-both-batch");
        for name in ["a.flac", "b.flac"] {
            std::fs::write(e.dir.join("root").join(name), b"data").unwrap();
        }
        let t1 = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let t2 = seed_track(&e.conn, "b.flac", "晴天", "周杰伦", "叶惠美", 2003);

        let rows =
            plan_organize_with_strategy(&e.conn, DEFAULT_TEMPLATE, OrganizeStrategy::KeepBoth)
                .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].track_id, t1);
        assert_eq!(rows[0].status, "ok", "组内第一首落原目标");
        assert_eq!(rows[1].track_id, t2);
        assert_eq!(rows[1].status, "keep-both", "组内第二首待唯一化");
        assert_eq!(
            rows[1].new_rel, "周杰伦/2003 - 叶惠美/01-01 晴天 (2).flac",
            "批内冲突的预演也应显示唯一化落点"
        );

        let rep = apply_organize_with_strategy(
            &e.conn,
            &e.dir.join("data"),
            &rows,
            OrganizeStrategy::KeepBoth,
        )
        .unwrap();
        assert_eq!(rep.moved, 2, "两首都应移动: {:?}", rep.failures);
        let target_dir = e.dir.join("root/周杰伦/2003 - 叶惠美");
        assert!(
            target_dir.join("01-01 晴天.flac").exists(),
            "第一首落原目标"
        );
        assert!(
            target_dir.join("01-01 晴天 (2).flac").exists(),
            "第二首唯一化，不覆盖第一首"
        );
        // 反向：两首都还原
        let back = reverse_organize(&e.conn, &e.dir.join("data")).unwrap();
        assert_eq!(back.moved, 2);
        assert!(e.dir.join("root/a.flac").exists());
        assert!(e.dir.join("root/b.flac").exists());

        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// 预演要一直模拟到 (3)：目标与 (2) 都被占用时，keep-both 行的 new_rel
    /// 就是实际落点，且执行后逐行结果与文件位置一致（#1083/R138）。
    #[test]
    fn keep_both_preview_predicts_third_when_two_targets_occupied() {
        let e = env("keep-both-third");
        std::fs::write(e.dir.join("root/a.flac"), b"data").unwrap();
        let _tid = seed_track(&e.conn, "a.flac", "晴天", "周杰伦", "叶惠美", 2003);
        let target_dir = e.dir.join("root/周杰伦/2003 - 叶惠美");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("01-01 晴天.flac"), b"first").unwrap();
        std::fs::write(target_dir.join("01-01 晴天 (2).flac"), b"second").unwrap();

        let rows =
            plan_organize_with_strategy(&e.conn, DEFAULT_TEMPLATE, OrganizeStrategy::KeepBoth)
                .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "keep-both");
        assert_eq!(
            rows[0].new_rel, "周杰伦/2003 - 叶惠美/01-01 晴天 (3).flac",
            "预演应跳过已占用的原目标与 (2)"
        );

        let rep = apply_organize_with_strategy(
            &e.conn,
            &e.dir.join("data"),
            &rows,
            OrganizeStrategy::KeepBoth,
        )
        .unwrap();
        assert_eq!(rep.moved, 1, "keep-both 应移动 1 首: {:?}", rep.failures);
        assert_eq!(
            rep.rows[0].new_rel, rows[0].new_rel,
            "执行落点必须与预演一致"
        );
        assert_eq!(
            std::fs::read(target_dir.join("01-01 晴天.flac")).unwrap(),
            b"first"
        );
        assert_eq!(
            std::fs::read(target_dir.join("01-01 晴天 (2).flac")).unwrap(),
            b"second"
        );
        assert_eq!(
            std::fs::read(target_dir.join("01-01 晴天 (3).flac")).unwrap(),
            b"data"
        );
        let _ = std::fs::remove_dir_all(e.dir);
    }

    /// keep-both 预测出来的唯一化名可能正好是后序 ok 行的目标（R200）：plan 必须把后者
    /// 也按保留两份预测（如 `X (2) (2).flac`），否则执行时后序 ok 行会因目标已存在失败。
    #[test]
    fn keep_both_prediction_collision_turns_later_ok_row_into_keep_both() {
        let e = env("keep-both-collision");
        std::fs::write(e.dir.join("root/a.flac"), b"a").unwrap();
        std::fs::write(e.dir.join("root/b.flac"), b"b").unwrap();
        std::fs::write(e.dir.join("root/X.flac"), b"occupied").unwrap();
        let t1 = seed_track(&e.conn, "a.flac", "X", "A", "B", 2003);
        let t2 = seed_track(&e.conn, "b.flac", "X (2)", "A", "B", 2003);

        let rows = plan_organize_with_strategy(&e.conn, "{title}.flac", OrganizeStrategy::KeepBoth)
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].track_id, t1);
        assert_eq!(rows[0].status, "keep-both");
        assert_eq!(
            rows[0].new_rel, "X (2).flac",
            "第一首冲突行预测占用 X (2).flac"
        );
        assert_eq!(rows[1].track_id, t2);
        assert_eq!(
            rows[1].status, "keep-both",
            "后序 ok 行目标被前序预测占用，应改为保留两份而不是保持 ok"
        );
        assert_eq!(
            rows[1].new_rel, "X (2) (2).flac",
            "后序行应继续预测下一个唯一落点"
        );

        let rep = apply_organize_with_strategy(
            &e.conn,
            &e.dir.join("data"),
            &rows,
            OrganizeStrategy::KeepBoth,
        )
        .unwrap();
        assert_eq!(
            (rep.moved, rep.failed),
            (2, 0),
            "两首都应成功移动: {:?}",
            rep.failures
        );
        assert_eq!(rep.rows[0].new_rel, rows[0].new_rel);
        assert_eq!(rep.rows[1].new_rel, rows[1].new_rel);
        assert_eq!(
            std::fs::read(e.dir.join("root/X.flac")).unwrap(),
            b"occupied"
        );
        assert_eq!(std::fs::read(e.dir.join("root/X (2).flac")).unwrap(), b"a");
        assert_eq!(
            std::fs::read(e.dir.join("root/X (2) (2).flac")).unwrap(),
            b"b"
        );
        let rel = |id: i64| -> String {
            e.conn
                .query_row("SELECT rel_path FROM track WHERE id=?1", params![id], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        assert_eq!(rel(t1), "X (2).flac");
        assert_eq!(rel(t2), "X (2) (2).flac");
        let _ = std::fs::remove_dir_all(e.dir);
    }
}
