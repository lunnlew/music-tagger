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
# cargo 注册表与 target 都用 BuildKit cache，改代码不再重新下载/全量编译依赖
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/target \
    cargo build --release -p mt-server && cp target/release/mt-server /app/mt-server-bin

# ---------- 运行时 ----------
FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app
COPY --from=rust /app/mt-server-bin /usr/local/bin/mt-server
COPY --from=web /web/dist /app/web/dist
VOLUME ["/data", "/music"]
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/mt-server"]
CMD ["--bind", "0.0.0.0:8080", "--data", "/data", "--music", "/music", "--dist", "/app/web/dist"]