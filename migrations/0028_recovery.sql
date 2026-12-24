-- The backup containers sign in only to report. Every function is open to everybody until
-- somebody says otherwise, so they could also ask whether a restore waits.
REVOKE EXECUTE ON FUNCTION infrastructure.recovery_needed, infrastructure.own_timeline,
    infrastructure.own_restore_id FROM PUBLIC;
GRANT EXECUTE ON FUNCTION infrastructure.recovery_needed, infrastructure.own_timeline,
    infrastructure.own_restore_id TO platform_app;

-- One backup container could report for all others: lock the platform by saying that a
-- mail server went back in time, or end that lock after a real restore. Now each has a role
-- of its own (infrastructure/backup/reporter.sql), and the role says which server it is.
DROP FUNCTION infrastructure.report_backup(text, jsonb, jsonb);
CREATE FUNCTION infrastructure.report_backup(state jsonb, job jsonb) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    -- Who signed in, not the owner of this function.
    of_server text := substring(session_user FROM '^backup_of_([a-z][a-z0-9]{0,29})$');
BEGIN
    IF of_server IS NULL THEN
        RAISE EXCEPTION 'only backup containers report' USING ERRCODE = '42501';
    END IF;
    -- The policy of mail_nodes holds for the owner too. The caller has no use for it: it
    -- can read no table.
    PERFORM set_config('app.scope', 'system', true);
    -- Only servers that exist, so that nobody fills the table.
    IF of_server NOT IN ('platform', 'files') AND NOT EXISTS (
            SELECT 1 FROM infrastructure.mail_nodes n WHERE n.name = of_server) THEN
        RAISE EXCEPTION 'unknown server' USING ERRCODE = '22023';
    END IF;
    -- The container for settings and certificates has no database. A state of it would
    -- lock the platform.
    IF of_server = 'files' AND state IS NOT NULL
       OR (of_server = 'files') <> (job->>'kind' = 'files') THEN
        RAISE EXCEPTION 'not a report of this server' USING ERRCODE = '22023';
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
