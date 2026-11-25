#![cfg_attr(test, allow(clippy::unwrap_used))]
use clap::{Parser, Subcommand};

/// 音橱命令行（M8 冒烟用；更多子命令随切片补齐）
#[derive(Parser, Debug)]
#[command(name = "mt-cli", version = env!("CARGO_PKG_VERSION"))]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// 版本信息
    Version,
    /// 扫描目录（不写库，纯报告）
    Scan {
        /// 库根目录
        #[arg(long)]
        dir: String,
        /// 只走元数据（但仍读标签），用来量「多久能看到曲目」
        #[arg(long)]
        meta_only: bool,
        /// 只走索引（连标签都不读），用来量索引阶段本身
        #[arg(long)]
        index_only: bool,
    },

    /// 监视目录变化（增量扫描的入口：空闲时零遍历，只收事件）
    Watch {
        /// 目录
        #[arg(long)]
        dir: String,
        /// 观察时长（秒）
        #[arg(long, default_value_t = 3)]
        seconds: u64,
    },

    /// 抽样读标签（只读 dry-run，零写入）
    Tags {
        /// 音频目录
        #[arg(long)]
        dir: String,
        /// 抽样上限
        #[arg(long, default_value_t = 2000)]
        sample: usize,
    },

    /// 预览「文件名推断」：哪些文件没标签、推断能填出什么（只读，零写入）
    Infer {
        /// 音频目录
        #[arg(long)]
        dir: String,
        /// 抽样上限（读标签较慢，默认 400）
        #[arg(long, default_value_t = 400)]
        sample: usize,
        /// 置信度低于此值的不算「可采纳」
        #[arg(long, default_value_t = 0.6)]
        min_confidence: f32,
        /// 输出 JSON（每条样本一行，便于拿真实库做规则回归）
        #[arg(long)]
        json: bool,
        /// 不读标签，只按路径推断（网络盘上快得多，用来跑规则）
        #[arg(long)]
        no_read: bool,
    },

    /// 跑金标门禁（等价 mt-eval gate）
    EvalGate {
        /// golden 目录
        #[arg(long, default_value = "tests/golden/v1")]
        set: String,
    },

    /// 按扩展名分组抽样读标签，报告每个格式的字段覆盖情况
    Formats {
        /// 库根目录（不给 --file 时遍历它）
        #[arg(long, default_value = "")]
        dir: String,
        /// 直接指定文件（可重复）。网络盘上定点读几个样例比遍历整棵树快得多
        #[arg(long = "file")]
        files: Vec<String>,
        /// 每个扩展名最多抽几个
        #[arg(long, default_value_t = 20)]
        per_ext: usize,
        /// 遍历时最多进多少目录（网络盘上必须设上限）
        #[arg(long, default_value_t = 2000)]
        max_dirs: usize,
        /// 遍历时最多用多少秒
        #[arg(long, default_value_t = 90)]
        max_sec: u64,
        /// 输出 JSON（便于存证据）
        #[arg(long)]
        json: bool,
        /// 对每个样本做「写哨兵值 → 读回比对」的往返校验。
        /// 会把文件拷到本地临时目录再改，绝不动原文件。
        #[arg(long)]
        roundtrip: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Formats {
            dir,
            files,
            per_ext,
            max_dirs,
            max_sec,
            json,
            roundtrip,
        } => {
            cmd_formats(&dir, &files, per_ext, max_dirs, max_sec, json, roundtrip)?;
            return Ok(());
        }
        Cmd::Version => {
            println!("music-tagger cli {}", env!("CARGO_PKG_VERSION"));
            println!("server {} · web {}", mt_server_version(), web_version());
        }
        Cmd::Scan {
            dir,
            meta_only,
            index_only,
        } => {
            let root = std::path::PathBuf::from(&dir);
            if index_only {
                // 只遍历目录：不 stat 每个文件、不打开文件
                let t = std::time::Instant::now();
                let mut seen = 0usize;
                let mut first: Option<std::time::Duration> = None;
                let (stats, _c, skipped) = mt_scan::walk_index_detailed(
                    &root,
                    &mt_scan::ScanRules::default(),
                    None,
                    |batch: &[mt_scan::ScanEntry]| {
                        if first.is_none() {
                            first = Some(t.elapsed());
                        }
                        seen += batch.len();
                        if seen % 5000 < batch.len() {
                            println!(
                                "  {seen} 首 @ {:.1}s ({:.0} 首/s)",
                                t.elapsed().as_secs_f64(),
                                seen as f64 / t.elapsed().as_secs_f64()
                            );
                        }
                        true
                    },
                );
                println!(
                    "index-only files={} audio={} skipped={} 大小写重复={} 补扫回={} 补扫失败={}",
                    stats.files,
                    seen,
                    stats.skipped,
                    stats.case_aliases,
                    stats.retried_files,
                    stats.retried_failed
                );
                for (what, why) in skipped.iter().take(3) {
                    println!("  跳过: {what} -> {why}");
                }
                // 读不了的目录单独列出来：这类跳过是真问题（文件会整目录消失），
                // 不能和「非音频格式」混在一起被忽略
                for (what, why) in skipped.iter().filter(|(_, w)| w.starts_with("目录不可读"))
                {
                    println!("  !! {what} -> {why}");
                }
                // 按原因归类：先看「有多少不是正常过滤」，别被 lrc/jpg 的非音频噪声淹没
                let mut by_reason: std::collections::BTreeMap<&str, usize> =
                    std::collections::BTreeMap::new();
                for (_, why) in &skipped {
                    let key = why.split(':').next().unwrap_or(why).trim();
                    *by_reason.entry(key).or_insert(0) += 1;
                }
                for (why, n) in &by_reason {
                    println!("  跳过原因: {why} x{n}");
                }
                println!(
                    "目录数={} read_dir累计={}ms 平均每目录={:.1}ms",
                    stats.dirs_processed,
                    stats.read_dir_ms,
                    stats.read_dir_ms as f64 / stats.dirs_processed.max(1) as f64
                );
                println!("首批可见延迟={:?}", first.unwrap_or_default());
                println!("elapsed={:?}", t.elapsed());
                return Ok(());
            }
            if meta_only {
                // 只遍历、不读标签：给出「文件发现速度」和「首批可见延迟」
                let t = std::time::Instant::now();
                let mut seen = 0usize;
                let mut first_batch: Option<std::time::Duration> = None;
                let (entries, _skipped, stats, _cancelled) = mt_scan::scan_streaming(
                    &root,
                    &mt_scan::ScanRules::default(),
                    &std::collections::HashMap::new(),
                    |batch| {
                        if first_batch.is_none() {
                            first_batch = Some(t.elapsed());
                        }
                        seen += batch.len();
                        if seen % 2000 < batch.len() {
                            println!(
                                "  {seen} 首 @ {:.1}s ({:.0} 首/s)",
                                t.elapsed().as_secs_f64(),
                                seen as f64 / t.elapsed().as_secs_f64()
                            );
                        }
                        true
                    },
                    |_| true,
                );
                println!(
                    "meta-only files={} audio={} entries={}",
                    stats.files,
                    stats.audio,
                    entries.len()
                );
                println!(
                    "目录数={} read_dir累计={}ms 平均每目录={:.1}ms",
                    stats.dirs_processed,
                    stats.read_dir_ms,
                    stats.read_dir_ms as f64 / stats.dirs_processed.max(1) as f64
                );
                println!("首批可见延迟={:?}", first_batch.unwrap_or_default());
                println!("elapsed={:?}", t.elapsed());
                return Ok(());
            }
            let t = std::time::Instant::now();
            let prev = std::collections::HashMap::new();
            let (entries, skipped, stats) =
                mt_scan::scan(&root, &mt_scan::ScanRules::default(), &prev);
            println!(
                "scanned files={} skipped={} entries={}",
                stats.files,
                skipped.len(),
                entries.len()
            );
            println!(
                "目录数={} read_dir累计={}ms 平均每目录={:.1}ms",
                stats.dirs_processed,
                stats.read_dir_ms,
                stats.read_dir_ms as f64 / stats.dirs_processed.max(1) as f64
            );
            println!("elapsed={:?}", t.elapsed());
        }
        Cmd::Watch { dir, seconds } => {
            use notify::{RecursiveMode, Watcher};
            let (tx, rx) = std::sync::mpsc::channel();
            let mut w = notify::recommended_watcher(move |res| {
                let _ = tx.send(res);
            })?;
            w.watch(std::path::Path::new(&dir), RecursiveMode::Recursive)?;
            let start = std::time::Instant::now();
            let mut events = 0usize;
            while start.elapsed() < std::time::Duration::from_secs(seconds) {
                if let Ok(Ok(_e)) = rx.recv_timeout(std::time::Duration::from_millis(150)) {
                    events += 1;
                }
            }
            println!(
                "watched={}s events={} (idle cost: no tree walk)",
                seconds, events
            );
        }
        Cmd::Infer {
            dir,
            sample,
            min_confidence,
            json,
            no_read,
        } => {
            // 只读预览：抽样读标签 → 没标签的用路径推断 → 报告会变成什么样
            let root = std::path::PathBuf::from(&dir);
            let mut audio: Vec<std::path::PathBuf> = Vec::new();
            let mut stack = vec![root.clone()];
            'walk: while let Some(dir_p) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&dir_p) else {
                    continue;
                };
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if is_audio(&p) {
                        audio.push(p);
                        if audio.len() >= sample * 8 {
                            break 'walk;
                        }
                    }
                }
            }

            // 均匀抽样：避免只抽到同一张专辑
            let step = (audio.len() / sample.max(1)).max(1);
            let picked: Vec<&std::path::PathBuf> =
                audio.iter().step_by(step).take(sample).collect();

            let mut with_tags = 0usize;
            let mut no_tags = 0usize;
            let mut adoptable = 0usize;
            let mut fields_hit = std::collections::BTreeMap::<&'static str, usize>::new();
            let mut examples: Vec<String> = Vec::new();
            let mut weak_examples: Vec<String> = Vec::new();

            for path in &picked {
                let rel = path
                    .strip_prefix(&root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                // --no-read：不碰文件，只跑推断规则（网络盘上快几十倍）
                let read = if no_read {
                    Err(mt_tagger::ReadError::NoTag)
                } else {
                    mt_tagger::read_head_tail(path)
                };
                let has_tags = match &read {
                    Ok(r) => {
                        let t = &r.tags;
                        t.title.is_some()
                            || t.artist.is_some()
                            || t.album.is_some()
                            || t.track_no.is_some()
                            || t.year.is_some()
                    }
                    Err(_) => false,
                };
                if has_tags {
                    with_tags += 1;
                    continue;
                }
                no_tags += 1;
                let inf = mt_core::infer::from_rel_path(&rel);
                let ok = inf.confidence >= min_confidence;
                if ok {
                    adoptable += 1;
                }
                for f in &inf.fields {
                    *fields_hit.entry(f).or_insert(0) += 1;
                }
                let t = &inf.tags;
                let line = format!(
                    "{} → title={:?} artist={:?} album={:?} track={:?} year={:?} conf={:.2}",
                    rel, t.title, t.artist, t.album, t.track_no, t.year, inf.confidence
                );
                if json {
                    let rec = serde_json::json!({
                        "rel": rel,
                        "has_tags": false,
                        "title": t.title,
                        "artist": t.artist,
                        "album": t.album,
                        "track_no": t.track_no,
                        "year": t.year,
                        "comment": t.comment,
                        "confidence": inf.confidence,
                        "adoptable": ok,
                        "fields": inf.fields,
                    });
                    println!("{rec}");
                }
                if ok && examples.len() < 8 {
                    examples.push(line);
                } else if !ok && weak_examples.len() < 3 {
                    weak_examples.push(line);
                }
            }

            if json {
                eprintln!(
                    "抽样 {}（有标签 {with_tags} / 无标签 {no_tags}，可采纳 {adoptable}）",
                    picked.len()
                );
                return Ok(());
            }

            println!("抽样 {} 个音频（候选池 {}）", picked.len(), audio.len());
            println!(
                "有标签 {} | 无标签 {}（其中推断可采纳 {}，阈值 {:.2}）",
                with_tags, no_tags, adoptable, min_confidence
            );
            if no_tags > 0 {
                print!("推断能填的字段: ");
                let mut parts: Vec<String> =
                    fields_hit.iter().map(|(f, n)| format!("{f} {n}")).collect();
                parts.sort();
                println!("{}", parts.join(" | "));
            }
            if !examples.is_empty() {
                println!("\n可采纳的例子:");
                for e in &examples {
                    println!("  {e}");
                }
            }
            if !weak_examples.is_empty() {
                println!("\n置信度不足（不写库）:");
                for e in &weak_examples {
                    println!("  {e}");
                }
            }
            return Ok(());
        }

        Cmd::Tags { dir, sample } => {
            // 边遍历边取前 sample 个音频（避免先全量扫 10 万文件）
            let root = std::path::PathBuf::from(&dir);
            let mut audio: Vec<std::path::PathBuf> = Vec::new();
            let mut stack = vec![root.clone()];
            'walk: while let Some(dir_p) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&dir_p) else {
                    continue;
                };
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else if is_audio(&p) {
                        audio.push(p);
                        if audio.len() >= sample {
                            break 'walk;
                        }
                    }
                }
            }
            let mut ok = 0usize;
            let mut missing_title = 0usize;
            let mut missing_artist = 0usize;
            let mut missing_album = 0usize;
            let mut suspect: Vec<(String, String)> = Vec::new();
            for path in &audio {
                match mt_tagger::read::read_file(path) {
                    Ok(r) => {
                        ok += 1;
                        if r.tags
                            .title
                            .as_ref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true)
                        {
                            missing_title += 1;
                        }
                        if r.tags
                            .artist
                            .as_ref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true)
                        {
                            missing_artist += 1;
                        }
                        if r.tags
                            .album
                            .as_ref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true)
                        {
                            missing_album += 1;
                        }
                        if let Some(t) = &r.tags.title
                            && t.contains(char::REPLACEMENT_CHARACTER)
                        {
                            suspect.push((path.display().to_string(), t.clone()));
                        }
                    }
                    Err(e2) => println!("ERR {e2} :: {}", path.display()),
                }
            }
            println!(
                "sampled={} ok={} missing_title={} missing_artist={} missing_album={}",
                audio.len(),
                ok,
                missing_title,
                missing_artist,
                missing_album
            );
            println!("suspects={}", suspect.len());
            for (p, t) in suspect.iter().take(10) {
                println!("  SUSPECT {p} :: {t}");
            }
        }
        Cmd::EvalGate { set } => {
            let dir = std::path::Path::new(&set);
            let rep = mt_eval::run_gate(dir)?;
            println!(
                "gate OK: total={} train={} holdout={} auto_recall={:.3}",
                rep.total, rep.train, rep.holdout, rep.auto_recall
            );
        }
    }
    Ok(())
}

fn is_audio(p: &std::path::Path) -> bool {
    // 清单只应有一份：扫描器的 ScanRules。
    //
    // 这里原本手写了 7 种（flac/mp3/m4a/wma/ogg/opus/wav），比 ScanRules 少了
    // ape/aiff/wv/dsf/mp4 —— 实测 NAS 上有 60 个 .ape 和 3 个 .mp4，
    // 用这份清单抽样时会被静默跳过，报告就缺了两个格式。
    let Some(ext) = p.extension().and_then(|x| x.to_str()) else {
        return false;
    };
    let rules = mt_scan::ScanRules::default();
    rules.audio_exts.iter().any(|x| x.eq_ignore_ascii_case(ext))
}

fn mt_server_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn web_version() -> &'static str {
    option_env!("MT_WEB_VERSION").unwrap_or("(dev)")
}

/// 单格式统计。
struct FmtStat {
    found: usize,
    sampled: usize,
    ok: usize,
    no_tag: usize,
    errors: Vec<String>,
    formats: std::collections::BTreeSet<String>,
    tag_types: std::collections::BTreeSet<String>,
    /// 字段 -> 非空个数
    fields: std::collections::BTreeMap<&'static str, usize>,
    /// 往返校验：通过 / 失败 / 写不支持
    rt_ok: usize,
    rt_fail: usize,
    rt_unsupported: usize,
    rt_errors: Vec<String>,
}

impl FmtStat {
    fn new() -> Self {
        Self {
            found: 0,
            sampled: 0,
            ok: 0,
            no_tag: 0,
            errors: Vec::new(),
            formats: Default::default(),
            tag_types: Default::default(),
            fields: Default::default(),
            rt_ok: 0,
            rt_fail: 0,
            rt_unsupported: 0,
            rt_errors: Vec::new(),
        }
    }
}

/// 读一个文件并累加到统计里。
///
/// 用 read_bytes（一次读进内存再解析）而不是 read_file：SMB 上后者
/// 每做一次小随机读就是一次网络往返，单文件实测十来秒。
/// 往返校验：拷到本地 → 写一组哨兵值 → 读回比对。
///
/// 用 WriteOptions{verify:true}：写入路径自己就会回读校验，
/// 校验不过会返回 Err，所以 Ok 就等于「读回一致」。
/// 只动本地临时副本，原文件（可能在 NAS 上）不会被改。
fn roundtrip_one(src: &std::path::Path, tmpdir: &std::path::Path, n: usize) -> Roundtrip {
    use mt_core::{ConfirmSource, ConfirmedPatch, Field, FieldChange, TagPatch};

    let ext = src
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("bin")
        .to_lowercase();
    // ASF/WMA：我们只有解析器，没有写入器
    if ext == "wma" || ext == "asf" {
        return Roundtrip::Unsupported;
    }
    let dst = tmpdir.join(format!("rt-{n}.{ext}"));
    if let Err(e) = std::fs::copy(src, &dst) {
        return Roundtrip::Failed(format!("拷贝失败: {e}"));
    }
    let sentinel = |f: Field, v: &str| FieldChange {
        field: f,
        from: None,
        to: Some(v.to_string()),
    };
    let patch = TagPatch {
        changes: vec![
            sentinel(Field::Title, "往返测试标题"),
            sentinel(Field::Artist, "往返测试艺术家"),
            sentinel(Field::Album, "往返测试专辑"),
            sentinel(Field::Year, "1999"),
            sentinel(Field::TrackNo, "7"),
            sentinel(Field::Genre, "Rock"),
        ],
    };
    let cp = ConfirmedPatch::new(patch, ConfirmSource::User);
    let r =
        mt_tagger::write::write_tags(&dst, &cp, mt_tagger::write::WriteOptions { verify: true });
    let _ = std::fs::remove_file(&dst);
    match r {
        Ok(_) => Roundtrip::Ok,
        Err(e) => Roundtrip::Failed(e.to_string()),
    }
}

enum Roundtrip {
    Ok,
    Failed(String),
    Unsupported,
}

fn read_one(p: &std::path::Path, st: &mut FmtStat) {
    let bytes = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) => {
            st.errors.push(format!("{}: io {e}", p.display()));
            return;
        }
    };
    match mt_tagger::read::read_bytes(bytes) {
        Ok(r) => {
            st.ok += 1;
            st.formats.insert(r.format.clone());
            if let Some(t) = r.tag_type {
                st.tag_types.insert(format!("{t:?}"));
            }
            let t = &r.tags;
            let has =
                |v: &Option<String>| v.as_ref().map(|s| !s.trim().is_empty()).unwrap_or(false);
            let mut hit = |name: &'static str, present: bool| {
                if present {
                    *st.fields.entry(name).or_insert(0) += 1;
                }
            };
            hit("title", has(&t.title));
            hit("artist", has(&t.artist));
            hit("album_artist", has(&t.album_artist));
            hit("album", has(&t.album));
            hit("track_no", t.track_no.is_some());
            hit("disc_no", t.disc_no.is_some());
            hit("year", t.year.is_some());
            hit("genre", has(&t.genre));
            hit("composer", has(&t.composer));
            hit("lyricist", has(&t.lyricist));
            hit("comment", has(&t.comment));
            hit("lyrics", has(&t.lyrics));
            hit("extras", !t.extras.is_empty());
        }
        Err(mt_tagger::read::ReadError::NoTag) => st.no_tag += 1,
        Err(e) => st.errors.push(format!("{}: {e}", p.display())),
    }
}

fn report_formats(
    by_ext: &std::collections::BTreeMap<String, FmtStat>,
    root: &str,
    elapsed: std::time::Duration,
    json: bool,
) -> anyhow::Result<()> {
    if json {
        let mut out = serde_json::Map::new();
        for (ext, st) in by_ext {
            out.insert(
                ext.clone(),
                serde_json::json!({
                    "found": st.found,
                    "sampled": st.sampled,
                    "ok": st.ok,
                    "no_tag": st.no_tag,
                    "errors": st.errors,
                    "formats": st.formats,
                    "tag_types": st.tag_types,
                    "fields": st.fields,
                    "roundtrip": {
                        "ok": st.rt_ok,
                        "failed": st.rt_fail,
                        "unsupported": st.rt_unsupported,
                        "errors": st.rt_errors,
                    },
                }),
            );
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "root": root,
                "elapsed_sec": elapsed.as_secs(),
                "by_ext": out,
            }))?
        );
        return Ok(());
    }
    println!(
        "根目录 {root}\n用时 {}s，共 {} 种扩展名\n",
        elapsed.as_secs(),
        by_ext.len()
    );
    for (ext, st) in by_ext {
        println!(
            ".{ext}: 找到 {} 抽样 {} 成功 {} 无标签 {} 失败 {}",
            st.found,
            st.sampled,
            st.ok,
            st.no_tag,
            st.errors.len()
        );
        if !st.formats.is_empty() {
            println!(
                "    容器: {:?}  标签: {:?}",
                st.formats.iter().collect::<Vec<_>>(),
                st.tag_types.iter().collect::<Vec<_>>()
            );
        }
        if st.ok > 0 {
            let mut line = String::new();
            for (f, n) in &st.fields {
                line.push_str(&format!("{f}={n} "));
            }
            println!("    字段命中（共 {} 首）: {}", st.ok, line.trim_end());
        }
        if st.rt_ok + st.rt_fail + st.rt_unsupported > 0 {
            println!(
                "    往返: 通过 {} 失败 {} 写不支持 {}",
                st.rt_ok, st.rt_fail, st.rt_unsupported
            );
            for e in st.rt_errors.iter().take(3) {
                println!("    往返错误: {e}");
            }
        }
        for e in st.errors.iter().take(3) {
            println!("    错误: {e}");
        }
    }
    Ok(())
}

/// 按扩展名分组抽样读标签。
///
/// 目的：回答「这个库里的每种格式，到底能读出哪些字段」。
/// 网络盘上请用 --file 定点读几个样例；遍历整棵树要先 --max-dirs/--max-sec 封顶。
fn cmd_formats(
    dir: &str,
    files: &[String],
    per_ext: usize,
    max_dirs: usize,
    max_sec: u64,
    json: bool,
    roundtrip: bool,
) -> anyhow::Result<()> {
    use std::collections::BTreeMap;

    let mut by_ext: BTreeMap<String, FmtStat> = BTreeMap::new();
    let t0 = std::time::Instant::now();
    let mut rt_seq = 0usize;
    let tmpdir = std::env::temp_dir().join(format!("mt-roundtrip-{}", std::process::id()));
    if roundtrip {
        std::fs::create_dir_all(&tmpdir)?;
        println!("往返校验的副本放在 {}（不动原文件）", tmpdir.display());
    }

    // 定点模式：只读指定的这几个文件，完全不遍历
    if !files.is_empty() {
        for f in files {
            let p = std::path::PathBuf::from(f);
            let Some(ext) = p
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.to_lowercase())
            else {
                continue;
            };
            let st = by_ext.entry(ext).or_insert_with(FmtStat::new);
            st.found += 1;
            st.sampled += 1;
            read_one(&p, st);
            if roundtrip {
                match roundtrip_one(&p, &tmpdir, rt_seq) {
                    Roundtrip::Ok => st.rt_ok += 1,
                    Roundtrip::Failed(e) => {
                        st.rt_fail += 1;
                        if st.rt_errors.len() < 4 {
                            st.rt_errors.push(format!("{}: {e}", p.display()));
                        }
                    }
                    Roundtrip::Unsupported => st.rt_unsupported += 1,
                }
                rt_seq += 1;
            }
        }
        return report_formats(&by_ext, dir, t0.elapsed(), json);
    }

    let root = std::path::PathBuf::from(dir);
    let mut stack = vec![root.clone()];
    let mut dirs_done = 0usize;

    while let Some(d) = stack.pop() {
        if dirs_done >= max_dirs || t0.elapsed().as_secs() >= max_sec {
            break;
        }
        dirs_done += 1;
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if !is_audio(&p) {
                continue;
            }
            let Some(ext) = p
                .extension()
                .and_then(|x| x.to_str())
                .map(|x| x.to_lowercase())
            else {
                continue;
            };
            let st = by_ext.entry(ext).or_insert_with(FmtStat::new);
            st.found += 1;
            if st.sampled >= per_ext {
                continue;
            }
            st.sampled += 1;
            read_one(&p, st);
            if roundtrip {
                match roundtrip_one(&p, &tmpdir, rt_seq) {
                    Roundtrip::Ok => st.rt_ok += 1,
                    Roundtrip::Failed(e) => {
                        st.rt_fail += 1;
                        if st.rt_errors.len() < 4 {
                            st.rt_errors.push(format!("{}: {e}", p.display()));
                        }
                    }
                    Roundtrip::Unsupported => st.rt_unsupported += 1,
                }
                rt_seq += 1;
            }
        }
    }

    report_formats(&by_ext, dir, t0.elapsed(), json)
}
