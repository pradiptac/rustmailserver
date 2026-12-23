-- PDF files of documents, bank transfers that were taken back, and one email
-- for many subscriptions.

SELECT set_config('app.scope', 'system', true);

-- Written once by the billing worker and never changed.
CREATE TABLE billing.document_files (
    document_id uuid PRIMARY KEY REFERENCES billing.documents,
    bytes bytea NOT NULL CHECK (length(bytes) BETWEEN 1 AND 104857600),
    sha256 bytea NOT NULL GENERATED ALWAYS AS (sha256(bytes)) STORED,
    created_at timestamptz NOT NULL DEFAULT now()
);
-- Compressed already.
ALTER TABLE billing.document_files ALTER COLUMN bytes SET STORAGE EXTERNAL;

-- Which files are still to be written. An attempt is counted before it begins,
-- so a document that ends the process does not do that again at once.
CREATE TABLE billing.document_file_work (
    document_id uuid PRIMARY KEY REFERENCES billing.documents,
    done_at timestamptz,
    next_run_at timestamptz NOT NULL DEFAULT now(),
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50)
);
CREATE INDEX document_file_work_due ON billing.document_file_work (next_run_at)
    WHERE done_at IS NULL;
CREATE FUNCTION billing.want_file() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO billing.document_file_work (document_id) VALUES (NEW.id);
    RETURN NULL;
END
$$;
CREATE TRIGGER want_file AFTER INSERT ON billing.documents
    FOR EACH ROW EXECUTE FUNCTION billing.want_file();
INSERT INTO billing.document_file_work (document_id) SELECT id FROM billing.documents;

-- A payment that was entered by hand and is taken back by a correction. Once.
CREATE TABLE billing.payment_reversals (
    -- The correction.
    entry_id uuid PRIMARY KEY REFERENCES reseller.wallet_ledger,
    payment_entry_id uuid NOT NULL UNIQUE REFERENCES reseller.wallet_ledger,
    -- When it was decided how much of the advance was unused, and the refund
    -- voucher was written if there was any.
    settled_at timestamptz,
    CHECK (entry_id <> payment_entry_id)
);
CREATE INDEX payment_reversals_open ON billing.payment_reversals (entry_id)
    WHERE settled_at IS NULL;

-- What resellers are told about the subscriptions of their customers. Sent as
-- one email for each reseller and kind.
CREATE TABLE billing.summary_entries (
    id uuid PRIMARY KEY,
    reseller_id uuid NOT NULL REFERENCES reseller.resellers,
    kind text NOT NULL CHECK (kind IN
        ('ending', 'ending_tomorrow', 'failed', 'last_day', 'blocked', 'renewed', 'change')),
    subscription_id uuid NOT NULL REFERENCES billing.subscriptions,
    customer_name text NOT NULL,
    -- In the form of the billing crate.
    notice jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    sent_at timestamptz
);
CREATE INDEX summary_entries_open ON billing.summary_entries (reseller_id, kind)
    WHERE sent_at IS NULL;
CREATE INDEX summary_entries_sent ON billing.summary_entries (reseller_id, kind, sent_at);

REVOKE DELETE ON billing.document_files, billing.document_file_work, billing.payment_reversals
    FROM platform_app;
REVOKE UPDATE ON billing.document_files, billing.payment_reversals, billing.summary_entries
    FROM platform_app;
GRANT UPDATE (settled_at) ON billing.payment_reversals TO platform_app;
GRANT UPDATE (sent_at) ON billing.summary_entries TO platform_app;

DO $$
DECLARE
    t text;
    visible text;
BEGIN
    FOR t, visible IN VALUES
        ('billing.document_files',
            $q$EXISTS (SELECT 1 FROM billing.documents d WHERE d.id = document_id)
            AND (SELECT identity.scope_kind()) IN ('reseller', 'customer')$q$),
        ('billing.document_file_work', 'false'),
        ('billing.payment_reversals',
            $q$EXISTS (SELECT 1 FROM reseller.wallet_ledger l WHERE l.id = entry_id)
            AND (SELECT identity.scope_kind()) = 'reseller'$q$),
        ('billing.summary_entries', 'false')
    LOOP
        EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY reading ON %s FOR SELECT USING (%s)', t, visible);
        EXECUTE format('CREATE POLICY everything ON %s
            USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
    END LOOP;
END
$$;
