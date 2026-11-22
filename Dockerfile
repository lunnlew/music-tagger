# syntax=docker/dockerfile:1.7

# ---------- 前端 ----------
FROM node:22-alpine AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# ---------- 后端 ----------
FROM rust:1.96-slim AS rust
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
# Docker COPY 会保留宿主文件的 mtime，而 cargo 以 mtime 判断是否需要重编。
# 宿主源码比缓存里的产物旧时，cargo 会误判为「无变化」→ 镜像里是旧二进制。
# 这里统一 touch 一遍，强制按内容重编。
RUN find crates -name '*.rs' -o -name 'Cargo.toml' | xargs touch
# cargo 注册表与 target 都用 BuildKit cache，改代码不再重新下载/全量编译依赖
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/target \
    cargo build --release -p mt-server && cp target/release/mt-server /app/mt-server-bin

# ---------- 运行时 ----------
# 运行时用 debian-slim：需要 fpcalc（libchromaprint-tools）来算标准 Chromaprint 指纹。
# distroless 装不了它，而自己实现一套私有指纹无法与 AcoustID 生态互通。
FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends libchromaprint-tools ca-certificates \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=rust /app/mt-server-bin /usr/local/bin/mt-server
COPY --from=web /web/dist /app/web/dist
VOLUME ["/data", "/music"]
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/mt-server"]
CMD ["--bind", "0.0.0.0:8080", "--data", "/data", "--music", "/music", "--dist", "/app/web/dist"]