use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

/// 音橱准确率评估（离线、确定性）。
#[derive(Parser, Debug)]
#[command(name = "mt-eval", version)]
struct Cli {
    /// golden 目录
    #[arg(long, default_value = "tests/golden/v1")]
    set: String,

    /// 报告输出目录
    #[arg(long, default_value = "target/eval")]
    out: PathBuf,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// 跑门禁：低于阈值退出码 1（CI 用）
    Gate,
    /// 出详细报告（训练 + holdout 都跑）
    Report,
    /// 真机扫描基准：对目录跑 mt-scan，打印计数与耗时（SMB/NAS 效率测试用）
    ScanDir {
        /// 库根目录（如 NAS 挂载点）
        #[arg(long)]
        dir: String,
        /// 上次扫描的 path_key->(size,mtime) JSON，用于验证「未变跳过」
        #[arg(long)]
        prev: Option<PathBuf>,
        /// 把本次扫描结果写成上面格式的 JSON（供下次 --prev）
        #[arg(long)]
        save_prev: Option<PathBuf>,
    },
    /// 阈值扫描：auto 阈值 vs 自动采纳量/命中/错判/漏自动（速度-准确权衡）
    Scan {
        /// auto 阈值起点
        #[arg(long, default_value_t = 0.60)]
        from: f32,
        /// auto 阈值终点
        #[arg(long, default_value_t = 0.98)]
        to: f32,
        /// 步进
        #[arg(long, default_value_t = 0.02)]
        step: f32,
        /// review 阈值（低于此值判 NoMatch）
        #[arg(long, default_value_t = mt_eval::thresholds::MIN_REVIEW)]
        review: f32,
        /// top1 与 top2 的最小分差
        #[arg(long, default_value_t = mt_eval::thresholds::MARGIN)]
        margin: f32,
    },
    /// 候选级 replay：真实候选列表 → score_album + decide → 确定性 JSON 报告
    Replay {
        /// 候选夹具目录（`tests/golden/candidates/v1`）
        #[arg(long, default_value = "tests/golden/candidates/v1")]
        dir: PathBuf,
        /// JSON 报告输出路径（默认 <out>/replay.json）
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// 候选级 replay 门禁：写机器可读 + 人读报告；判定不通过退出码 1
    ReplayGate {
        /// 候选夹具目录（`tests/golden/candidates/v1`；`--engine fusion` 时默认 `tests/golden/fusion/v1`）
        #[arg(long)]
        dir: Option<PathBuf>,
        /// JSON 报告输出路径（默认 <out>/replay-gate.json；`--engine fusion` 时 <out>/replay-gate-fusion.json）
        #[arg(long)]
        json: Option<PathBuf>,
        /// 人读 Markdown 报告路径（默认 artifacts/mt-eval/replay-gate.md，相对当前目录）
        #[arg(long)]
        report: Option<PathBuf>,
        /// 门禁口径：album（专辑级 score_album+decide，默认）| track（逐曲 recognize）| fusion（多源融合信任校准）
        #[arg(long, default_value = "album")]
        engine: String,
    },
    /// 多源融合阈值校准（#1031 第 4 片）：`replay-gate --engine fusion` 的兼容别名
    FusionGate {
        /// 融合夹具目录（`tests/golden/fusion/v1`）
        #[arg(long, default_value = "tests/golden/fusion/v1")]
        dir: PathBuf,
        /// JSON 报告输出路径（默认 <out>/fusion-gate.json）
        #[arg(long)]
        json: Option<PathBuf>,
        /// 人读 Markdown 报告路径（默认 artifacts/mt-eval/fusion-gate.md）
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// 影子比对：同一批候选上并排跑「逐曲独立」与「专辑级对齐」，只记录分歧（#15 AC2）
    Shadow {
        /// 候选夹具目录（`tests/golden/candidates/v1`）
        #[arg(long, default_value = "tests/golden/candidates/v1")]
        dir: PathBuf,
        /// 「已入库样本」JSONL 文件（#992）：给出时优先用它读输入，
        /// 不再读 `--dir` 下的 golden 夹具。每行一张真实库已入库专辑。
        #[arg(long)]
        samples: Option<PathBuf>,
        /// JSON 报告输出路径（默认 <out>/shadow.json）
        #[arg(long)]
        json: Option<PathBuf>,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    match cli.cmd {
        Cmd::Gate => {
            let dir = Path::new(&cli.set);
            let rep = mt_eval::run_gate(dir)?;
            std::fs::create_dir_all(&cli.out)?;
            write_report(&cli.out, &rep)?;
            println!(
                "gate: total={} train={} holdout={} ok={} auto_recall={:.3}",
                rep.total, rep.train, rep.holdout, rep.ok, rep.auto_recall
            );
            Ok(())
        }
        Cmd::Report => {
            let dir = Path::new(&cli.set);
            let mut albums = mt_eval::golden::load(&dir.join("known-good.jsonl"))?;
            let amb = dir.join("ambiguous.jsonl");
            if amb.exists() {
                albums.extend(mt_eval::golden::load(&amb)?);
            }
            let rep = mt_eval::evaluate(&albums);
            std::fs::create_dir_all(&cli.out)?;
            write_report(&cli.out, &rep)?;
            println!(
                "report: total={} train={} holdout={} ok={} auto_recall={:.3} failures={}",
                rep.total,
                rep.train,
                rep.holdout,
                rep.ok,
                rep.auto_recall,
                rep.failures.len()
            );
            for f in rep.failures.iter().take(20) {
                println!(
                    "  FAIL {} expected={} got={} exp_score={:.3} top={:.3}",
                    f.id, f.expected, f.got, f.expected_score, f.top_score
                );
            }
            Ok(())
        }
        Cmd::ScanDir {
            dir,
            prev,
            save_prev,
        } => {
            let root = std::path::PathBuf::from(&dir);
            let previous: std::collections::HashMap<String, (u64, i64)> = match &prev {
                Some(p) => {
                    let raw = std::fs::read_to_string(p)?;
                    serde_json::from_str(&raw)?
                }
                None => Default::default(),
            };
            let t = std::time::Instant::now();
            let (entries, skipped, stats) =
                mt_scan::scan(&root, &mt_scan::ScanRules::default(), &previous);
            println!(
                "scanned files={} audio={} unchanged={} skipped={} failed={} elapsed_ms={}",
                stats.files,
                stats.audio,
                stats.unchanged,
                skipped.len(),
                stats.read_failed,
                t.elapsed().as_millis()
            );
            if let Some(out) = &save_prev {
                let map: std::collections::HashMap<String, (u64, i64)> = entries
                    .iter()
                    .map(|e| (e.path_key.clone(), (e.size, e.mtime)))
                    .collect();
                std::fs::write(out, serde_json::to_string(&map)?)?;
                println!("saved prev: {}", out.display());
            }
            Ok(())
        }
        Cmd::Scan {
            from,
            to,
            step,
            review,
            margin,
        } => {
            let dir = Path::new(&cli.set);
            let mut albums = mt_eval::golden::load(&dir.join("known-good.jsonl"))?;
            let amb = dir.join("ambiguous.jsonl");
            if amb.exists() {
                albums.extend(mt_eval::golden::load(&amb)?);
            }
            let rows = mt_eval::eval::scan(&albums, from, to, step, review, margin);
            println!(
                "{:>8} {:>6} {:>8} {:>6} {:>6} {:>6} {:>10}",
                "min_auto", "auto", "hit", "wrong", "missed", "expect", "precision"
            );
            for r in &rows {
                println!(
                    "{:>8.2} {:>6} {:>8} {:>6} {:>6} {:>6} {:>10}",
                    r.min_auto,
                    r.auto,
                    r.auto_hit,
                    r.auto_wrong,
                    r.missed_auto,
                    r.expect_auto,
                    r.auto_precision
                        .map(|p| format!("{:.3}", p))
                        .unwrap_or_else(|| "-".to_string())
                );
            }
            std::fs::create_dir_all(&cli.out)?;
            let out_path = cli.out.join("scan.json");
            std::fs::write(&out_path, serde_json::to_string_pretty(&rows)?)?;
            println!("scan written: {}", out_path.display());
            Ok(())
        }
        Cmd::Replay { dir, json } => {
            let albums = mt_eval::replay::load_dir(&dir)?;
            let rep = mt_eval::replay::replay(&albums);
            let out_path = json.unwrap_or_else(|| cli.out.join("replay.json"));
            write_json_report(&out_path, &rep)?;
            print_replay(&rep);
            println!("replay written: {}", out_path.display());
            Ok(())
        }
        Cmd::ReplayGate {
            dir,
            json,
            report,
            engine,
        } => {
            if engine == "fusion" {
                let dir = dir.unwrap_or_else(|| PathBuf::from("tests/golden/fusion/v1"));
                return run_fusion_gate(
                    &dir,
                    json.unwrap_or_else(|| cli.out.join("replay-gate-fusion.json")),
                    report.unwrap_or_else(|| {
                        PathBuf::from("artifacts/mt-eval/replay-gate-fusion.md")
                    }),
                );
            }
            let dir = dir.unwrap_or_else(|| PathBuf::from("tests/golden/candidates/v1"));
            let albums = mt_eval::replay::load_dir(&dir)?;
            let rep = mt_eval::replay::replay(&albums);
            let verdict = match engine.as_str() {
                "album" => mt_eval::replay::gate_verdict(&rep),
                "track" => mt_eval::replay::track_gate_verdict(&rep),
                other => anyhow::bail!("未知 --engine：{other}（album | track | fusion）"),
            };
            let json_path = json.unwrap_or_else(|| cli.out.join("replay-gate.json"));
            // 先落盘再判定退出码：门禁失败时人读报告也必须能定位失败样例。
            write_json_report(&json_path, &rep)?;
            let report_path =
                report.unwrap_or_else(|| PathBuf::from("artifacts/mt-eval/replay-gate.md"));
            write_human_report(&report_path, &rep, &dir, &verdict)?;
            print_replay(&rep);
            if engine == "track" {
                println!(
                    "track engine: train tracks={} auto={} precision={:?} coverage={:?}; holdout auto={} wilson_lb={:?}",
                    rep.track_engine.train.tracks,
                    rep.track_engine.train.auto,
                    rep.track_engine.train.auto_precision,
                    rep.track_engine.train.coverage,
                    rep.track_engine.holdout.auto,
                    rep.track_engine.holdout.auto_precision_wilson_lower_95,
                );
            }
            println!(
                "replay gate: {}（json: {}，人读: {}）",
                if verdict.passed { "通过" } else { "失败" },
                json_path.display(),
                report_path.display()
            );
            if !verdict.passed {
                anyhow::bail!("{}", verdict.reasons.join("; "));
            }
            Ok(())
        }
        Cmd::FusionGate { dir, json, report } => run_fusion_gate(
            &dir,
            json.unwrap_or_else(|| cli.out.join("fusion-gate.json")),
            report.unwrap_or_else(|| PathBuf::from("artifacts/mt-eval/fusion-gate.md")),
        ),
        Cmd::Shadow { dir, samples, json } => {
            let albums = match samples {
                Some(sample_path) => mt_eval::shadow::load_samples(&sample_path)?,
                None => mt_eval::replay::load_dir(&dir)?,
            };
            let rep = mt_eval::shadow::compare_default(&albums);
            let out_path = json.unwrap_or_else(|| cli.out.join("shadow.json"));
            write_json_report(&out_path, &rep)?;
            print_shadow(&rep);
            println!("shadow written: {}", out_path.display());
            Ok(())
        }
    }
}

/// 写机器可读 JSON 报告（建父目录；末尾换行）。
fn write_json_report<T: serde::Serialize>(path: &std::path::Path, rep: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{}\n", serde_json::to_string_pretty(rep)?))?;
    Ok(())
}

/// 写人读 Markdown 报告（建父目录；内容确定性，不含时间戳/输出路径）。
fn write_human_report(
    path: &std::path::Path,
    rep: &mt_eval::ReplayReport,
    dir: &std::path::Path,
    verdict: &mt_eval::replay::GateVerdict,
) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(
        path,
        mt_eval::report::render_human_report(rep, dir, verdict),
    )?;
    Ok(())
}

/// 多源融合门禁入口（`replay-gate --engine fusion` 与 `fusion-gate` 共用）：
/// 加载融合夹具 → replay → 信任校准判定 → 先落盘 JSON/人读报告再按判定决定退出码。
fn run_fusion_gate(
    dir: &std::path::Path,
    json_path: PathBuf,
    report_path: PathBuf,
) -> anyhow::Result<()> {
    let albums = mt_eval::load_fusion_dir(dir)?;
    let rep = mt_eval::replay(&albums);
    let Some(dist) = rep.fusion.as_ref() else {
        anyhow::bail!("融合夹具必须产出融合分布");
    };
    let verdict = mt_eval::fusion_verdict(dist);
    write_json_report(&json_path, &rep)?;
    if let Some(parent) = report_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(
        &report_path,
        mt_eval::report::render_fusion_report(dist, dir, &verdict),
    )?;
    print_fusion(dist);
    println!(
        "fusion gate: {}（json: {}，人读: {}）",
        if verdict.passed { "通过" } else { "失败" },
        json_path.display(),
        report_path.display()
    );
    if !verdict.passed {
        anyhow::bail!("{}", verdict.reasons.join("; "));
    }
    Ok(())
}

fn write_report(out: &std::path::Path, rep: &mt_eval::GateReport) -> anyhow::Result<()> {
    std::fs::write(out.join("report.json"), serde_json::to_string_pretty(rep)?)?;
    Ok(())
}

/// 打印融合门禁结果：信任校准（门禁口径）+ 旧 confidence 口径对照（非门禁）。
fn print_fusion(dist: &mt_eval::FusionDistribution) {
    println!(
        "fusion: schema={} items={} caliber=\"{}\"",
        dist.schema, dist.items, dist.caliber
    );
    for (label, stats) in [("train", &dist.train), ("holdout", &dist.holdout)] {
        println!(
            "  {label}: total={} expected_auto={} auto={} auto_correct={} auto_recall={:?} review={} none={} pass={} dangerous={} missed_auto={} conflict_items={} conflict_auto={} conflict_misadopted={} conflict_misadopt_rate={:?} high_tier={} high_tier_pass={} tier_agreement={:?}",
            stats.total,
            stats.expected_auto,
            stats.auto,
            stats.auto_correct,
            stats.auto_recall,
            stats.review,
            stats.none,
            stats.pass,
            stats.dangerous,
            stats.missed_auto,
            stats.conflict_items,
            stats.conflict_auto,
            stats.conflict_misadopted,
            stats.conflict_misadopt_rate,
            stats.high_tier_items,
            stats.high_tier_pass,
            stats.tier_agreement,
        );
        for f in &stats.failures {
            println!(
                "    FAIL[{label}] {} scenario={} expected={} got={} conf={:?} tier={} winner_trust={:?} dissent_trust={:?} trust_conflict={} conflict={}",
                f.id,
                f.scenario,
                f.expected,
                f.got,
                f.max_confidence,
                f.tier,
                f.max_winner_trust,
                f.max_dissent_trust,
                f.trust_conflict,
                f.conflict,
            );
        }
    }
    println!(
        "  legacy(confidence-only, non-gating): min_auto={:.2} auto={} pass={} dangerous={}",
        dist.min_auto, dist.auto, dist.pass, dist.dangerous
    );
    println!(
        "  proposal_confidence_hist={:?}",
        dist.proposal_confidence_hist
    );
    println!(
        "  album_max_confidence_hist={:?}",
        dist.album_max_confidence_hist
    );
    println!("  by_tier={:?}", dist.by_tier);
    for c in &dist.comparisons {
        println!(
            "  legacy min_auto={:.2}: auto={} pass={} dangerous={} missed_auto={}",
            c.min_auto, c.auto, c.pass, c.dangerous, c.missed_auto
        );
    }
}

fn print_shadow(rep: &mt_eval::ShadowReport) {
    println!(
        "shadow: schema={} albums={} tracks={} changed={} changed_confident={} legacy_errors={} v2_errors={} legacy_ambiguous={}",
        rep.schema,
        rep.albums,
        rep.tracks,
        rep.changed,
        rep.changed_confident,
        rep.legacy_errors,
        rep.v2_errors,
        rep.legacy_ambiguous
    );
    for it in rep.items.iter().filter(|i| i.changed > 0).take(20) {
        println!(
            "  {} [{}] v2={} changed={}/{} legacy_err={} v2_err={}",
            it.id,
            it.hard_case,
            it.v2_decision,
            it.changed,
            it.tracks,
            it.legacy_errors,
            it.v2_errors
        );
        for s in &it.samples {
            println!(
                "    #{} {:?} legacy={:?}/{:?} v2={:?}/{:?}",
                s.track_index,
                s.title,
                s.legacy_release_id,
                s.legacy_track_index,
                s.v2_release_id,
                s.v2_track_index
            );
        }
    }
}

fn print_replay(rep: &mt_eval::ReplayReport) {
    println!(
        "replay: schema={} total={} train={} holdout={}",
        rep.schema, rep.total, rep.train, rep.holdout
    );
    for (split, stats) in [("train", &rep.train_stats), ("holdout", &rep.holdout_stats)] {
        let precision = stats
            .auto_precision
            .map(|p| format!("{p:.3}"))
            .unwrap_or_else(|| "-".to_string());
        let wilson_lb = stats
            .auto_precision_wilson_lower_95
            .map(|p| format!("{p:.3}"))
            .unwrap_or_else(|| "-".to_string());
        println!(
            "  {split}: auto={} auto_correct={} precision={precision} wilson_lb={wilson_lb} dangerous={} failures={}",
            stats.auto,
            stats.auto_correct,
            stats.dangerous,
            stats.failures.len()
        );
        for f in &stats.failures {
            println!(
                "    FAIL[{split}] {} hard_case={} expected={} got={} diff={:?} expected_release={:?} got_release={:?}",
                f.id,
                f.hard_case,
                f.expected,
                f.got,
                f.diff,
                f.expected_release_id,
                f.got_release_id
            );
            for s in &f.scores {
                println!(
                    "      cand{}{} score={:.3} pairs={} penalty={:.3}",
                    if s.is_expected { "*" } else { " " },
                    s.release_id,
                    s.score,
                    s.pairs_matched,
                    s.track_count_penalty
                );
            }
        }
    }
}
