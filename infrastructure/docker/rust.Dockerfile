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

FROM docker.io/library/debian:trixie-slim AS base
RUN apt-get update \
    && apt-get install -yq --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -s /usr/sbin/nologin -M resellermail
# The usage worker writes to volumes here, which take over the owner.
RUN install -d -o resellermail /var/lib/resellermail/webmail /var/lib/resellermail/proxy \
    /var/lib/resellermail/domains

# In which country an address is: "DB-IP Country Lite" (CC BY 4.0, https://db-ip.com). One fixed
# version, so that a build today and one in a year are the same, and nobody can change it on the
# way. Updating: docs/10-docker-deployment.md#updating-the-list-of-countries
FROM base AS countries
ARG COUNTRIES_COMMIT=3d58ec6a6d9ce765dc7bb017f8e5d655232f4c3a
ARG COUNTRIES_DATE=2026-12-01
ARG COUNTRIES_IPV4_SHA256=939069c666b51088e3dcc5d5859cf553bd3066d6ef425c1fa36b96abb14eaa62
ARG COUNTRIES_IPV6_SHA256=d8cfa8331d5588487c085b17eeb589bbccecbd6b58db1c96e19cec560561f4d7
WORKDIR /countries
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then export CURL_CA_BUNDLE=/run/secrets/ca; fi; \
    from="https://raw.githubusercontent.com/sapics/ip-location-db/$COUNTRIES_COMMIT/dbip-country"; \
    for kind in ipv4 ipv6; do \
        curl -fsS --retry 3 -m 300 -o "$kind.csv" "$from/dbip-country-$kind.csv"; \
    done; \
    printf '%s  %s\n' "$COUNTRIES_IPV4_SHA256" ipv4.csv "$COUNTRIES_IPV6_SHA256" ipv6.csv | sha256sum -c; \
    { echo "date $COUNTRIES_DATE"; for kind in ipv4 ipv6; do echo "$kind $(wc -l <"$kind.csv")"; done; } >about; \
    chmod 444 about ipv4.csv ipv6.csv

FROM base
COPY --from=countries /countries /usr/local/share/resellermail/countries
COPY --from=builder /out/ /usr/local/bin/
USER resellermail
EXPOSE 8000
HEALTHCHECK --interval=5s --timeout=5s --start-period=10s --retries=6 \
    CMD curl -fsS http://127.0.0.1:8000/health/ready || exit 1
CMD ["resellermail-api"]
