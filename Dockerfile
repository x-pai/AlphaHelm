# AlphaHelm 服务端镜像（S 端 + 网页），同时带 C 端程序 alphahelm-agent（交易机在同一内网、用容器托管 C 端时使用）。
# 构建：docker build -t alphahelm-server:latest .
#   需要代理时：--build-arg HTTPS_PROXY=http://host.docker.internal:7897 --build-arg HTTP_PROXY=...
# 数据库迁移已编译进二进制，启动时自动执行。

# ---------- 1. 前端 ----------
FROM node:24-slim AS web
ARG HTTPS_PROXY
ARG HTTP_PROXY
ARG NPM_REGISTRY=https://registry.npmjs.org
WORKDIR /web
RUN npm config set registry "$NPM_REGISTRY" && npm i -g pnpm@11.21.0
COPY web/package.json web/pnpm-lock.yaml web/pnpm-workspace.yaml ./
RUN pnpm config set registry "$NPM_REGISTRY" && pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm build

# ---------- 2. 服务端 ----------
FROM rust:1.95-slim-bookworm AS build
ARG HTTPS_PROXY
ARG HTTP_PROXY
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY migrations migrations
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p alphahelm-server -p alphahelm-agent \
 && cp target/release/alphahelm-server /alphahelm-server && cp target/release/alphahelm-agent /alphahelm-agent

# ---------- 3. 运行 ----------
FROM debian:bookworm-slim
# 访问 HTTPS（扶摇、钉钉、模型）用的是编译进去的根证书，不需要额外装包
RUN useradd --system --uid 10001 --home /app alphahelm
WORKDIR /app
COPY --from=build /alphahelm-server /usr/local/bin/alphahelm-server
COPY --from=build /alphahelm-agent /usr/local/bin/alphahelm-agent
COPY --from=web /web/dist /app/web/dist
ENV ALPHAHELM_BIND=0.0.0.0:8080 \
    ALPHAHELM_WEB_DIR=/app/web/dist \
    RUST_LOG=info,sqlx=warn \
    TZ=Asia/Shanghai
USER alphahelm
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=6s --start-period=20s --retries=3 CMD ["alphahelm-server", "health"]
CMD ["alphahelm-server"]
