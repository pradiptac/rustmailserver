# syntax=docker/dockerfile:1
#
# Stalwart Community, built from unmodified upstream source WITHOUT the
# `enterprise` Cargo feature, so no code under LicenseRef-SEL is compiled in.
# Upstream's own image enables that feature. See docs/08-stalwart-integration.md.
#
# Behind a TLS-intercepting proxy, pass the CA as a build secret:
#   docker build --secret id=ca,src=/path/to/ca-bundle.crt ...

# Stalwart 1.3.2 depends on crates that need Rust 1.98. The platform's own
# toolchain is independent of this one.
ARG RUST_IMAGE=docker.io/library/rust:1.98-trixie
ARG RUNTIME_IMAGE=docker.io/library/debian:trixie-slim

FROM ${RUST_IMAGE} AS builder
ARG STALWART_VERSION=v1.3.2
ARG STALWART_COMMIT=afc56f6ed00d7cf58a03fff6d44afeff26f24ce4
ARG STALWART_FEATURES="postgres rocks s3 redis exchange"
# Upstream release settings. Override for faster development builds.
ARG CARGO_PROFILE_RELEASE_LTO=true
ARG CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1
ENV CARGO_PROFILE_RELEASE_LTO=${CARGO_PROFILE_RELEASE_LTO} \
    CARGO_PROFILE_RELEASE_CODEGEN_UNITS=${CARGO_PROFILE_RELEASE_CODEGEN_UNITS} \
    CARGO_NET_GIT_FETCH_WITH_CLI=true \
    CARGO_HTTP_MULTIPLEXING=false \
    CARGO_NET_RETRY=10

RUN apt-get update \
    && apt-get install -yq --no-install-recommends clang libclang-dev cmake \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then export GIT_SSL_CAINFO=/run/secrets/ca; fi; \
    git clone --quiet --depth 1 --branch "${STALWART_VERSION}" https://github.com/stalwartlabs/stalwart .; \
    actual="$(git rev-parse HEAD)"; \
    if [ "${actual}" != "${STALWART_COMMIT}" ]; then \
      echo "Commit mismatch: ${STALWART_VERSION} is ${actual}, expected ${STALWART_COMMIT}" >&2; exit 1; \
    fi

# Downloads and compiled crates live in cache mounts, so an interrupted build
# continues where it stopped. The grep fails the build if anything in the
# dependency graph switches the enterprise feature on.
RUN --mount=type=secret,id=ca \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,id=stalwart-target,target=/src/target \
    set -eu; \
    if [ -s /run/secrets/ca ]; then \
      export GIT_SSL_CAINFO=/run/secrets/ca CARGO_HTTP_CAINFO=/run/secrets/ca; \
    fi; \
    cargo fetch --locked --target "$(rustc -vV | sed -n 's/^host: //p')"; \
    cargo tree --locked --offline -p stalwart --no-default-features \
      --features "${STALWART_FEATURES}" -e normal,build,features > /tmp/features.txt; \
    if grep -i 'feature "enterprise"' /tmp/features.txt; then \
      echo "The enterprise feature is enabled; refusing to build." >&2; exit 1; \
    fi; \
    cargo build --locked --offline --release -p stalwart \
      --no-default-features --features "${STALWART_FEATURES}"; \
    install -D -m 0755 target/release/stalwart /out/stalwart

FROM ${RUNTIME_IMAGE}
ARG STALWART_VERSION=v1.3.2
ARG STALWART_COMMIT=afc56f6ed00d7cf58a03fff6d44afeff26f24ce4
LABEL org.opencontainers.image.title="Stalwart Community (AGPL-only build)" \
      org.opencontainers.image.source="https://github.com/stalwartlabs/stalwart" \
      org.opencontainers.image.version="${STALWART_VERSION}" \
      org.opencontainers.image.revision="${STALWART_COMMIT}" \
      org.opencontainers.image.licenses="AGPL-3.0-only"
RUN apt-get update \
    && apt-get install -yq --no-install-recommends ca-certificates curl libcap2-bin \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -r -g 2000 stalwart \
    && useradd -r -u 2000 -g 2000 -s /usr/sbin/nologin -M stalwart \
    && install -d -o stalwart -g stalwart /etc/stalwart /var/lib/stalwart
COPY --from=builder /out/stalwart /usr/local/bin/stalwart
COPY --from=builder /src/LICENSES/AGPL-3.0-only.txt /usr/share/doc/stalwart/AGPL-3.0-only.txt
COPY --from=builder /tmp/features.txt /usr/share/doc/stalwart/build-features.txt
RUN setcap 'cap_net_bind_service=+ep' /usr/local/bin/stalwart
USER stalwart
WORKDIR /var/lib/stalwart
VOLUME ["/etc/stalwart", "/var/lib/stalwart"]
EXPOSE 25 443 465 587 993 995 4190 8080
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s --retries=6 \
    CMD curl -fsSk https://127.0.0.1:443/healthz/live || curl -fsS http://127.0.0.1:8080/healthz/live || exit 1
ENTRYPOINT ["/usr/local/bin/stalwart"]
CMD ["--config", "/etc/stalwart/config.json"]
