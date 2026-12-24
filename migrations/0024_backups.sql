-- Backups: what the backup containers report. And the state of the databases that the
-- platform knows, so that nothing works on after one of them went back in time.

-- One row per PostgreSQL server: `platform`, or the name of a mail server. The latest
-- of what its backup container reports every minute.
CREATE TABLE infrastructure.backup_servers (
    server text PRIMARY KEY CHECK (server ~ '^[a-z][a-z0-9]{0,29}$'),
    reported_at timestamptz NOT NULL,
    -- Everything up to here is in the backup storage. Empty: the log is not archived.
    log_archived_until timestamptz,
    -- Files of the log that still wait for the storage.
    log_files_waiting integer CHECK (log_files_waiting >= 0),
    oldest_restorable timestamptz,
    newest_restorable timestamptz,
    stored_bytes bigint CHECK (stored_bytes >= 0),
    -- What was bought for all servers together. Empty: not known.
    storage_bytes bigint CHECK (storage_bytes > 0),
    next_backup_at timestamptz,
    -- Which history the database is on, see recovery_state.
    timeline text CHECK (timeline ~ '^[0-9A-F]{8}$'),
    restore_id uuid,
    -- The last change that came back with the restore.
    restored_to timestamptz
);

CREATE TABLE infrastructure.backup_jobs (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    -- `files` is for the settings, certificates and webmail data.
    server text NOT NULL CHECK (server ~ '^[a-z][a-z0-9]{0,29}$'),
    kind text NOT NULL CHECK (kind IN ('full', 'differential', 'log_check', 'test_restore', 'files')),
    result text NOT NULL CHECK (result IN ('ok', 'failed')),
    started_at timestamptz NOT NULL,
    finished_at timestamptz NOT NULL,
    stored_bytes bigint CHECK (stored_bytes >= 0),
    oldest_restorable timestamptz,
    newest_restorable timestamptz,
    -- A word, never a message.
    error text CHECK (error ~ '^[a-z][a-z_]{0,49}$'),
    CHECK ((result = 'failed') = (error IS NOT NULL)),
    CHECK (finished_at >= started_at)
);
CREATE INDEX ON infrastructure.backup_jobs (server, kind, finished_at DESC);

-- A restore gives a database a new timeline, a restart does not. With archiving off two
-- restores can get the same number, so scripts/restore.sh adds an ID of its own.
CREATE TABLE infrastructure.recovery_state (
    server text PRIMARY KEY CHECK (server ~ '^[a-z][a-z0-9]{0,29}$'),
    timeline text NOT NULL CHECK (timeline ~ '^[0-9A-F]{8}$'),
    restore_id uuid,
    known_since timestamptz NOT NULL DEFAULT now()
);

-- One run of `after-restore`. It goes on where it was stopped.
CREATE TABLE infrastructure.recoveries (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    -- The states it is for, as server, timeline, restore ID and time.
    servers jsonb NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz
);
CREATE UNIQUE INDEX recoveries_open ON infrastructure.recoveries ((true)) WHERE finished_at IS NULL;
CREATE TABLE infrastructure.recovery_steps (
    recovery_id uuid NOT NULL REFERENCES infrastructure.recoveries,
    step text NOT NULL CHECK (length(step) BETWEEN 1 AND 100),
    done_at timestamptz NOT NULL DEFAULT now(),
    -- What was done and what a person has to look at. Holds addresses.
    report jsonb NOT NULL,
    PRIMARY KEY (recovery_id, step)
);
REVOKE UPDATE, DELETE ON infrastructure.recovery_steps, infrastructure.backup_jobs FROM platform_app;
REVOKE DELETE ON infrastructure.recoveries, infrastructure.recovery_state FROM platform_app;

-- After a restore nobody knows how far a move really was. A held one is not touched, and
-- neither is its domain, until a person decides.
ALTER TABLE infrastructure.mail_moves ADD COLUMN held_since timestamptz;

-- The owner is not subject to them: the functions below run as the owner, without a scope.
DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['backup_servers', 'backup_jobs', 'recovery_state', 'recoveries',
                             'recovery_steps'] LOOP
        EXECUTE format('ALTER TABLE infrastructure.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON infrastructure.%I
            USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
    END LOOP;
END
$$;

-- The state of this database.
CREATE FUNCTION infrastructure.own_timeline() RETURNS text LANGUAGE sql VOLATILE
RETURN left(pg_walfile_name(pg_current_wal_lsn()), 8);
CREATE FUNCTION infrastructure.own_restore_id() RETURNS uuid LANGUAGE sql STABLE
RETURN nullif(current_setting('resellermail.restore_id', true), '')::uuid;
INSERT INTO infrastructure.recovery_state (server, timeline, restore_id)
VALUES ('platform', infrastructure.own_timeline(), infrastructure.own_restore_id());

-- The servers whose database is not the one that the platform worked with. While there
-- is one, no job runs and nothing is changed. Fails while the database is replaying.
CREATE FUNCTION infrastructure.recovery_needed() RETURNS text[]
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(array_agg(found.server ORDER BY found.server <> 'platform', found.server), '{}')
    FROM (
        SELECT 'platform' AS server, infrastructure.own_timeline() AS timeline,
               infrastructure.own_restore_id() AS restore_id
        UNION ALL
        SELECT b.server, b.timeline, b.restore_id FROM infrastructure.backup_servers b
        WHERE b.server <> 'platform' AND b.timeline IS NOT NULL
    ) found
    LEFT JOIN infrastructure.recovery_state s USING (server)
    WHERE (s.timeline, s.restore_id) IS DISTINCT FROM (found.timeline, found.restore_id);
END;

-- The only thing that a backup container can do here. `state` has the columns of
-- backup_servers, `job` those of backup_jobs; both can be missing.
CREATE FUNCTION infrastructure.report_backup(of_server text, state jsonb, job jsonb) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    -- The policy of mail_nodes holds for the owner too. The caller has no use for it: it
    -- can read no table.
    PERFORM set_config('app.scope', 'system', true);
    -- Only servers that exist, so that nobody fills the table.
    IF of_server NOT IN ('platform', 'files') AND NOT EXISTS (
            SELECT 1 FROM infrastructure.mail_nodes n WHERE n.name = of_server) THEN
        RAISE EXCEPTION 'unknown server' USING ERRCODE = '22023';
    END IF;
    IF state IS NOT NULL THEN
        INSERT INTO infrastructure.backup_servers AS b
        SELECT (jsonb_populate_record(NULL::infrastructure.backup_servers,
            state || jsonb_build_object('server', of_server, 'reported_at', now()))).*
        ON CONFLICT (server) DO UPDATE SET
            reported_at = excluded.reported_at,
            log_archived_until = excluded.log_archived_until,
            log_files_waiting = excluded.log_files_waiting,
            oldest_restorable = coalesce(excluded.oldest_restorable, b.oldest_restorable),
            newest_restorable = coalesce(excluded.newest_restorable, b.newest_restorable),
            stored_bytes = coalesce(excluded.stored_bytes, b.stored_bytes),
            storage_bytes = excluded.storage_bytes,
            next_backup_at = excluded.next_backup_at,
            timeline = coalesce(excluded.timeline, b.timeline),
            restore_id = CASE WHEN excluded.timeline IS NULL THEN b.restore_id
                              ELSE excluded.restore_id END,
            restored_to = CASE WHEN excluded.timeline IS NULL THEN b.restored_to
                               ELSE excluded.restored_to END;
        -- The first report of a new mail server says what is normal.
        INSERT INTO infrastructure.recovery_state (server, timeline)
        SELECT of_server, state->>'timeline'
        WHERE of_server NOT IN ('platform', 'files') AND state->>'timeline' IS NOT NULL
          AND state->>'restore_id' IS NULL
        ON CONFLICT DO NOTHING;
    END IF;
    IF job IS NOT NULL THEN
        INSERT INTO infrastructure.backup_jobs
        SELECT (jsonb_populate_record(NULL::infrastructure.backup_jobs,
            job || jsonb_build_object('server', of_server, 'id', uuidv7()))).*;
        DELETE FROM infrastructure.backup_jobs
        WHERE server = of_server AND finished_at < now() - interval '400 days';
    END IF;
END
$$;
REVOKE EXECUTE ON FUNCTION infrastructure.report_backup FROM PUBLIC;

INSERT INTO identity.permissions (code, description) VALUES
    ('backups:read', 'See backups and what can be restored');
INSERT INTO identity.role_permissions (role, permission) VALUES ('SUPER_ADMIN', 'backups:read');
