-- Several mail servers: what the platform knows about each, the permanent name of
-- every domain, and moving a domain from one server to another.

-- new:         registered by the monitoring worker, not in use yet
-- active:      takes new domains while there is room
-- maintenance: takes none, and nobody is alarmed
-- draining:    takes none, and its domains are to be moved away
-- removed:     history; its settings are gone
ALTER TABLE infrastructure.mail_nodes
    DROP CONSTRAINT mail_nodes_status_check,
    ALTER COLUMN status SET DEFAULT 'new',
    ADD CHECK (status IN ('new', 'active', 'maintenance', 'draining', 'removed')),
    -- The settings of the platform name it too, in names of variables.
    ADD CHECK (name ~ '^[a-z][a-z0-9]{0,29}$') NOT VALID,
    ADD COLUMN region text CHECK (length(region) BETWEEN 1 AND 100),
    -- Public addresses, for our own DNS entries.
    ADD COLUMN ipv4 inet CHECK (family(ipv4) = 4 AND masklen(ipv4) = 32),
    ADD COLUMN ipv6 inet CHECK (family(ipv6) = 6 AND masklen(ipv6) = 128),
    -- Empty: no limit. Storage is what its owner promises to it, not measured.
    ADD COLUMN max_domains integer CHECK (max_domains >= 0),
    ADD COLUMN max_mailboxes integer CHECK (max_mailboxes >= 0),
    ADD COLUMN storage_bytes bigint CHECK (storage_bytes > 0),
    ADD COLUMN removed_at timestamptz,
    ADD CHECK ((status = 'removed') = (removed_at IS NOT NULL));

-- Ten characters without those that look alike.
CREATE FUNCTION mail.new_mail_code() RETURNS text LANGUAGE sql VOLATILE AS $$
    SELECT string_agg(substr('abcdefghjkmnpqrstuvwxyz23456789', 1 + floor(random() * 31)::int, 1), '')
    FROM generate_series(1, 10)
$$;

ALTER TABLE mail.domains
    -- The first label of the name that customers put into their DNS and their mail
    -- programs. It stays when the domain moves; only our own DNS entry changes.
    ADD COLUMN mail_code text NOT NULL DEFAULT mail.new_mail_code() UNIQUE
        CHECK (mail_code ~ '^[a-z0-9]{10}$'),
    -- Chosen by an administrator before the domain is on any mail server.
    ADD COLUMN wanted_node_id uuid REFERENCES infrastructure.mail_nodes,
    -- Closed for the last steps of a move: workers leave the domain and everything
    -- in it alone, and nobody can change it.
    ADD COLUMN moving_since timestamptz,
    ADD CHECK (moving_since IS NULL OR status IN ('active', 'deleting'));

CREATE TABLE infrastructure.mail_moves (
    id uuid PRIMARY KEY,
    domain_id uuid NOT NULL,
    -- Who it belonged to when it was planned.
    customer_id uuid NOT NULL REFERENCES customer.customers,
    source_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes,
    target_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes,
    -- planned:     nothing happened yet
    -- copying:     copied again and again while people work, until close_at
    -- closing:     nobody can sign in; the last copy
    -- redirecting: the source passes on what arrives; no way back from here
    -- opened:      people work on the target; the source keeps its copy closed
    -- finished:    the copy at the source is deleted
    status text NOT NULL DEFAULT 'planned' CHECK (status IN
        ('planned', 'copying', 'closing', 'redirecting', 'opened', 'finished', 'cancelled')),
    close_at timestamptz NOT NULL,
    -- Asked by a person; the worker cancels where that is still possible.
    cancel_requested_at timestamptz,
    -- Why it ended without a result. A word, never a message of a server.
    cancel_reason text CHECK (length(cancel_reason) BETWEEN 1 AND 50),
    created_by uuid REFERENCES identity.users,
    created_at timestamptz NOT NULL DEFAULT now(),
    closed_at timestamptz,
    opened_at timestamptz,
    -- When the copy at the source may be deleted.
    clean_at timestamptz,
    ended_at timestamptz,

    target_engine_id text,
    messages_found bigint NOT NULL DEFAULT 0 CHECK (messages_found >= 0),
    messages_copied bigint NOT NULL DEFAULT 0 CHECK (messages_copied >= 0),
    -- Result of the comparison, in numbers.
    comparison jsonb,

    -- Work of the move worker, as for domains.
    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),

    FOREIGN KEY (domain_id) REFERENCES mail.domains,
    CHECK (source_node_id <> target_node_id),
    CHECK ((status IN ('finished', 'cancelled')) = (ended_at IS NOT NULL)),
    CHECK ((status = 'cancelled') = (cancel_reason IS NOT NULL)),
    CHECK (status NOT IN ('opened', 'finished') OR (opened_at IS NOT NULL AND clean_at IS NOT NULL))
);
-- One at a time.
CREATE UNIQUE INDEX mail_moves_open ON infrastructure.mail_moves (domain_id)
    WHERE status NOT IN ('finished', 'cancelled');
CREATE INDEX mail_moves_due ON infrastructure.mail_moves (next_run_at)
    WHERE status NOT IN ('finished', 'cancelled');
CREATE INDEX ON infrastructure.mail_moves (source_node_id);
CREATE INDEX ON infrastructure.mail_moves (target_node_id);
CREATE INDEX ON infrastructure.mail_moves (customer_id);

-- Mail servers use the numbers of their objects again, so the numbers of both
-- servers are kept apart until the domain switches over in one transaction.
CREATE TABLE infrastructure.mail_move_items (
    move_id uuid NOT NULL REFERENCES infrastructure.mail_moves,
    kind text NOT NULL CHECK (kind IN ('mailbox', 'forwarder')),
    -- ID of the mailbox or forwarding address.
    item_id uuid NOT NULL,
    source_engine_id text NOT NULL,
    target_engine_id text,
    messages_found bigint NOT NULL DEFAULT 0 CHECK (messages_found >= 0),
    messages_copied bigint NOT NULL DEFAULT 0 CHECK (messages_copied >= 0),
    -- Where the next copy goes on.
    progress jsonb NOT NULL DEFAULT '{}',
    PRIMARY KEY (move_id, kind, item_id)
);

REVOKE DELETE ON infrastructure.mail_moves FROM platform_app;

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['mail_moves', 'mail_move_items'] LOOP
        EXECUTE format('ALTER TABLE infrastructure.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON infrastructure.%I
            USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
    END LOOP;
END
$$;

INSERT INTO identity.permissions (code, description) VALUES
    ('mail-nodes:manage', 'Set up mail servers and move domains between them');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'mail-nodes:manage');
