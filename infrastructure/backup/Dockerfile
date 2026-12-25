# PostgreSQL 18 with pgBackRest, built from the pinned upstream source: Debian's
# version is too old for PostgreSQL 18. The same image runs the databases, the backup
# containers and the test restores, so all use the same programs.
#
# Behind a TLS-intercepting proxy, pass the CA as a build secret:
#   docker build --secret id=ca,src=/path/to/ca-bundle.crt ...

ARG POSTGRES_IMAGE=docker.io/library/postgres:18
# Same Debian release as POSTGRES_IMAGE, and already holds the compiler and all
# development packages but lz4, so the build needs no apt.
ARG BUILD_IMAGE=docker.io/library/python:3.13-trixie

FROM ${BUILD_IMAGE} AS builder
ARG PGBACKREST_VERSION=2.60.2
ARG PGBACKREST_COMMIT=82d723fd00c246b7339e1d51285785d907a404cc
ARG LZ4_VERSION=1.10.0
ARG LZ4_COMMIT=ebb370ca83af193212df4dcbadcc5d87bc0de2f0
COPY build-requirements.txt /
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then export GIT_SSL_CAINFO=/run/secrets/ca PIP_CERT=/run/secrets/ca; fi; \
    pip install --quiet --no-cache-dir --root-user-action=ignore --require-hashes -r /build-requirements.txt; \
    fetch() { \
      git clone --quiet --depth 1 --branch "$2" "https://github.com/$1" "$4" 2>&1 | grep -v detached || true; \
      actual="$(git -C "$4" rev-parse HEAD)"; \
      if [ "$actual" != "$3" ]; then echo "Commit mismatch: $1 $2 is $actual, expected $3" >&2; exit 1; fi; \
    }; \
    fetch lz4/lz4 "v${LZ4_VERSION}" "${LZ4_COMMIT}" /src/lz4; \
    fetch pgbackrest/pgbackrest "release/${PGBACKREST_VERSION}" "${PGBACKREST_COMMIT}" /src/pgbackrest
# Linked dynamically, so that the security updates of the runtime image apply.
RUN make -s -C /src/lz4/lib install PREFIX=/usr BUILD_STATIC=no \
    && meson setup /build /src/pgbackrest --buildtype=release \
         -Dlibssh2=disabled -Dlibsystemd=disabled -Dlibzstd=enabled \
    && ninja -C /build src/pgbackrest \
    && install -D -s -m 0755 /build/src/pgbackrest /out/usr/local/bin/pgbackrest \
    && install -D -m 0644 /src/pgbackrest/LICENSE /out/usr/share/doc/pgbackrest/LICENSE \
    && install -D -m 0644 /etc/ssl/certs/ca-certificates.crt /out/etc/ssl/certs/ca-certificates.crt

FROM ${POSTGRES_IMAGE}
ARG PGBACKREST_VERSION=2.60.2
COPY --from=builder /out/ /
# Fails the build if a library of the builder is missing here.
RUN pgbackrest version | grep -qxF "pgBackRest ${PGBACKREST_VERSION}" \
    && install -d -m 0750 -o postgres -g postgres \
       /etc/pgbackrest /etc/pgbackrest/conf.d /etc/pgbackrest-link /var/lib/pgbackrest /run/pgbackrest /scratch \
    && install -d -m 0777 /unsent \
    && install -d -m 0755 -o postgres -g postgres /gone
COPY pgbackrest.conf database.conf /etc/pgbackrest/
COPY scripts/ /usr/local/bin/
ENTRYPOINT ["database.sh"]
CMD ["postgres"]
