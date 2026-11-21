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

fn mt_server_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn web_version() -> &'static str {
    option_env!("MT_WEB_VERSION").unwrap_or("(dev)")
}
