# Prometheus, Alertmanager and two exporters, unmodified from their official releases.
# One image: they are updated together, and nothing else is in it. Which one runs is the
# command in the Compose file. Sums: sha256sums.txt of each release.
FROM scratch AS amd64
ADD --checksum=sha256:9a73a05033c76ccec9dba2285eabdd897d347186908fa79417356f915fdb9427 \
    https://github.com/prometheus/prometheus/releases/download/v3.17.0/prometheus-3.17.0.linux-amd64.tar.gz /
ADD --checksum=sha256:626bb9ae4486e14044705a6d6a0394f2ad8e3bf40df918f18f15b3d3775aa069 \
    https://github.com/prometheus/alertmanager/releases/download/v0.35.1/alertmanager-0.35.1.linux-amd64.tar.gz /
ADD --checksum=sha256:5c00c5234f1ee45900b25539a5a0ab82146a098c15c16a4ec3bc855b597a6477 \
    https://github.com/prometheus/node_exporter/releases/download/v1.13.1/node_exporter-1.13.1.linux-amd64.tar.gz /
ADD --checksum=sha256:02f316da4e9e409749d6f3b25102d3561cb408023110f3653f6514548926ff0c \
    https://github.com/prometheus-community/postgres_exporter/releases/download/v0.21.1/postgres_exporter-0.21.1.linux-amd64.tar.gz /

FROM scratch AS arm64
ADD --checksum=sha256:149efa3659ecb9b656f49ed1c3f6527e5d069730a0f7f54e072afa8f2377ae04 \
    https://github.com/prometheus/prometheus/releases/download/v3.17.0/prometheus-3.17.0.linux-arm64.tar.gz /
ADD --checksum=sha256:780c75de6941bcb31f2663679d190c9b62a714f5de5fb1e449213b4240e1279c \
    https://github.com/prometheus/alertmanager/releases/download/v0.35.1/alertmanager-0.35.1.linux-arm64.tar.gz /
ADD --checksum=sha256:96d82b3b261803f89815b325601cbbc58f49cd8265617bfde1527211934bdd48 \
    https://github.com/prometheus/node_exporter/releases/download/v1.13.1/node_exporter-1.13.1.linux-arm64.tar.gz /
ADD --checksum=sha256:a52fb28b0ae9975b75fb7eb55458941a5960ff05b16d9375816f9c7266c89828 \
    https://github.com/prometheus-community/postgres_exporter/releases/download/v0.21.1/postgres_exporter-0.21.1.linux-arm64.tar.gz /

ARG TARGETARCH
FROM ${TARGETARCH} AS releases

FROM debian:trixie-slim AS unpacked
COPY --from=releases / /releases/
RUN set -eu; cd /releases; mkdir -p /out/bin /out/licenses; \
    for archive in *.tar.gz; do tar -xzf "$archive" --no-same-owner; done; \
    for program in prometheus promtool alertmanager amtool node_exporter postgres_exporter; do \
      install -m 755 */"$program" /out/bin/; done; \
    for folder in */; do name="${folder%%-*}"; mkdir "/out/licenses/$name"; \
      cp "$folder/LICENSE" "$folder/NOTICE" "/out/licenses/$name/"; done

# The authorities: without them no alarm reaches anybody over TLS. From the image that the
# one for backups is built with, so that the build needs no apt.
FROM docker.io/library/python:3.13-trixie AS authorities

FROM debian:trixie-slim
COPY --from=authorities /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=unpacked /out/bin/ /usr/local/bin/
COPY --from=unpacked /out/licenses/ /usr/share/licenses/
# Volumes take over who owns them.
RUN mkdir /prometheus /alertmanager && chown 65534:65534 /prometheus /alertmanager
USER 65534:65534
