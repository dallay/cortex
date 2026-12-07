FROM rust:1.100.0-slim@sha256:6f14b2b4b278ec0d50aa1d69541c304ce0f95e0f6268487aa9924af1c2e9aebe AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY .cargo/config.toml .cargo/config.toml
COPY apps ./apps
COPY crates ./crates
COPY third_party ./third_party
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    cargo "+$RUST_VERSION" build --locked --release --package muninn --bin muninn \
    && install -m 0555 target/release/muninn /usr/local/bin/muninn

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
LABEL org.opencontainers.image.source="https://github.com/dallay/cortex"
LABEL org.opencontainers.image.description="Muninn persistent graph memory for AI agents"
COPY --from=build /usr/local/bin/muninn /usr/local/bin/muninn
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
USER 7474:7474
ENTRYPOINT ["/usr/local/bin/muninn"]
CMD ["--help"]
