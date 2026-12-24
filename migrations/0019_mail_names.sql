-- Our own entries in the DNS: an address for the permanent name of every domain,
-- and the list of all mail servers for SPF.

-- What has to be there, and what is. The provisioning worker derives the first
-- from `mail.domains` and `mail_nodes`; nothing else writes here.
CREATE TABLE infrastructure.mail_names (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    name text NOT NULL CHECK (name = lower(name) AND length(name) BETWEEN 1 AND 253),
    type text NOT NULL CHECK (type IN ('A', 'AAAA', 'TXT')),
    -- Empty for the list of all mail servers.
    domain_id uuid REFERENCES mail.domains,
    -- Empty: the entry has to go, and then this row goes too.
    value text CHECK (length(value) BETWEEN 1 AND 4000),
    changed_at timestamptz NOT NULL DEFAULT now(),
    -- Since when customers can rely on it. It stays when the value changes.
    works_since timestamptz,

    -- What Cloudflare has confirmed.
    published_value text,
    -- in_the_way: somebody else made another entry at this name
    -- refused:    by Cloudflare
    publish_error text CHECK (publish_error IN ('in_the_way', 'refused')),
    publish_at timestamptz NOT NULL DEFAULT now(),

    -- What public DNS shows, as for the records of customers.
    state text CHECK (state IN ('missing', 'incorrect', 'propagating', 'verified', 'provider_failure')),
    found text[] NOT NULL DEFAULT '{}',
    checked_at timestamptz,
    failing_since timestamptz,
    next_check_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (name, type),
    CHECK ((type = 'TXT') = (domain_id IS NULL))
);
CREATE INDEX ON infrastructure.mail_names (domain_id);
CREATE INDEX mail_names_check ON infrastructure.mail_names (next_check_at) WHERE value IS NOT NULL;

-- The zone as a whole. One row.
CREATE TABLE infrastructure.mail_zone (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    -- As the worker has it in its settings. Empty: no names of our own.
    zone text CHECK (length(zone) BETWEEN 1 AND 200),
    -- The worker writes the entries at Cloudflare. Otherwise a person does.
    automatic boolean NOT NULL DEFAULT false,
    last_run_at timestamptz,
    -- Of the requests to Cloudflare.
    last_success_at timestamptz,
    last_error text CHECK (length(last_error) <= 50),
    failures smallint NOT NULL DEFAULT 0,
    next_run_at timestamptz NOT NULL DEFAULT now(),
    -- When the whole zone was compared, and entries of ours that were found there
    -- although nobody wants them.
    compared_at timestamptz,
    unknown_entries integer NOT NULL DEFAULT 0,
    leased_until timestamptz
);
INSERT INTO infrastructure.mail_zone DEFAULT VALUES;
REVOKE INSERT, DELETE ON infrastructure.mail_zone FROM platform_app;

DO $$
DECLARE t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['mail_names', 'mail_zone'] LOOP
        EXECUTE format('ALTER TABLE infrastructure.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON infrastructure.%I
            USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
    END LOOP;
END
$$;

-- What we asked the owner to publish before. At Cloudflare it gives way to the new
-- value without a question.
ALTER TABLE mail.domain_dns_records ADD COLUMN former_value text;

-- Whether the owner's MX and SPF records use the permanent name, as last seen in
-- public DNS. Only then does a move need nothing from them.
CREATE FUNCTION mail.uses_permanent_name(of_domain uuid, zone text) RETURNS boolean
LANGUAGE sql STABLE
RETURN EXISTS (
    SELECT 1 FROM mail.domains d
    JOIN mail.domain_dns_records mx ON mx.domain_id = d.id AND mx.purpose = 'mx'
    JOIN mail.domain_dns_records spf ON spf.domain_id = d.id AND spf.purpose = 'spf'
    WHERE d.id = of_domain
      AND mx.value = '10 ' || d.mail_code || '.' || zone AND mx.state = 'verified'
      AND spf.value = 'v=spf1 include:_spf.' || zone || ' ~all' AND spf.state = 'verified');
