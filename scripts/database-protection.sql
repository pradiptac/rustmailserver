-- For scripts/accept-database.sh: what protects the data of one database, as "how many | a
-- number made of all | name". Names, rights and switches, but not the text of rules, which
-- another version of PostgreSQL can write differently.
WITH own AS (SELECT oid, nspname FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname <> 'information_schema'),
rel AS (SELECT c.*, concat_ws('.', nspname, relname) AS name FROM pg_class c JOIN own n ON n.oid = relnamespace),
col AS (SELECT a.*, rel.name, relowner FROM pg_attribute a JOIN rel ON rel.oid = attrelid
  WHERE relkind IN ('r', 'p', 'v', 'm') AND attnum > 0 AND NOT attisdropped),
fun AS (SELECT p.*, concat_ws('.', nspname, proname) || '(' || pg_get_function_identity_arguments(p.oid) || ')' AS name
  FROM pg_proc p JOIN own n ON n.oid = pronamespace),
one(what, item) AS (
  SELECT 'tables, views and indexes', concat_ws(' ', name, relkind, relpersistence, relowner::regrole, relrowsecurity,
    relforcerowsecurity, relispartition) FROM rel
  UNION ALL SELECT 'columns', concat_ws(' ', name, attname, format_type(atttypid, atttypmod), attnotnull, atthasdef,
    attidentity, attgenerated) FROM col
  UNION ALL SELECT 'indexes that work', concat_ws(' ', name, indisunique, indisvalid, indisready)
    FROM pg_index JOIN rel ON rel.oid = indexrelid
  UNION ALL SELECT 'constraints', concat_ws(' ', name, conname, contype, convalidated, confrelid::regclass,
    (SELECT string_agg(attname, ',' ORDER BY attname) FROM pg_attribute WHERE attrelid = conrelid AND attnum = ANY (conkey)))
    FROM pg_constraint JOIN rel ON rel.oid = conrelid
  UNION ALL SELECT 'triggers', concat_ws(' ', name, tgname, tgenabled, tgtype, tgfoid::regproc)
    FROM pg_trigger JOIN rel ON rel.oid = tgrelid WHERE NOT tgisinternal
  UNION ALL SELECT 'policies of rows', concat_ws(' ', name, polname, polcmd, polpermissive, polqual IS NULL,
    polwithcheck IS NULL, (SELECT string_agg(coalesce(rolname, 'public'), ',' ORDER BY rolname)
      FROM unnest(polroles) role LEFT JOIN pg_roles r ON r.oid = role)) FROM pg_policy JOIN rel ON rel.oid = polrelid
  UNION ALL SELECT 'functions', concat_ws(' ', name, prokind, prosecdef, provolatile, proowner::regrole, proconfig,
    md5(prosrc)) FROM fun
  UNION ALL SELECT 'rights', concat_ws(' ', name, coalesce(rolname, 'public'), privilege_type, is_grantable) FROM (
      SELECT name, relowner AS owner, relacl AS acl FROM rel
      UNION ALL SELECT concat_ws('.', name, attname), relowner, attacl FROM col
      UNION ALL SELECT name, proowner, coalesce(proacl, acldefault('f', proowner)) FROM fun
      UNION ALL SELECT nspname, nspowner, nspacl FROM pg_namespace JOIN own USING (oid, nspname)
      UNION ALL SELECT datname, datdba, coalesce(datacl, acldefault('d', datdba)) FROM pg_database WHERE datname = current_database()
    ) o, aclexplode(acl) LEFT JOIN pg_roles r ON r.oid = grantee WHERE grantee <> owner
  UNION ALL SELECT 'extensions', extname FROM pg_extension
  UNION ALL SELECT 'roles', concat_ws(' ', rolname, rolsuper, rolinherit, rolcreaterole, rolcreatedb, rolcanlogin,
    rolreplication, rolbypassrls, rolconfig) FROM pg_roles WHERE rolname !~ '^pg_'
  UNION ALL SELECT 'members of roles', concat_ws(' ', roleid::regrole, member::regrole, admin_option, inherit_option,
    set_option) FROM pg_auth_members WHERE member::regrole::text !~ '^pg_')
SELECT count(*), sum(('x' || left(md5(item), 15))::bit(60)::bigint), current_database() || ': ' || what
FROM one GROUP BY what ORDER BY what;
