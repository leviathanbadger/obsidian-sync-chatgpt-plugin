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

FROM debian:bookworm-slim
COPY --from=build /obsidian-mcp /usr/local/bin/obsidian-mcp
USER 65532:65532
ENTRYPOINT ["obsidian-mcp"]
