-- Emails wait for hours when the email provider is away, but never longer than their link
-- works. And a provider that refuses everything is told apart from one wrong address.
ALTER TABLE identity.outgoing_emails
    -- When the link or the code in it ends. NULL: it has none.
    ADD COLUMN valid_until timestamptz,
    -- The link in it, as in user_tokens: it can be used or replaced before its time.
    ADD COLUMN link_hash bytea,
    -- Since when the provider refuses it for good.
    ADD COLUMN refused_since timestamptz,
    -- Why it was given up. NULL also for those of versions before 0.10.
    ADD COLUMN given_up text
        CHECK (given_up IN ('outdated', 'replaced', 'address', 'provider'));
-- When the provider last took one, and what it has refused since.
CREATE INDEX outgoing_emails_accepted ON identity.outgoing_emails (finished_at)
    WHERE status = 'done' AND kind = 'message';
CREATE INDEX outgoing_emails_refused ON identity.outgoing_emails (refused_since)
    WHERE refused_since IS NOT NULL;

-- A database that was upgraded begins a new history, like one that was restored. Before it,
-- a person says so, and what it holds is counted: `scripts/accept-database.sh`. Only one
-- that still holds the same is taken without a comparison.
CREATE TABLE infrastructure.planned_upgrades (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    server text NOT NULL CHECK (server ~ '^[a-z][a-z0-9]{0,29}$'),
    reason text NOT NULL CHECK (length(reason) BETWEEN 5 AND 500),
    -- Which database it was: the number that PostgreSQL gave it, and its history.
    system text NOT NULL CHECK (system ~ '^[0-9]{1,20}$'),
    timeline text NOT NULL CHECK (timeline ~ '^[0-9A-F]{8}$'),
    restore_id uuid,
    announced_at timestamptz NOT NULL DEFAULT now(),
    -- By table: how many rows, and a number made of all of them. Empty: not counted yet.
    contents jsonb,
    ended_at timestamptz,
    result text CHECK (result IN ('accepted', 'cancelled', 'lost')),
    CHECK ((ended_at IS NULL) = (result IS NULL))
);
CREATE UNIQUE INDEX planned_upgrades_open ON infrastructure.planned_upgrades (server)
    WHERE ended_at IS NULL;
REVOKE DELETE ON infrastructure.planned_upgrades FROM platform_app;
ALTER TABLE infrastructure.planned_upgrades ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON infrastructure.planned_upgrades
    USING ((SELECT identity.sees_everything())) WITH CHECK ((SELECT identity.sees_everything()));

-- As before, and also the servers of which an upgrade is announced: nothing may change
-- between the counting and the end.
CREATE OR REPLACE FUNCTION infrastructure.recovery_needed() RETURNS text[]
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
BEGIN ATOMIC
    SELECT coalesce(array_agg(needed.server ORDER BY needed.server <> 'platform', needed.server), '{}')
    FROM (
        SELECT found.server FROM (
            SELECT 'platform' AS server, infrastructure.own_timeline() AS timeline,
                   infrastructure.own_restore_id() AS restore_id
            UNION ALL
            SELECT b.server, b.timeline, b.restore_id FROM infrastructure.backup_servers b
            WHERE b.server <> 'platform' AND b.timeline IS NOT NULL
        ) found
        LEFT JOIN infrastructure.recovery_state s USING (server)
        WHERE (s.timeline, s.restore_id) IS DISTINCT FROM (found.timeline, found.restore_id)
        UNION
        SELECT u.server FROM infrastructure.planned_upgrades u WHERE u.ended_at IS NULL
    ) needed;
END;
