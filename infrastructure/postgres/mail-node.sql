-- Role and database of one mail server, in the PostgreSQL that it has for itself. Can
-- be repeated. Only psql understands it:
--   MAIL_NODE=node02 MAIL_NODE_PASSWORD=... psql -U postgres -f mail-node.sql
\set ON_ERROR_STOP on
\getenv node MAIL_NODE
\getenv password MAIL_NODE_PASSWORD
-- In production it is a file.
\if :{?password}
\else
\set password `cat "$MAIL_NODE_PASSWORD_FILE"`
\endif
SELECT 1 / (length(:'password') > 0)::int AS there_is_a_password \gset
\set role 'stalwart_' :node
\set database 'stalwart_mail_' :node
SELECT format('CREATE ROLE %I LOGIN', :'role')
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = :'role') \gexec
ALTER ROLE :"role" PASSWORD :'password';
SELECT format('CREATE DATABASE %I OWNER %I', :'database', :'role')
WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname = :'database') \gexec
-- No other role reaches it, and its role reaches no other.
REVOKE ALL ON DATABASE :"database", postgres FROM PUBLIC;
