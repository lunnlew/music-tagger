use std::path::PathBuf;

use clap::Parser;

use mt_eval::{evaluate, EvalReport, GoldenAlbum};
use mt_core::Weights;

/// 音橱准确率评估（离线、确定性）
#[derive(Parser, Debug)]
#[command(name = "mt-eval", version)]
struct Cli {
    /// golden 目录（含 *.json）
    #[arg(long, default_value = "tests/golden/v0.1")]
    set: String,

    /// 报告输出目录
    #[arg(long, default_value = "target/eval")]
    out: PathBuf,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let mut albums: Vec<GoldenAlbum> = Vec::new();
    if std::path::Path::new(&cli.set).is_dir() {
        for entry in std::fs::read_dir(&cli.set)? {
            let p = entry?.path();
            if p.extension().and_then(|e| e.to_str()) == Some("json") {
                let text = std::fs::read_to_string(&p)?;
                let album: GoldenAlbum = serde_json::from_str(&text)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
                albums.push(album);
            }
        }
    }

    let report: EvalReport = evaluate(&cli.set, &albums, &Weights::default());

    std::fs::create_dir_all(&cli.out)?;
    std::fs::write(
        cli.out.join("report.json"),
        serde_json::to_string_pretty(&report)?,
    )?;

    let m = &report.metrics;
    println!(
        "albums={} auto={} correct={} review={} no_match={}",
        m.albums, m.auto, m.correct, m.review, m.no_match
    );
    println!(
        "precision={:.3} album_exact={:.3} coverage={:.3}",
        m.precision, m.album_exact, m.coverage
    );
    for a in &report.albums {
        match &a.outcome {
            mt_eval::Outcome::Auto { release_id, correct, score } => println!(
                "  {} -> AUTO {} score={:.3} {}",
                a.id,
                release_id,
                score,
                if *correct { "OK" } else { "WRONG" }
            ),
            mt_eval::Outcome::Review { top_score, reason } => {
                println!("  {} -> REVIEW top={:.3} ({})", a.id, top_score, reason)
            }
            mt_eval::Outcome::NoMatch { top_score } => {
                println!("  {} -> NO_MATCH top={:.3}", a.id, top_score)
            }
        }
    }
    println!("report: {}", cli.out.join("report.json").display());
    Ok(())
}