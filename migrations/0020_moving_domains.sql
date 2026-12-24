-- The workflow of moving a domain between mail servers.

ALTER TABLE infrastructure.mail_moves
    -- ID of the domain at the source. After the move the domain has the other one.
    ADD COLUMN source_engine_id text,
    -- The customer agreed to less than a day of notice.
    ADD COLUMN short_notice boolean NOT NULL DEFAULT false,
    -- Who works on it. Stays after the work, so it also says that a worker may
    -- have touched the servers.
    ADD COLUMN lease_id uuid,
    -- Items with an older copied_at still have their turn in this round.
    ADD COLUMN round_started_at timestamptz,
    -- End of the last complete round of copying.
    ADD COLUMN copied_at timestamptz,
    ADD COLUMN redirected_at timestamptz;
COMMENT ON COLUMN infrastructure.mail_moves.clean_at IS
    'When the copy at the source may be deleted. Of a cancelled move: the servers still have to be tidied up';

ALTER TABLE infrastructure.mail_move_items
    ADD COLUMN prepared_at timestamptz,
    ADD COLUMN copied_at timestamptz,
    ADD COLUMN comparison jsonb,
    -- The comparison after the redirection agreed. From here on the item must
    -- never be copied again: everything would be there twice.
    ADD COLUMN compared_at timestamptz,
    ADD COLUMN finished_at timestamptz,
    -- Why it cannot move, in one word.
    ADD COLUMN problem text,
    -- Of `refused_message`: its ID at the source.
    ADD COLUMN problem_message text,
    ADD CHECK (finished_at IS NULL OR compared_at IS NOT NULL);

CREATE INDEX mail_moves_remains ON infrastructure.mail_moves (next_run_at)
    WHERE status = 'cancelled' AND clean_at IS NOT NULL;
CREATE INDEX ON infrastructure.mail_moves (domain_id);

-- The move worker is off most of the time. One row: the last one that ran.
CREATE TABLE infrastructure.move_worker (
    single boolean PRIMARY KEY DEFAULT true CHECK (single),
    -- NULL: it ended by itself.
    instance uuid,
    seen_at timestamptz NOT NULL,
    -- Mail servers that it has keys for.
    nodes text[] NOT NULL
);
ALTER TABLE infrastructure.move_worker ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON infrastructure.move_worker
    USING ((SELECT identity.sees_everything()))
    WITH CHECK ((SELECT identity.sees_everything()));
