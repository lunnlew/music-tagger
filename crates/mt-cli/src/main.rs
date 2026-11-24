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

    /// 跑金标门禁（等价 mt-eval gate）
    EvalGate {
        /// golden 目录
        #[arg(long, default_value = "tests/golden/v1")]
        set: String,
    },

    /// 按扩展名分组抽样读标签，报告每个格式的字段覆盖情况
    Formats {
        /// 库根目录
        #[arg(long)]
        dir: String,
        /// 每个扩展名最多抽几个
        #[arg(long, default_value_t = 20)]
        per_ext: usize,
        /// 每个扩展名最多找几个（找到即停，不遍历全部）
        #[arg(long, default_value_t = 400)]
        scan_per_ext: usize,
        /// 输出 JSON（便于存证据）
        #[arg(long)]
        json: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Formats {
            dir,
            per_ext,
            scan_per_ext,
            json,
        } => {
            cmd_formats(&dir, per_ext, scan_per_ext, json)?;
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

/// 按扩展名分组抽样读标签。
///
/// 目的：回答「这个库里的每种格式，到底能读出哪些字段」。
/// 用 read_bytes（读进内存再解析）而不是 read_file：SMB 上后者单文件十来秒。
fn cmd_formats(dir: &str, per_ext: usize, scan_per_ext: usize, json: bool) -> anyhow::Result<()> {
    use std::collections::BTreeMap;

    struct Stat {
        found: usize,
        sampled: usize,
        ok: usize,
        no_tag: usize,
        errors: Vec<String>,
        formats: std::collections::BTreeSet<String>,
        tag_types: std::collections::BTreeSet<String>,
        // 字段 -> 非空个数
        fields: BTreeMap<&'static str, usize>,
        // 有封面
        cover: usize,
    }
    impl Stat {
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
                cover: 0,
            }
        }
    }

    let root = std::path::PathBuf::from(dir);
    let mut by_ext: BTreeMap<String, Stat> = BTreeMap::new();
    let mut stack = vec![root.clone()];
    let t0 = std::time::Instant::now();

    while let Some(d) = stack.pop() {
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
            let st = by_ext.entry(ext).or_insert_with(Stat::new);
            st.found += 1;
            // 没有标签的文件在读之前不知道，所以按「找到数」封顶
            if st.found > scan_per_ext || st.sampled >= per_ext {
                continue;
            }
            st.sampled += 1;
            // 只读头尾（标签在文件头或尾）：网络盘上比整块读省掉 O(大小) 的传输
            match mt_tagger::read::read_head_tail(&p) {
                Ok(r) => {
                    st.ok += 1;
                    st.formats.insert(r.format.clone());
                    if let Some(t) = r.tag_type {
                        st.tag_types.insert(format!("{t:?}"));
                    }
                    let t = &r.tags;
                    let mut hit = |name: &'static str, present: bool| {
                        if present {
                            *st.fields.entry(name).or_insert(0) += 1;
                        }
                    };
                    let has = |v: &Option<String>| {
                        v.as_ref().map(|s| !s.trim().is_empty()).unwrap_or(false)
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
    }

    if json {
        let mut out = serde_json::Map::new();
        for (ext, st) in &by_ext {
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
                    "cover": st.cover,
                }),
            );
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "root": dir,
                "elapsed_sec": t0.elapsed().as_secs(),
                "by_ext": out,
            }))?
        );
        return Ok(());
    }

    println!(
        "根目录 {dir}\n用时 {}s，共 {} 种扩展名\n",
        t0.elapsed().as_secs(),
        by_ext.len()
    );
    for (ext, st) in &by_ext {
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
        for e in st.errors.iter().take(3) {
            println!("    错误: {e}");
        }
    }
    Ok(())
}
