use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;

/// 音橱服务端（浏览器 / 容器形态）
#[derive(Parser, Debug)]
#[command(name = "mt-server", version, about = "Music Shelf server")]
struct Cli {
    /// 监听地址。默认只绑本机（spec §30.3）
    #[arg(long, default_value = "127.0.0.1:8080")]
    bind: String,

    /// 数据目录（数据库、备份、回收区）
    #[arg(long, default_value = "./data")]
    data: PathBuf,

    /// 音乐根目录
    #[arg(long)]
    music: Option<PathBuf>,

    /// 只读模式：只扫描与出报告，不写入
    #[arg(long, default_value_t = false)]
    read_only: bool,

    /// 前端产物目录
    #[arg(long, default_value = "web/dist")]
    dist: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mt_server=info,tower_http=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let addr: SocketAddr = cli.bind.parse()?;
    mt_server::run_server(addr, cli.data, cli.music, cli.read_only, cli.dist).await
}
