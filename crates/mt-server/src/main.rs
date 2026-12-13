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

/// 进程是否还活着（用于判定锁文件是不是崩溃残留）。
fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = mt_server::hidden_command("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()),
            Err(_) => true,
        }
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(true)
    }
}

/// 同一数据目录只允许一个实例。
///
/// 多个实例同时打开同一个 SQLite 库会互相争锁，表现为接口超时、界面数据不更新，
/// 而且从外部很难看出是多开导致的（这一条在文档里提醒过，但提醒挡不住误操作）。
/// 做法：数据目录下放 `server.lock`，后台每 30 秒刷一次 mtime；
/// 启动时若发现锁文件在 90 秒内被刷过，说明另一个实例活着，直接退出。
fn guard_single_instance(data_dir: &std::path::Path) -> anyhow::Result<()> {
    use std::time::{Duration, SystemTime};
    let lock = data_dir.join("server.lock");
    if let Ok(meta) = std::fs::metadata(&lock) {
        let fresh = meta
            .modified()
            .ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|d| d.as_secs() < 90)
            .unwrap_or(false);
        let pid = std::fs::read_to_string(&lock)
            .unwrap_or_default()
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches("pid=")
            .parse::<u32>()
            .ok();
        // 只有「锁新鲜」且「那个 PID 真的还活着」才算被占用。
        // 只看 mtime 会让崩溃后的重启被挡 90 秒，这正是最需要立刻重启的时候。
        //
        // 特例：pid 等于自己时一定不是「另一个实例」——同一命名空间里活进程 pid 唯一。
        // 容器重启就是这种情形：旧容器的 pid=1 与本次进程的 pid=1 相同，
        // 若按「pid 活着」判断会把正常重启永久挡住，只能手删锁文件。
        let same_pid = pid == Some(std::process::id());
        if fresh && !same_pid && pid.map(pid_alive).unwrap_or(true) {
            anyhow::bail!(
                "数据目录 {} 已被另一个实例占用（pid={}）。同一目录只能跑一个服务；\
                 确认没有其它 mt-server 在运行时，删除 {} 后重试。",
                data_dir.display(),
                pid.unwrap_or(0),
                lock.display()
            );
        }
    }
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(&lock, format!("pid={}\n", std::process::id()))?;
    // 后台心跳：进程活着就持续刷新 mtime
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(30));
            let _ = std::fs::write(&lock, format!("pid={}\n", std::process::id()));
        }
    });
    Ok(())
}

#[tokio::main(worker_threads = 16)]
async fn main() -> anyhow::Result<()> {
    // 本地 .env：不覆盖已存在的真实环境变量（容器/CI 里设置的优先）
    // 只影响进程环境，不会写到数据库
    let _ = dotenvy::dotenv();
    let _t_start = std::time::Instant::now();
    let cli = Cli::parse();
    // 同一数据目录只能有一个实例（多开会争抢 SQLite 锁）
    if !cli.probe {
        guard_single_instance(&cli.data)?;
    }

    // 统一日志：同时写 stdout 与 data/logs（按天滚动），便于事后查真实日志。
    // 必须在 parse 之后初始化：需要知道 data 目录。
    // guard 必须活到 main 结束：不再 mem::forget，改成显式 drop + 冲刷，
    // 否则进程退出时最后几条日志（往往就是死因）会丢在缓冲里。
    let log_guard;
    {
        let log_dir = cli.data.join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let file = tracing_appender::rolling::daily(&log_dir, "mt-server.log");
        // 关键：日志写入器必须**永不阻塞 worker**。
        // 之前 stdout 是同步写：服务被 `*>` / 管道接走时，pipe 缓冲一满，
        // stdout 写就卡住；tracing 的全局写锁被占住，所有打日志的 worker
        // 一起停摆（NAS 实测 tag 50 / fp 128 后双双静默，healthz 只看到 stalled）。
        // 现在只写按天滚动的文件，并用 lossy 非阻塞队列：磁盘慢时丢日志，不丢 worker。
        let (nb, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
            .lossy(true)
            .finish(file);
        log_guard = guard;
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "mt_server=info,tower_http=info".into());
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(nb)
            .with_ansi(false)
            .try_init();
    }
    if cli.probe {
        return probe(&cli.bind);
    }
    let addr: SocketAddr = cli.bind.parse()?;
    let res = mt_server::run_server(addr, cli.data, cli.music, cli.read_only, cli.dist).await;
    // 退出前把非阻塞日志写入器里剩下的内容刷出去
    drop(log_guard);
    std::thread::sleep(std::time::Duration::from_millis(200));
    res
}
