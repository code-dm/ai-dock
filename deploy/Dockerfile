# 在仓库根目录构建；由 docker-compose.yml 使用，一般不需要手动运行。
#
# 国内服务器下载依赖很慢时，可以在 .env 里设置 CARGO_MIRROR 和 NPM_REGISTRY。

FROM rust:1-slim-bookworm AS build-server
ARG CARGO_MIRROR=""
WORKDIR /src
COPY . .
RUN if [ -n "$CARGO_MIRROR" ]; then \
      printf '[source.crates-io]\nreplace-with = "mirror"\n[source.mirror]\nregistry = "%s"\n' "$CARGO_MIRROR" \
        > "$CARGO_HOME/config.toml"; \
    fi
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked -p aidock-server \
    && cp target/release/aidock-server /aidock-server

FROM node:22-slim AS build-admin
ARG NPM_REGISTRY=https://registry.npmjs.org
ENV npm_config_registry=$NPM_REGISTRY
WORKDIR /src
RUN npm install -g pnpm@10.34.10
COPY apps/admin .
RUN pnpm install --frozen-lockfile && pnpm build

FROM debian:bookworm-slim AS server
RUN useradd --system --no-create-home aidock
COPY --from=build-server /aidock-server /usr/local/bin/aidock-server
USER aidock
ENV AIDOCK_LISTEN=0.0.0.0:8080 AIDOCK_CATALOG_DIR=/catalog
EXPOSE 8080
ENTRYPOINT ["aidock-server"]

FROM nginx:1.28-alpine AS web
COPY deploy/nginx/aidock.conf.template /etc/nginx/templates/default.conf.template
COPY --from=build-admin /src/dist /usr/share/nginx/html
