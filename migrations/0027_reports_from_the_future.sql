-- A backup container says itself when a backup was made. Without a limit, one report from
-- the next century would hide for good that there is no backup, and an infinite time
-- cannot be shown at all.
CREATE FUNCTION infrastructure.refuse_impossible_time() RETURNS trigger LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    field record;
    latest timestamptz;
BEGIN
    FOR field IN SELECT key, value::timestamptz AS time FROM jsonb_each_text(to_jsonb(NEW))
                 WHERE key = ANY (TG_ARGV) LOOP
        -- The clock of the container can be a little ahead.
        latest := now() + CASE field.key WHEN 'next_backup_at' THEN interval '32 days'
                                         ELSE interval '10 minutes' END;
        IF NOT isfinite(field.time) OR field.time > latest THEN
            RAISE EXCEPTION 'impossible time in %', field.key USING ERRCODE = '22023';
        END IF;
    END LOOP;
    RETURN NEW;
END
$$;
REVOKE EXECUTE ON FUNCTION infrastructure.refuse_impossible_time FROM PUBLIC;

CREATE TRIGGER possible_times BEFORE INSERT OR UPDATE ON infrastructure.backup_servers
    FOR EACH ROW EXECUTE FUNCTION infrastructure.refuse_impossible_time(
        'log_archived_until', 'oldest_restorable', 'newest_restorable', 'next_backup_at', 'restored_to');
CREATE TRIGGER possible_times BEFORE INSERT ON infrastructure.backup_jobs
    FOR EACH ROW EXECUTE FUNCTION infrastructure.refuse_impossible_time(
        'started_at', 'finished_at', 'oldest_restorable', 'newest_restorable');
