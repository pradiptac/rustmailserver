#!/bin/bash
# Runs once, when the PostgreSQL volume is empty. Creates two databases whose
# roles cannot connect to each other's database.
set -euo pipefail

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname postgres \
  -v owner_password="$PLATFORM_OWNER_PASSWORD" \
  -v app_password="$PLATFORM_APP_PASSWORD" \
  -v stalwart_password="$STALWART_DB_PASSWORD" <<'SQL'
CREATE ROLE platform_owner LOGIN PASSWORD :'owner_password';
CREATE ROLE platform_app LOGIN PASSWORD :'app_password';
CREATE ROLE stalwart_node01 LOGIN PASSWORD :'stalwart_password';

CREATE DATABASE resellermail_platform OWNER platform_owner;
CREATE DATABASE stalwart_mail_node01 OWNER stalwart_node01;

REVOKE ALL ON DATABASE resellermail_platform, stalwart_mail_node01, postgres FROM PUBLIC;
GRANT CONNECT ON DATABASE resellermail_platform TO platform_app;
SQL
