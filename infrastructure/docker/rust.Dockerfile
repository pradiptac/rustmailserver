# One image with every Rust binary; the Compose service picks its command.
FROM docker.io/library/rust:1.97-slim-trixie AS builder
WORKDIR /src
# The toolchain is fixed by the image tag; rust-toolchain.toml is not copied,
# otherwise rustup would download it a second time.
COPY Cargo.toml Cargo.lock clippy.toml ./
COPY apps apps
COPY crates crates
COPY migrations migrations
# Checked query metadata: the build needs no database.
COPY .sqlx .sqlx
ENV SQLX_OFFLINE=true
# One cache for each checkout. Cargo goes by the time of a file, so in a shared one it could
# take what another branch built for the newer build of this one.
ARG CHECKOUT=default
RUN --mount=type=secret,id=ca \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=resellermail-target-${CHECKOUT},target=/src/target \
    set -eu; \
    if [ -s /run/secrets/ca ]; then export CARGO_HTTP_CAINFO=/run/secrets/ca; fi; \
    cargo build --locked --release --bins; \
    mkdir /out; \
    for app in apps/*; do cp "target/release/resellermail-$(basename "$app")" /out/; done

FROM docker.io/library/debian:trixie-slim
RUN apt-get update \
    && apt-get install -yq --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -s /usr/sbin/nologin -M resellermail
# The usage worker writes to volumes here, which take over the owner.
RUN install -d -o resellermail /var/lib/resellermail/webmail /var/lib/resellermail/proxy \
    /var/lib/resellermail/domains
COPY --from=builder /out/ /usr/local/bin/
USER resellermail
EXPOSE 8000
HEALTHCHECK --interval=5s --timeout=5s --start-period=10s --retries=6 \
    CMD curl -fsS http://127.0.0.1:8000/health/ready || exit 1
CMD ["resellermail-api"]
