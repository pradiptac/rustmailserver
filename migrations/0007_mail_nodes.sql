-- Mail servers and the results of checking them.

CREATE TABLE infrastructure.mail_nodes (
    id uuid PRIMARY KEY,
    name text NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 100),
    -- For people. How to reach the node, and its keys, stay in the settings.
    hostname text NOT NULL CHECK (length(hostname) BETWEEN 1 AND 253),
    -- Only `active` is used so far.
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'maintenance', 'draining')),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE monitoring.mail_node_checks (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes,
    checked_at timestamptz NOT NULL DEFAULT now(),
    -- The server answered and accepted the credential.
    reachable boolean NOT NULL,
    response_ms integer CHECK (response_ms >= 0),
    queue_length bigint CHECK (queue_length >= 0),
    -- Kind of failure. Never a message of the server.
    error text CHECK (error IN ('unauthorized', 'forbidden', 'not_found', 'conflict',
        'invalid_input', 'in_use', 'busy', 'unavailable', 'protocol')),
    CHECK (reachable = (response_ms IS NOT NULL)),
    CHECK (reachable = (queue_length IS NOT NULL)),
    CHECK (reachable = (error IS NULL)),
    -- Also finds the latest checks of a node.
    PRIMARY KEY (mail_node_id, checked_at)
);

REVOKE DELETE ON infrastructure.mail_nodes FROM platform_app;
REVOKE UPDATE ON monitoring.mail_node_checks FROM platform_app;

-- Nodes belong to the platform; resellers and customers do not see them.
ALTER TABLE infrastructure.mail_nodes ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON infrastructure.mail_nodes
    USING ((SELECT identity.sees_everything()))
    WITH CHECK ((SELECT identity.sees_everything()));
ALTER TABLE monitoring.mail_node_checks ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON monitoring.mail_node_checks
    USING ((SELECT identity.sees_everything()))
    WITH CHECK ((SELECT identity.sees_everything()));

INSERT INTO identity.permissions (code, description) VALUES
    ('mail-nodes:read', 'See mail servers and their state'),
    ('mail-queue:manage', 'See, retry and cancel messages waiting for delivery');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'mail-nodes:read'), ('SUPPORT_AGENT', 'mail-nodes:read'),
    ('SUPER_ADMIN', 'mail-queue:manage');
