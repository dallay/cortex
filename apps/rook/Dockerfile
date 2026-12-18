# =============================================================================
# Runtime image - expects pre-built rook binary in the same directory
# Uses TARGETARCH to select the correct binary (amd64 or arm64)
# =============================================================================
FROM debian:bookworm-slim@sha256:734a72b3d6142a71993b4bc580ca01d8ca687f77a2c422d96a961d3376b179bc

LABEL maintainer="Yuniel Acosta <info@yunielacosta.com>"
LABEL org.opencontainers.image.source="https://github.com/dallay/cortex"
LABEL org.opencontainers.image.description="AI proxy/router for LLM requests with fallback, caching, and audit logging"

# Install runtime dependencies and create the non-root user in a single layer.
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && apt-get clean \
    && useradd -m -u 1000 rook

WORKDIR /app

# Copy pre-built binary based on target architecture
# docker-context/amd64/rook-amd64 or docker-context/arm64/rook-arm64
ARG TARGETARCH
RUN echo "Target architecture: ${TARGETARCH}"
COPY rook-${TARGETARCH} /usr/local/bin/rook

# Create config and data directories with proper permissions and ensure binary is executable
RUN mkdir -p /app/config /app/data \
    && chown -R rook:rook /app \
    && chmod +x /usr/local/bin/rook

USER rook

EXPOSE 3773

ENV RUST_LOG=info
ENV ROOK_CONFIG=/app/config/rook.toml

ENTRYPOINT ["/usr/local/bin/rook"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS -H 'Host: localhost' http://127.0.0.1:3773/health || exit 1
