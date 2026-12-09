# syntax=docker/dockerfile:1
# SolidCraft Server in one container (docs/solidcraft-server.md): `solidcraft-cli serve` with the
# browser app built into the binary, as an unprivileged user, on one port (8443). Designs in
# /data, server state (tokens, sessions, Teams, the audit log, ACME certificates) in /state.
# From the repository root:
#
#   docker build -f packaging/server/Dockerfile -t solidcraft-server .
#   docker run --rm -p 127.0.0.1:8443:8443 -e SOLIDCRAFT_SERVE_TOKEN="$(openssl rand -hex 32)" \
#     -v solidcraft-data:/data -v solidcraft-state:/state solidcraft-server
#
# Plain HTTP for a reverse proxy in front by default; packaging/server/compose.yaml shows the
# standalone shape with TLS from an ACME CA, and compose.proxy.yaml the one behind a proxy.

ARG RUST_VERSION=1.99.1
ARG TRUNK_VERSION=0.21.14

FROM rust:${RUST_VERSION}-slim-bookworm AS build
ARG TRUNK_VERSION
# Parallel jobs for the build (empty: cargo's default, one per CPU).
ARG CARGO_BUILD_JOBS=
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown \
 && curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-$(uname -m)-unknown-linux-gnu.tar.gz" \
    | tar -xz -C /usr/local/bin trunk
WORKDIR /src
COPY . .
# The web app first (Trunk fetches the wasm-bindgen and wasm-opt it needs), then the server with
# it built in: one file serves everything. Its line tables stay (crash reports name file:line), with
# the debug sections compressed so the image stays small.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target-docker \
    cd apps/solidcraft-web && CARGO_TARGET_DIR=/src/target-docker trunk build --release
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target-docker \
    SOLIDCRAFT_WEB_DIST=/src/dist/web CARGO_TARGET_DIR=/src/target-docker \
    cargo build --release --locked ${CARGO_BUILD_JOBS:+-j $CARGO_BUILD_JOBS} -p solidcraft-cli --bin solidcraft-cli --features embed-web \
 && install -d /out \
 && objcopy --compress-debug-sections=zlib /src/target-docker/release/solidcraft-cli /out/solidcraft-cli

FROM debian:bookworm-slim
# ca-certificates: the sign-in provider and the ACME CA are reached over HTTPS. git: the optional
# history job (--history-every) on a /data that is a git checkout.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates git \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /nonexistent --shell /usr/sbin/nologin solidcraft \
 && install -d -o 10001 -g 10001 -m 0700 /data /state
COPY --from=build /out/solidcraft-cli /usr/local/bin/solidcraft-cli
COPY LICENSE-MIT LICENSE-APACHE NOTICE THIRD-PARTY-LICENSES.txt /usr/share/doc/solidcraft/
# HOME keeps the app's own folders (recovery, preferences) off the read-only image.
ENV HOME=/tmp SOLIDCRAFT_GPU=cpu
USER 10001:10001
VOLUME ["/data", "/state"]
EXPOSE 8443
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["solidcraft-cli", "serve", "health"]
ENTRYPOINT ["solidcraft-cli", "serve"]
CMD ["--dir", "/data", "--state", "/state", "--listen", "0.0.0.0:8443"]
