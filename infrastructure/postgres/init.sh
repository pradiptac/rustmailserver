#!/bin/bash
# Runs once, when the PostgreSQL volume of the platform is empty. The mail servers
# have a PostgreSQL of their own: mail-node.sql.
set -euo pipefail

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname postgres \
  -v owner_password="$PLATFORM_OWNER_PASSWORD" \
  -v app_password="$PLATFORM_APP_PASSWORD" <<'SQL'
CREATE ROLE platform_owner LOGIN PASSWORD :'owner_password';
CREATE ROLE platform_app LOGIN PASSWORD :'app_password';

CREATE DATABASE resellermail_platform OWNER platform_owner;

REVOKE ALL ON DATABASE resellermail_platform, postgres FROM PUBLIC;
GRANT CONNECT ON DATABASE resellermail_platform TO platform_app;
SQL
