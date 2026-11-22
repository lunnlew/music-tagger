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

    /// 健康检查模式：探测本机 /healthz，供容器 healthcheck 用
    #[arg(long, default_value_t = false)]
    probe: bool,
}

/// 极简 HTTP GET：只读第一行，200 即健康（distroless 里没有 curl/wget）。
fn probe(bind: &str) -> anyhow::Result<()> {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let host = bind.rsplit_once(':').map(|(h, _)| h).unwrap_or("127.0.0.1");
    let host = if host == "0.0.0.0" { "127.0.0.1" } else { host };
    let port = bind.rsplit_once(':').map(|(_, p)| p).unwrap_or("8080");
    let mut s = TcpStream::connect(format!("{host}:{port}"))?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    s.write_all(b"GET /healthz HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut buf = [0u8; 64];
    let n = s.read(&mut buf)?;
    let head = String::from_utf8_lossy(&buf[..n]);
    if head.contains("200") {
        Ok(())
    } else {
        anyhow::bail!("healthz 非 200: {}", head.lines().next().unwrap_or(""))
    }
}

#[tokio::main(worker_threads = 16)]
async fn main() -> anyhow::Result<()> {
    // 本地 .env：不覆盖已存在的真实环境变量（容器/CI 里设置的优先）
    // 只影响进程环境，不会写到数据库
    let _ = dotenvy::dotenv();
    let _t_start = std::time::Instant::now();
    let cli = Cli::parse();

    // 统一日志：同时写 stdout 与 data/logs（按天滚动），便于事后查真实日志。
    // 必须在 parse 之后初始化：需要知道 data 目录。
    {
        use tracing_subscriber::fmt::writer::MakeWriterExt;
        let log_dir = cli.data.join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let file = tracing_appender::rolling::daily(&log_dir, "mt-server.log");
        let (nb, guard) = tracing_appender::non_blocking(file);
        // guard 必须活到进程结束，否则尾部日志会丢
        std::mem::forget(guard);
        let writer = std::io::stdout.and(nb);
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "mt_server=info,tower_http=info".into());
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(writer)
            .with_ansi(false)
            .try_init();
    }
    if cli.probe {
        return probe(&cli.bind);
    }
    let addr: SocketAddr = cli.bind.parse()?;
    mt_server::run_server(addr, cli.data, cli.music, cli.read_only, cli.dist).await
}
