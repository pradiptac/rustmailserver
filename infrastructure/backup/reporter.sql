-- The role with which the backup containers report to the platform. It can call one
-- function and read nothing. Run as superuser in the database of the platform, and
-- again whenever the password changes.
\set ON_ERROR_STOP on
\getenv password BACKUP_REPORT_PASSWORD
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'backup_reporter') THEN
        CREATE ROLE backup_reporter;
    END IF;
END
$$;
ALTER ROLE backup_reporter LOGIN CONNECTION LIMIT 10;
ALTER ROLE backup_reporter SET statement_timeout = '10s';
GRANT CONNECT ON DATABASE resellermail_platform TO backup_reporter;
GRANT USAGE ON SCHEMA infrastructure TO backup_reporter;
GRANT EXECUTE ON FUNCTION infrastructure.report_backup TO backup_reporter;
\if :{?password}
ALTER ROLE backup_reporter PASSWORD :'password';
\endif
