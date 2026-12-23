ARG HEADLESS_IMAGE=obsidian-mcp-headless:local
FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock config.example.yaml ./
COPY apps ./apps
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo test --workspace --locked --release && \
    cargo build --locked --release -p obsidian-reader-mcp && \
    cp target/release/obsidian-reader-mcp /obsidian-reader-mcp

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
    cargo build --locked --release -p obsidian-writer-mcp && \
    cp target/release/obsidian-writer-mcp /obsidian-writer-mcp

FROM ${HEADLESS_IMAGE} AS writer
COPY --from=writer-build /obsidian-writer-mcp /usr/local/bin/obsidian-writer-mcp
COPY tools/headless/author.mjs tools/headless/bootstrap.mjs /opt/
ENTRYPOINT ["obsidian-writer-mcp"]

FROM debian:bookworm-slim
COPY --from=build /obsidian-reader-mcp /usr/local/bin/obsidian-reader-mcp
USER 65532:65532
ENTRYPOINT ["obsidian-reader-mcp"]
