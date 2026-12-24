-- Role of the PostgreSQL exporter. It sees statistics and settings, and no table of the
-- platform or of a mail server. Can be repeated. Only psql understands it:
--   METRICS_PASSWORD=... psql -U postgres -f monitoring.sql
\set ON_ERROR_STOP on
\getenv password METRICS_PASSWORD
SELECT 'CREATE ROLE metrics LOGIN CONNECTION LIMIT 5'
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'metrics') \gexec
-- Otherwise the password would stand in the log of the server.
SET log_statement = 'none';
SET log_min_error_statement = 'panic';
ALTER ROLE metrics PASSWORD :'password';
GRANT pg_monitor TO metrics;
GRANT CONNECT ON DATABASE postgres TO metrics;
