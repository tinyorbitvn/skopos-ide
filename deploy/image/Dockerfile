# The web edition's image (web spec 5.17): the server, the web UI's files and the state folder
# on distroless, run as user 65532 like deploy/charts/skopos-web. Build it from the repository
# root: `make web-image` (this machine's platform, loaded as skopos-web:dev) or the release's
# `web` job (linux/amd64 and linux/arm64, pushed). The builders run on the build machine's
# platform and cross-compile the server when the target's architecture differs, so no emulation
# is needed. The builders' Debian release is the final stage's, so the binary's glibc is there.
# The context is the repository filtered by Dockerfile.dockerignore beside this file.
# scripts/web-image.test.mjs checks the pins, the stages and the context.

FROM --platform=$BUILDPLATFORM node:22-trixie-slim AS ui
ENV COREPACK_ENABLE_DOWNLOAD_PROMPT=0
WORKDIR /src
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
COPY ui/package.json ui/package.json
COPY e2e/package.json e2e/package.json
RUN corepack enable && pnpm install --frozen-lockfile
COPY ui/index.html ui/tsconfig.json ui/vite.config.ts ui/
COPY ui/src ui/src
RUN pnpm -C ui build:web

FROM --platform=$BUILDPLATFORM rust:1.99.1-trixie AS server
ARG TARGETARCH
ARG BUILDARCH
# A cross build needs the target's C compiler and libc (ring and the bundled C libraries).
RUN if [ "$TARGETARCH" != "$BUILDARCH" ]; then \
      case "$TARGETARCH" in \
        amd64) packages="gcc-x86-64-linux-gnu libc6-dev-amd64-cross" ;; \
        arm64) packages="gcc-aarch64-linux-gnu libc6-dev-arm64-cross" ;; \
        *) echo "no cross toolchain for $TARGETARCH" >&2; exit 1 ;; \
      esac; \
      apt-get update && apt-get install -y --no-install-recommends $packages; \
    fi
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) triple=x86_64-unknown-linux-gnu; gnu=x86_64-linux-gnu ;; \
      arm64) triple=aarch64-unknown-linux-gnu; gnu=aarch64-linux-gnu ;; \
      *) echo "unsupported architecture $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    if [ "$TARGETARCH" != "$BUILDARCH" ]; then rustup target add "$triple"; \
      upper="$(echo "$triple" | tr 'a-z-' 'A-Z_')"; \
      lower="$(echo "$triple" | tr '-' '_')"; \
      export "CARGO_TARGET_${upper}_LINKER=${gnu}-gcc" "CC_${lower}=${gnu}-gcc" "AR_${lower}=${gnu}-ar"; \
    fi; \
    cargo build -p skopos-server --release --locked --target "$triple"; \
    mkdir -p /out/state; \
    cp "target/$triple/release/skopos-server" /out/skopos-server

# gcr.io/distroless/cc-debian13:nonroot, pinned by digest (docker buildx imagetools inspect)
FROM gcr.io/distroless/cc-debian13@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
LABEL org.opencontainers.image.source="https://github.com/tinyorbitvn/skopos-ide"
COPY --from=server /out/skopos-server /usr/local/bin/skopos-server
COPY --from=ui /src/ui/dist-web /usr/share/skopos/ui
COPY --from=server --chown=65532:65532 /out/state /var/lib/skopos
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/skopos-server"]
