-- The history of alarms, and problems that only one process sees.

INSERT INTO identity.permissions (code, description) VALUES
    ('monitoring:read', 'See alarms and figures of the platform');
INSERT INTO identity.role_permissions (role, permission) VALUES
    ('SUPER_ADMIN', 'monitoring:read'), ('SUPPORT_AGENT', 'monitoring:read');

-- One row for each alarm and time that it began. Raised by the Alertmanager, which
-- needs nothing from here: this is for looking back, never for telling anybody.
CREATE TABLE monitoring.service_alerts (
    id uuid PRIMARY KEY,
    -- Name and labels of the alarm, as the Alertmanager shortens them.
    fingerprint text NOT NULL CHECK (length(fingerprint) BETWEEN 1 AND 100),
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    severity text NOT NULL CHECK (severity IN ('urgent', 'important')),
    summary text NOT NULL CHECK (length(summary) <= 1000),
    -- What to do first.
    action text NOT NULL CHECK (length(action) <= 1000),
    -- What it is about, such as the name of a mail server.
    labels jsonb NOT NULL CHECK (jsonb_typeof(labels) = 'object'),
    started_at timestamptz NOT NULL,
    -- The last report that it was still on.
    seen_at timestamptz NOT NULL DEFAULT now(),
    resolved_at timestamptz,
    -- Nobody reported the end. It was on at `resolved_at`, and not much longer.
    end_unknown boolean NOT NULL DEFAULT false,
    UNIQUE (fingerprint, started_at),
    CHECK (resolved_at >= started_at),
    CHECK (resolved_at IS NOT NULL OR NOT end_unknown)
);
CREATE UNIQUE INDEX service_alerts_open ON monitoring.service_alerts (fingerprint)
    WHERE resolved_at IS NULL;
CREATE INDEX service_alerts_seen ON monitoring.service_alerts (seen_at);

-- What a process found out and nobody else can see in the tables. A row says that it
-- was looked at.
CREATE TABLE monitoring.findings (
    name text PRIMARY KEY CHECK (name IN ('wallets_differ', 'payment_key_refused')),
    -- How many things are wrong. 0: all is well.
    found bigint NOT NULL CHECK (found >= 0),
    -- Since when, without a break.
    since timestamptz,
    checked_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((found > 0) = (since IS NOT NULL))
);
REVOKE DELETE ON monitoring.findings FROM platform_app;

-- What the alarms look for twice a minute. Nearly always empty.
CREATE INDEX payment_webhooks_failed ON billing.payment_webhooks (processed_at)
    WHERE last_error IS NOT NULL;
CREATE INDEX mailboxes_missing ON mail.mailboxes (domain_id) WHERE missing_since IS NOT NULL;
CREATE INDEX mailboxes_failing ON mail.mailboxes (domain_id) WHERE failures > 0;
CREATE INDEX mail_forwarders_failing ON mail.mail_forwarders (domain_id) WHERE failures > 0;
CREATE INDEX domains_failing ON mail.domains (id) WHERE failures > 0;

ALTER TABLE monitoring.service_alerts ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON monitoring.service_alerts
    USING ((SELECT identity.sees_everything()))
    WITH CHECK ((SELECT identity.sees_everything()));
ALTER TABLE monitoring.findings ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON monitoring.findings
    USING ((SELECT identity.sees_everything()))
    WITH CHECK ((SELECT identity.sees_everything()));
