# Unbound of Debian: the resolver of our mail servers. Blocklists do not answer the public
# resolvers, and count the questions of each one that they do answer.
FROM docker.io/library/debian:trixie-slim
# Behind a TLS-intercepting proxy, pass its CA as a build secret, as for Stalwart.
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then \
      sed -i 's|http://deb|https://deb|' /etc/apt/sources.list.d/*; \
      set -- -o Acquire::https::CAInfo=/run/secrets/ca -o "Acquire::https::Proxy=${HTTPS_PROXY:-}"; \
    fi; \
    apt-get "$@" update; \
    apt-get "$@" install -yq --no-install-recommends unbound dns-root-data; \
    rm -rf /var/lib/apt/lists/* /etc/unbound/unbound.conf.d; \
    install -d -o unbound /var/lib/unbound; install -d /etc/unbound/local.d
COPY unbound.conf /etc/unbound/unbound.conf
USER unbound
HEALTHCHECK --interval=10s --timeout=5s --start-period=5s --retries=6 \
    CMD ["unbound-control", "-c", "/etc/unbound/unbound.conf", "status"]
CMD ["unbound", "-d", "-c", "/etc/unbound/unbound.conf"]
