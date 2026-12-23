# syntax=docker/dockerfile:1
#
# Bulwark Webmail (AGPL-3.0), unmodified: the build that the project publishes
# with its release, in the last stage of its own Dockerfile.
#
# Not the official image ghcr.io/bulwarkmail/webmail, because our build
# environment cannot reach the host that serves its layers
# (pkg-containers.githubusercontent.com). The release holds the same build.
#
# Behind a TLS-intercepting proxy, pass the CA as a build secret, as for Stalwart.
# Updating: docs/10-docker-deployment.md#updating-the-webmail

# The base that Bulwark 1.25.1 uses itself.
ARG NODE_IMAGE=docker.io/library/node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33

FROM ${NODE_IMAGE} AS release
ARG BULWARK_VERSION=1.25.1
# From SHA256SUMS of the release.
ARG BULWARK_SHA256=e2a7e63bcd59217154f9c8f9347a07208cb581b00e2975926198ef49e5e16ee0
ARG LICENSE_SHA256=38b9c65329d7156e15598899f3f80ebe373e9645d49afa5633b8f69ba1a56b2f
ARG NOTICE_SHA256=6380351b18bac5a970abe68814f733fc4fe126db99cc59510789cafd3d69c18a
WORKDIR /release
COPY <<'SCRIPT' /download.mjs
import { createHash } from "node:crypto";
import { writeFileSync } from "node:fs";
const [url, sha256, file] = process.argv.slice(2);
const reply = await fetch(url);
if (!reply.ok) throw new Error(`${url}: ${reply.status}`);
const body = Buffer.from(await reply.arrayBuffer());
const actual = createHash("sha256").update(body).digest("hex");
if (actual !== sha256) throw new Error(`${url} has the checksum ${actual}`);
writeFileSync(file, body);
SCRIPT
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/ca; fi; \
    export NODE_USE_ENV_PROXY=1; \
    releases=https://github.com/bulwarkmail/webmail/releases/download; \
    source=https://raw.githubusercontent.com/bulwarkmail/webmail; \
    node /download.mjs "$releases/$BULWARK_VERSION/bulwark-standalone-$BULWARK_VERSION-linux-amd64.tar.gz" \
        "$BULWARK_SHA256" /tmp/release.tar.gz; \
    tar xzf /tmp/release.tar.gz --strip-components=1; \
    node /download.mjs "$source/$BULWARK_VERSION/LICENSE" "$LICENSE_SHA256" LICENSE; \
    node /download.mjs "$source/$BULWARK_VERSION/NOTICE" "$NOTICE_SHA256" NOTICE; \
    test "$(cat VERSION)" = "$BULWARK_VERSION"

FROM ${NODE_IMAGE}
ARG BULWARK_VERSION=1.25.1
LABEL org.opencontainers.image.title="Bulwark Webmail (unmodified release build)" \
      org.opencontainers.image.source="https://github.com/bulwarkmail/webmail" \
      org.opencontainers.image.version="${BULWARK_VERSION}" \
      org.opencontainers.image.licenses="AGPL-3.0-only"
ENV NODE_ENV=production NEXT_TELEMETRY_DISABLED=1 HOSTNAME=0.0.0.0 PORT=3000
WORKDIR /app
RUN rm -rf /usr/local/lib/node_modules/npm /usr/local/bin/npm /usr/local/bin/npx \
    && addgroup -S -g 1001 nodejs && adduser -S -u 1001 -G nodejs nextjs
# Belongs to root: whoever takes over the process cannot change the program.
COPY --from=release /release ./
RUN mkdir -p .next/cache data && chown nextjs:nodejs .next/cache data && chmod 700 data
USER nextjs
EXPOSE 3000
VOLUME /app/data
# Whether the process answers, not whether the mail server does.
HEALTHCHECK --interval=5s --timeout=5s --start-period=20s --retries=6 \
    CMD node -e "fetch('http://127.0.0.1:3000/api/health/live').then(r=>process.exit(r.ok?0:1),()=>process.exit(1))"
CMD ["node", "server.js"]
