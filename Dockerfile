ARG HEADLESS_IMAGE=obsidian-mcp-headless:local
FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock config.example.yaml ./
COPY apps ./apps
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo test --workspace --locked --release && \
    cargo build --locked --release -p obsidian-mcp && \
    cp target/release/obsidian-mcp /obsidian-mcp

FROM build AS media-build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --locked --release -p media-service && \
    cp target/release/media-service /media-service

FROM debian:bookworm-slim AS media
COPY --from=media-build /media-service /usr/local/bin/media-service
USER 65532:65532
ENTRYPOINT ["media-service"]

FROM build AS writer-build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --locked --release -p obsidian-writer && \
    cp target/release/obsidian-writer /obsidian-writer

FROM ${HEADLESS_IMAGE} AS writer
COPY --from=writer-build /obsidian-writer /usr/local/bin/obsidian-writer
COPY tools/headless/author.mjs tools/headless/bootstrap.mjs /opt/
ENTRYPOINT ["obsidian-writer"]

FROM debian:bookworm-slim
COPY --from=build /obsidian-mcp /usr/local/bin/obsidian-mcp
USER 65532:65532
ENTRYPOINT ["obsidian-mcp"]
