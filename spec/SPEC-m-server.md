# SPEC-m-server · 服务端与容器形态

Status: draft · 2026-11-21

## Objective

提供浏览器与容器两种形态：REST + SSE + 静态资源单二进制，默认只绑本机、必须鉴权，写操作受路径白名单保护。

## Scope

- 包含：axum 路由；SSE 推送（100ms 节流）；`rust-embed` 内嵌前端；鉴权（桌面 token / 自托管密码 Cookie）；`healthz`；`--bind` / `--data` / `--music` 参数；只读挂载降级；HTTPS 交给反代。
- 不包含：业务实现；TLS。

## Depends on

m-core…m-sources、m-api。

## Key decisions

| 决策 | 出处 |
|---|---|
| 不写 `--bind` 时只监听 `127.0.0.1` | §30.3 |
| Cookie `SameSite=Lax` + 写操作校验 `Origin`；关键操作重新要密码 | §30.3 |
| 写操作限定已注册库根内（§9.3 五项校验的服务端版本） | §30.6 |
| `/music` 挂 `:ro` → 库自动 `readonly`，只扫描与出报告 | §30.4 |
| 桌面与容器共用同一二进制 | §30.1 |

## Acceptance

- **鉴权**：未认证请求对写接口一律 401；CSRF 用例（伪造跨站 POST）被拒。
- **单机**：默认绑定 127.0.0.1，无外网暴露路径。
- **容器**：distroless 镜像可运行；`healthcheck` 通过；非 root 可写 `/config`；只读挂载自动降级且 UI 写入按钮禁用。
- **SSE**：5 万首任务期间事件 ≤10 次/秒；断线自动重连不重复消费。
- **内嵌资源**：`web/dist` 产物更新后，单二进制开箱即用（无外部静态目录）。

## Designs

无（承载所有屏，界面归 m-web）。