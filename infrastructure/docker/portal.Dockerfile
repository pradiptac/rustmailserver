# syntax=docker/dockerfile:1
# One of the portals: APP is admin-portal, reseller-portal or customer-portal.
FROM docker.io/library/node:24-trixie-slim AS builder
WORKDIR /src
ENV NEXT_TELEMETRY_DISABLED=1
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/ca; fi; \
    npm install --global pnpm@10.28.0
COPY frontend/package.json frontend/pnpm-lock.yaml frontend/pnpm-workspace.yaml ./
COPY frontend/packages/portal/package.json packages/portal/
COPY frontend/admin-portal/package.json admin-portal/
COPY frontend/reseller-portal/package.json reseller-portal/
COPY frontend/customer-portal/package.json customer-portal/
RUN --mount=type=secret,id=ca set -eu; \
    if [ -s /run/secrets/ca ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/ca; fi; \
    pnpm install --frozen-lockfile
COPY frontend/ ./
COPY CHANGELOG.md /
ARG APP
RUN pnpm --filter "$APP" build

FROM docker.io/library/node:24-trixie-slim
ENV NODE_ENV=production NEXT_TELEMETRY_DISABLED=1 HOSTNAME=0.0.0.0 PORT=3000
WORKDIR /app
ARG APP
ENV APP=$APP
COPY --from=builder /src/$APP/.next/standalone ./
COPY --from=builder /src/$APP/.next/static ./$APP/.next/static
USER node
EXPOSE 3000
HEALTHCHECK --interval=5s --timeout=5s --start-period=10s --retries=6 \
    CMD node -e "fetch('http://127.0.0.1:3000/healthz').then(r=>process.exit(r.ok?0:1),()=>process.exit(1))"
CMD ["sh", "-c", "exec node \"$APP/server.js\""]
