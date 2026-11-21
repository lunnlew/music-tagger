# 12 · 部署形态：桌面 / 浏览器 / 容器

> 本文为 §30：三种交付形态如何共用一套核心与一套前端，以及容器化的工程细节。
> 全文索引见 [README](README.md)。章节号在整套设计里全局唯一。

---

## 30. 部署形态

### 30.1 一个核心，三种外壳

```
                    mt-core / mt-db / mt-tagger / mt-scan / mt-sources
                                      │
                         mt-api（DTO + TS 类型）
                                      │
        ┌─────────────────────────────┼─────────────────────────────┐
        │                             │                             │
   mt-app (Tauri)               mt-server (axum)               mt-cli
   窗口 + WebView                REST + SSE + 静态资源           无 UI
        │                             │                             │
   内嵌 mt-server               容器 / NAS / VPS               cron / CI
   （127.0.0.1:随机端口）        （0.0.0.0:8080）
```

**唯一的前端**是 `web/` 产物；桌面版把它塞进 WebView，服务端把它 `rust-embed` 进二进制。

### 30.2 桌面（Tauri）

| 项 | 做法 |
|---|---|
| 后端接入 | 进程内启动 `mt-server`，绑 `127.0.0.1` 随机端口，WebView 加载 `http://127.0.0.1:<port>` |
| 鉴权 | 启动时生成一次性 token，注入 `window.__MT_TOKEN__`，所有请求带 `Authorization` |
| 为什么不用 `invoke` | 统一走 HTTP，前端只有一套请求代码；调试时能直接用浏览器打开 |
| 窗口 | 自绘标题栏（Windows 右上角留 138px）、最小尺寸 1024×680 |
| 系统集成 | 托盘、菜单、文件关联（`.m3u8` / 音频文件双击）、开机自启（可选） |
| 单实例 | 第二次启动只唤醒已有窗口 |
| 更新 | Tauri updater，签名校验，提示而非静默 |

### 30.3 浏览器（自托管）

```bash
mt-server --bind 0.0.0.0:8080 --data /config --music /music
```

| 项 | 做法 |
|---|---|
| 鉴权 | 首次启动生成管理员密码并打印到日志；登录后发 HttpOnly Cookie（`SameSite=Lax`） |
| 传输安全 | **不自带 TLS**，对外必须放在 Caddy / Nginx 后面；文档给反代示例 |
| 监听默认 | 不写 `--bind` 时只监听 `127.0.0.1`，防止误暴露 |
| CSRF | 写操作校验 `Origin`；Cookie 用 `SameSite=Lax`；关键操作要求重新输入密码 |
| 会话 | 7 天滚动过期；可在设置里踢掉所有会话 |

### 30.4 容器

**镜像**

```dockerfile
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=builder /app/mt-server /usr/local/bin/mt-server
COPY --from=builder /app/fpcalc   /usr/local/bin/fpcalc
VOLUME ["/config", "/music"]
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/mt-server"]
```

- **多架构**：`linux/amd64` + `linux/arm64`（群晖/树莓派多为 ARM）。
- **非 root**：默认 UID 65532；需要写宿主目录时用 `--user $(id -u):$(id -g)`。
- **体积**：基础 ~45MB，含 `fpcalc` 约 70MB。

**compose**

```yaml
services:
  music-tagger:
    image: ghcr.io/your-org/music-tagger:0.5
    ports: ["8080:8080"]
    environment:
      TZ: Asia/Shanghai
      MT_DATA: /config
      MT_ADMIN_PASSWORD: ${MT_ADMIN_PASSWORD:?set in .env}
    volumes:
      - ./config:/config          # 数据库、备份、回收区
      - /volume1/music:/music:ro  # 只想看不想改时挂只读
    restart: unless-stopped
    healthcheck:
      test: ["CMD", "/usr/local/bin/mt-server", "healthcheck"]
      interval: 30s
```

**必须说清的六个坑**（都是别人踩过的）：

| 坑 | 现象 | 做法 |
|---|---|---|
| **所有权** | 写完标签，宿主机文件变成 65532 所有 | `--user` 或 compose 的 `user:` 指定宿主 UID/GID |
| **SQLite 位置** | 放 NFS/SMB 上，WAL 损坏 | `/config` 必须是本地卷；数据库绝不跨网络 |
| **inotify 失效** | 桌面版 Docker 的 bind mount 不传事件 | 容器内 `scan_mode` 强制 `poll`（§24.3） |
| **挂载性能** | macOS/Windows 上 IO 慢 3–10 倍 | 文档明说"建议在 NAS 本机跑" |
| **时区** | 定时任务差 8 小时 | 显式 `TZ`；调度器一律用本地时区 |
| **SELinux** | 群晖/Unraid 挂载后无权限 | 挂载加 `:z` 或调整策略 |

**只读模式**：`/music` 挂 `:ro` 时，服务端自动把库设为 `readonly`（§24.4），只做扫描与报告，写入按钮禁用。

### 30.5 CLI 与无人值守

```bash
mt-cli scan --library main --wait
mt-cli match --library main --level l1 --yes
mt-cli report --format json --out /config/reports/$(date +%F).json
```

| 约定 | 说明 |
|---|---|
| `--yes` | 必须有它才允许 L1 以上自动写入；没有则只出建议（对应 §19 的 L0） |
| 退出码 | 0 成功；1 有失败项；2 配置错误；3 库离线 |
| 输出 | stdout 只出机器可读内容（JSON），日志走 stderr |
| 锁 | 同一 `/config` 同时只允许一个写者（文件锁 + DB 事务） |
| 报告 | 每次运行落一份 JSON + Markdown，容器里挂出来即可查看 |

**容器里没有"人工确认"**：因此 §19 的抽检在 CLI 下变成"抽样写进报告"，由人下次看页面时处理；
错误预算跌破阈值时，CLI **自动降回 L0** 并在退出码里体现（1），适合接告警。

### 30.6 安全边界

| 面 | 措施 |
|---|---|
| 网络暴露 | 默认只绑 `127.0.0.1`；对外需要显式 `--bind` + 设置密码 |
| 路径 | 所有写操作限定在已注册库根内（§9.3 五项校验） |
| 容器逃逸 | 不挂 `docker.sock`、不 `--privileged`、只读根文件系统（`read_only: true` + tmpfs /tmp） |
| 凭据 | 插件凭据在 `/config` 内加密（密钥派生自管理员密码） |
| 日志 | 不含文件内容与凭据；路径可脱敏 |
| 上传 | v1 不做音频上传，只操作已挂载的目录 |

### 30.7 离线与代理

- 所有出网请求可走 `HTTP_PROXY` / `HTTPS_PROXY`。
- 完全离线时：使用 `http_cache` 与本地 `.mt.json` 源，匹配降级为"仅本地"。
- 容器可配 `MT_OFFLINE=1` 强制离线，避免在无外网环境里反复超时。

### 30.8 升级与数据迁移

- 镜像 tag 用 `major.minor`，`latest` 只指向稳定版；升级前自动备份 `/config/db`（§15）。
- DB 迁移在启动时执行，失败则**拒绝启动**并保留旧库（宁可停服，不可半迁移）。
- 桌面版与容器版共用同一 `user_version`，版本必须匹配；容器版启动时检查并提示。
