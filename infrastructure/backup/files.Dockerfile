# Settings, certificates and the data of the webmail, encrypted to a public key. Needs
# curl for the storage, which the image of the platform has, and age.
ARG BUILD_IMAGE=docker.io/library/python:3.13-trixie
ARG BASE_IMAGE=resellermail/platform:dev

FROM ${BUILD_IMAGE} AS builder
ARG AGE_VERSION=1.3.2
ARG AGE_AMD64=cbe24006683f8eb669266162894b9a522a1af52f2665fbc63a4bb032ed26ac10
ARG AGE_ARM64=6b8dc4333c53a5a57c9e5834e3a48f92605d7154014cd07269ff3327db5d37f4
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then export CURL_CA_BUNDLE=/run/secrets/ca; fi; \
    arch="$(dpkg --print-architecture)"; \
    case "$arch" in amd64) sum="$AGE_AMD64" ;; arm64) sum="$AGE_ARM64" ;; *) exit 1 ;; esac; \
    curl -fsSLo /age.tgz "https://github.com/FiloSottile/age/releases/download/v${AGE_VERSION}/age-v${AGE_VERSION}-linux-${arch}.tar.gz"; \
    echo "$sum  /age.tgz" | sha256sum -c --quiet; \
    mkdir -p /out/usr/local/bin /out/usr/share/doc/age; \
    tar -xzf /age.tgz --strip-components=1 -C /out/usr/local/bin age/age age/age-keygen; \
    tar -xzf /age.tgz --strip-components=1 -C /out/usr/share/doc/age age/LICENSE

FROM ${BASE_IMAGE}
COPY --from=builder /out/ /
COPY scripts/files.sh scripts/schedule.sh /usr/local/bin/
USER root
RUN install -d -m 0700 /var/lib/backup-files && install -d -m 0777 /unsent
HEALTHCHECK NONE
ENTRYPOINT ["files.sh"]
CMD ["loop"]
