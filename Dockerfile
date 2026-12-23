# RDT (Rust Deployment Toolkit) - Web UI Server
# Multi-stage build for minimal production image

# Build stage
FROM rust:1.100.1-bookworm@sha256:e8e9a26557403bec5a37ba8b0c3f57ec0992f984ade7dee820071ab418a86b85 AS builder

WORKDIR /build

# Copy manifests first for better layer caching
COPY Cargo.toml Cargo.lock ./
COPY crates/rdt-core/Cargo.toml crates/rdt-core/
COPY crates/rdt-agent/Cargo.toml crates/rdt-agent/
COPY crates/rdt-cli/Cargo.toml crates/rdt-cli/
COPY crates/rdt-share/Cargo.toml crates/rdt-share/
COPY crates/rdt-ui/Cargo.toml crates/rdt-ui/

# Copy source code
COPY crates/ crates/
# The server embeds the error explanations of the engine.
COPY powershell/engine/Rdt/ErrorCodes.json powershell/engine/Rdt/

# Build release binary
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --locked --release --bin rdt && cp /build/target/release/rdt /usr/local/bin/rdt-built

# Runtime stage
FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

LABEL org.opencontainers.image.source="https://github.com/arumes31/rdt"

# Install runtime dependencies
RUN apt-get update \
    && apt-get install -y --no-install-recommends --only-upgrade \
        libc6 libc-bin passwd login.defs libzstd1 \
    && dpkg --compare-versions "$(dpkg-query -W -f='${Version}' libc6)" ge '2.41-12+deb13u6' \
    && dpkg --compare-versions "$(dpkg-query -W -f='${Version}' libc-bin)" ge '2.41-12+deb13u6' \
    && dpkg --compare-versions "$(dpkg-query -W -f='${Version}' passwd)" ge '1:4.17.5-0+deb13u1' \
    && dpkg --compare-versions "$(dpkg-query -W -f='${Version}' login.defs)" ge '1:4.17.5-0+deb13u1' \
    && dpkg --compare-versions "$(dpkg-query -W -f='${Version}' libzstd1)" ge '1.5.7+dfsg-1+deb13u1' \
    && apt-get install -y --no-install-recommends \
    ca-certificates 7zip innoextract tzdata wimtools \
    && rm -rf /var/lib/apt/lists/*

# Copy binary from build stage
COPY --from=builder /usr/local/bin/rdt-built /usr/local/bin/rdt

# Copy the PowerShell engine (the web UI assets are embedded in the binary)
COPY LICENSE /opt/rdt/LICENSE
COPY powershell/ /opt/rdt/powershell/

# Create non-root user
RUN groupadd -g 1001 rdt && useradd -u 1001 -g rdt -m -d /home/rdt rdt && \
    mkdir -p /data /var/lib/rdt && \
    chown -R rdt:rdt /data /var/lib/rdt

USER rdt

# Environment variables
# RDT_TOKEN is required: the server refuses a non-loopback bind without it.
ENV RDT_BIND=0.0.0.0:8080

# Expose web UI port
EXPOSE 8080

# Health check
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/8080' || exit 1

# Set working directory
WORKDIR /data

# Run the web server
ENTRYPOINT ["/usr/local/bin/rdt"]
CMD ["serve", "/data"]
