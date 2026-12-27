# syntax=docker/dockerfile:1
#
# g7-monitor in a single image.
#
#   docker build -t g7-monitor:local .
#   docker run --rm -p 8080:8080 -v g7-data:/var/lib/g7-monitor g7-monitor:local
#
# Stage 1 - build the dashboard with Node.
FROM node:22-slim AS web

WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build


# Stage 2 - build the Rust binaries.
FROM rust:1-slim-bookworm AS builder

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p g7-monitor -p g7-tui


# Stage 3 - minimal runtime image.
FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="g7-monitor" \
      org.opencontainers.image.description="Self-hosted host telemetry server: power, thermals, disks, network and electricity cost" \
      org.opencontainers.image.source="https://github.com/NgDG24/g7-monitor" \
      org.opencontainers.image.licenses="MIT"

# Runtime helpers only: smartctl for disk health, hdparm for spin state,
# curl for the healthcheck, procps for ps/top style reading.
# Versions are left to Debian bookworm so the image always gets the security
# fixes from the base release stream.
# hadolint ignore=DL3008
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        smartmontools \
        hdparm \
        curl \
        procps \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /src/target/release/g7-monitor /usr/local/bin/g7-monitor
COPY --from=builder /src/target/release/g7-tui /usr/local/bin/g7-tui
COPY scripts/g7-stats /usr/local/bin/g7-stats
COPY --from=web /src/web/dist/ /usr/local/share/g7-monitor/web/

RUN chmod 0755 /usr/local/bin/g7-monitor /usr/local/bin/g7-tui /usr/local/bin/g7-stats \
    && mkdir -p /var/lib/g7-monitor /etc/g7-monitor

# 0.0.0.0 inside the container; publish it to a single port with -p, or keep the
# traffic on the host network and restrict it with a firewall / API token.
ENV G7_BIND=0.0.0.0:8080 \
    G7_WEB_DIR=/usr/local/share/g7-monitor/web \
    G7_DB_PATH=/var/lib/g7-monitor/metrics.db \
    G7_CONFIG=/etc/g7-monitor/config.toml

VOLUME ["/var/lib/g7-monitor"]

WORKDIR /var/lib/g7-monitor
EXPOSE 8080

# If you change G7_BIND to another port, override the healthcheck port too.
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD curl -fsS -o /dev/null http://127.0.0.1:8080/api/stats || exit 1

ENTRYPOINT ["/usr/local/bin/g7-monitor"]
CMD []
