-- What was found about the optional DNS records with which mail programs find their
-- servers. A table of its own, because everything about `domain_dns_records` counts as
-- a fault of the domain when it is missing. `value` is what was expected at that time:
-- today's value follows from the record for receiving mail.
CREATE TABLE mail.program_dns_records (
    domain_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 253),
    value text NOT NULL CHECK (length(value) BETWEEN 1 AND 300),
    state text NOT NULL CHECK (state IN ('missing', 'incorrect', 'propagating', 'verified')),
    found text[] NOT NULL DEFAULT '{}',
    checked_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (domain_id, name),
    FOREIGN KEY (domain_id, customer_id) REFERENCES mail.domains (id, customer_id)
);
CREATE INDEX ON mail.program_dns_records (customer_id);
ALTER TABLE mail.program_dns_records ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.program_dns_records USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));
