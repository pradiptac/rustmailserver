-- The role with which the backup container of one server reports to the platform. It can
-- call one function, which knows from the role what server it is, and read nothing. Run
-- as superuser in the database of the platform, and again whenever the password changes:
-- scripts/backup-reporters.sh.
\set ON_ERROR_STOP on
\getenv password BACKUP_REPORT_PASSWORD
\set role backup_of_ :server
SELECT format('CREATE ROLE %I', :'role') WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = :'role') \gexec
ALTER ROLE :"role" LOGIN CONNECTION LIMIT 5;
ALTER ROLE :"role" SET statement_timeout = '10s';
GRANT CONNECT ON DATABASE resellermail_platform TO :"role";
GRANT USAGE ON SCHEMA infrastructure TO :"role";
GRANT EXECUTE ON FUNCTION infrastructure.report_backup TO :"role";
\if :{?password}
ALTER ROLE :"role" PASSWORD :'password';
\endif
-- The one that all containers shared at first.
SELECT 'DROP OWNED BY backup_reporter', 'DROP ROLE backup_reporter' WHERE EXISTS (SELECT FROM pg_roles WHERE rolname = 'backup_reporter') \gexec
