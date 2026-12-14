# syntax=docker/dockerfile:1
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
# Build dependencies first so code changes rebuild fast.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && cargo build --release && rm -rf src
COPY src ./src
COPY migrations ./migrations
COPY templates ./templates
COPY assets ./assets
COPY skill ./skill
RUN touch src/main.rs && cargo build --release

FROM alpine:3.21
LABEL org.opencontainers.image.title="Beacon" \
      org.opencontainers.image.description="Self-hosted social media scheduler for YouTube, Facebook Pages, TikTok and Telegram, with an MCP server for AI agents" \
      org.opencontainers.image.source="https://github.com/waiyanwh/beacon" \
      org.opencontainers.image.licenses="AGPL-3.0-only"
RUN apk add --no-cache ffmpeg ca-certificates tzdata su-exec && adduser -D -u 1000 beacon
COPY --from=build /src/target/release/beacon /usr/local/bin/beacon
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod +x /usr/local/bin/docker-entrypoint.sh
ENV BEACON_DATA=/data BEACON_BIND=0.0.0.0:4010
VOLUME /data
EXPOSE 4010
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s CMD wget -qO- http://127.0.0.1:4010/healthz >/dev/null || exit 1
ENTRYPOINT ["docker-entrypoint.sh"]
CMD ["beacon", "serve"]
