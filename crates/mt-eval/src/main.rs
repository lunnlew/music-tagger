use std::path::PathBuf;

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
        #[arg(long, default_value_t = 0.50)]
        review: f32,
        /// top1 与 top2 的最小分差
        #[arg(long, default_value_t = 0.05)]
        margin: f32,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let dir = std::path::Path::new(&cli.set);
    let albums = mt_eval::golden::load(&dir.join("known-good.jsonl"))?;
    std::fs::create_dir_all(&cli.out)?;

    match cli.cmd {
        Cmd::Gate => {
            let rep = mt_eval::run_gate(dir)?;
            write_report(&cli.out, &rep)?;
            println!(
                "gate: total={} train={} holdout={} ok={} auto_recall={:.3}",
                rep.total, rep.train, rep.holdout, rep.ok, rep.auto_recall
            );
            Ok(())
        }
        Cmd::Report => {
            let mut albums = albums.clone();
            let amb = dir.join("ambiguous.jsonl");
            if amb.exists() {
                albums.extend(mt_eval::golden::load(&amb)?);
            }
            let rep = mt_eval::evaluate(&albums);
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
        Cmd::Scan {
            from,
            to,
            step,
            review,
            margin,
        } => {
            let mut albums = albums.clone();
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
            let out_path = cli.out.join("scan.json");
            std::fs::write(&out_path, serde_json::to_string_pretty(&rows)?)?;
            println!("scan written: {}", out_path.display());
            Ok(())
        }
    }
}

fn write_report(out: &std::path::Path, rep: &mt_eval::GateReport) -> anyhow::Result<()> {
    std::fs::write(out.join("report.json"), serde_json::to_string_pretty(rep)?)?;
    Ok(())
}
