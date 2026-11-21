# syntax=docker/dockerfile:1.7

# ---------- 前端 ----------
FROM node:22-alpine AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# ---------- 后端 ----------
FROM rust:1.96-slim AS rust
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
RUN cargo build --release -p mt-server

# ---------- 运行时 ----------
FROM gcr.io/distroless/cc-debian12:nonroot
WORKDIR /app
COPY --from=rust /app/target/release/mt-server /usr/local/bin/mt-server
COPY --from=web /web/dist /app/web/dist
VOLUME ["/data", "/music"]
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/mt-server"]
CMD ["--bind", "0.0.0.0:8080", "--data", "/data", "--music", "/music", "--dist", "/app/web/dist"]
