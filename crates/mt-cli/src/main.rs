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
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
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
                    "index-only files={} audio={} skipped={}",
                    stats.files, seen, stats.skipped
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
    p.extension()
        .and_then(|x| x.to_str())
        .map(|x| {
            matches!(
                x.to_lowercase().as_str(),
                "flac" | "mp3" | "m4a" | "wma" | "ogg" | "opus" | "wav"
            )
        })
        .unwrap_or(false)
}

fn mt_server_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn web_version() -> &'static str {
    option_env!("MT_WEB_VERSION").unwrap_or("(dev)")
}
