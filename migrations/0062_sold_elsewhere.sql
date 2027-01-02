-- Another portal sells and bills. Then a customer has a plan without a price, an order or an
-- end: until that portal says something else. It stands beside the subscriptions, which only
-- our own billing writes, so neither side has to know the rules of the other.

-- A reseller that was blocked for abuse and then closed keeps the reason, as customers do.
-- Otherwise closing and opening it again would be a way around that only a person may end it.
-- The version before goes on: this allows more than the rule before.
ALTER TABLE reseller.resellers
    DROP CONSTRAINT resellers_check1,
    ADD CONSTRAINT resellers_reason_check
        CHECK (suspension_reason IS NULL OR status <> 'active');

-- Number of the other portal. Only the platform sees it: a reseller could otherwise find out
-- with it what others have.
ALTER TABLE customer.customers
    ADD COLUMN external_id text CHECK (external_id ~ '^[!-~]{1,100}$');
-- The version before goes on: it never writes this column.
CREATE UNIQUE INDEX customers_external_id ON customer.customers (external_id);
ALTER TABLE reseller.resellers
    ADD COLUMN external_id text CHECK (external_id ~ '^[!-~]{1,100}$');
-- The version before goes on: it never writes this column.
CREATE UNIQUE INDEX resellers_external_id ON reseller.resellers (external_id);

-- What a reseller bought, to divide among its customers and, for a master, its resellers.
-- What it gives away counts, not what is used. Sums of what a reseller gave, and every change of
-- them, need the lock of this row. Locks go from top to bottom: the total of the master, that of
-- its reseller, the customer.
CREATE TABLE billing.reseller_totals (
    reseller_id uuid PRIMARY KEY REFERENCES reseller.resellers,
    -- Says what else a customer gets: the largest mailbox, domains, aliases and so on. Its own
    -- number of mailboxes does not count.
    plan_id uuid NOT NULL REFERENCES billing.plans,
    mailboxes bigint NOT NULL CHECK (mailboxes BETWEEN 0 AND 10000000),
    storage_bytes bigint NOT NULL CHECK (storage_bytes BETWEEN 0 AND 1125899906842624000),
    -- Not paid: nothing more is given away, and the customers go on.
    blocked_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON billing.reseller_totals (plan_id);

CREATE TABLE billing.given_plans (
    customer_id uuid PRIMARY KEY REFERENCES customer.customers,
    plan_id uuid NOT NULL REFERENCES billing.plans,
    -- All of them, with those of the plan.
    mailboxes bigint NOT NULL CHECK (mailboxes BETWEEN 0 AND 10000000),
    -- Of the whole company. NULL: only each mailbox has a limit, that of the plan.
    storage_bytes bigint CHECK (storage_bytes BETWEEN 0 AND 1125899906842624000),
    -- From whose total this is. NULL: from the platform directly, so it counts in none.
    reseller_id uuid REFERENCES reseller.resellers,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK (reseller_id IS NULL OR storage_bytes IS NOT NULL)
);
CREATE INDEX ON billing.given_plans (plan_id);
CREATE INDEX ON billing.given_plans (reseller_id);

-- Nobody but the system writes, as with everything that costs money. See 0012.
ALTER TABLE billing.reseller_totals ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY reading ON billing.reseller_totals FOR SELECT
    USING (reseller_id IN (SELECT reseller.visible_resellers()));
CREATE POLICY everything ON billing.reseller_totals
    USING ((SELECT identity.sees_everything())) WITH CHECK ((SELECT identity.sees_everything()));
ALTER TABLE billing.given_plans ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY reading ON billing.given_plans FOR SELECT
    USING (customer_id IN (SELECT customer.visible_customers()));
CREATE POLICY everything ON billing.given_plans
    USING ((SELECT identity.sees_everything())) WITH CHECK ((SELECT identity.sees_everything()));

-- What a reseller has given away: to its own customers, and to the resellers right below it.
CREATE FUNCTION billing.given_away(reseller uuid) RETURNS TABLE (mailboxes bigint, storage_bytes bigint)
LANGUAGE sql STABLE AS $$
    SELECT coalesce(sum(g.mailboxes), 0)::bigint, coalesce(sum(g.storage_bytes), 0)::bigint
    FROM (SELECT p.mailboxes, p.storage_bytes FROM billing.given_plans p
          WHERE p.reseller_id = reseller
          UNION ALL
          SELECT t.mailboxes, t.storage_bytes FROM billing.reseller_totals t
          JOIN reseller.resellers r ON r.id = t.reseller_id WHERE r.parent_id = reseller) g
$$;

-- As in 0012, and a plan that was given goes first.
CREATE OR REPLACE FUNCTION billing.limits(customer uuid) RETURNS TABLE (
    state text, mailboxes bigint, storage_bytes bigint, domains bigint, forwarders bigint,
    aliases bigint, api_access boolean
) LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN c.billing_blocked_at IS NOT NULL
                    OR (g.customer_id IS NULL AND s.status IN ('grace', 'blocked'))
                    THEN 'unpaid'
                WHEN p.id IS NOT NULL THEN 'paid'
                WHEN c.billing_exempt THEN 'exempt'
                ELSE 'none' END,
           CASE WHEN g.customer_id IS NOT NULL THEN g.mailboxes
                WHEN p.id IS NOT NULL THEN p.mailboxes + s.extra_mailboxes
                WHEN c.billing_exempt THEN 200 ELSE 0 END::bigint,
           CASE WHEN p.id IS NOT NULL THEN p.storage_bytes
                WHEN c.billing_exempt THEN 10737418240 ELSE 0 END::bigint,
           CASE WHEN p.id IS NOT NULL THEN p.domains
                WHEN c.billing_exempt THEN 1000 ELSE 10 END::bigint,
           CASE WHEN p.id IS NOT NULL THEN p.forwarders
                WHEN c.billing_exempt THEN 20 ELSE 0 END::bigint,
           CASE WHEN p.id IS NOT NULL THEN p.aliases
                WHEN c.billing_exempt THEN 20 ELSE 0 END::bigint,
           coalesce(p.api_access
                    AND CASE WHEN g.customer_id IS NOT NULL THEN c.billing_blocked_at IS NULL
                             ELSE s.status = 'active' END, false)
    FROM customer.customers c
    LEFT JOIN billing.given_plans g ON g.customer_id = c.id
    LEFT JOIN billing.subscriptions s
        ON g.customer_id IS NULL AND s.customer_id = c.id AND s.status IN ('active', 'grace', 'blocked')
    LEFT JOIN billing.plans p ON p.id = coalesce(g.plan_id, s.plan_id)
    WHERE c.id = customer
$$;

-- The most that all mailboxes of a company may have together. NULL: no such limit.
CREATE FUNCTION billing.company_storage(customer uuid) RETURNS bigint LANGUAGE sql STABLE AS $$
    SELECT storage_bytes FROM billing.given_plans WHERE customer_id = customer
$$;

-- As in 0040.
CREATE OR REPLACE FUNCTION billing.shared_mailboxes(customer uuid) RETURNS bigint
LANGUAGE sql STABLE AS $$
    SELECT coalesce(
        (SELECT p.shared_mailboxes FROM billing.given_plans g
         JOIN billing.plans p ON p.id = g.plan_id WHERE g.customer_id = customer),
        (SELECT p.shared_mailboxes FROM billing.subscriptions s
         JOIN billing.plans p ON p.id = s.plan_id
         WHERE s.customer_id = customer AND s.status IN ('active', 'grace', 'blocked')),
        5)::bigint
$$;

INSERT INTO identity.permissions (code, description) VALUES
    ('plans:assign', 'Give customers a plan and resellers a total, if another portal sells');
INSERT INTO identity.role_permissions (role, permission) VALUES ('SUPER_ADMIN', 'plans:assign');

-- The version before goes on: it only calls these functions, which know one table more.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('customer.erase_step', 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);',
            $$DELETE FROM billing.given_plans WHERE customer_id = of.id;
    UPDATE customer.customers SET external_id = NULL WHERE id = of.id AND external_id IS NOT NULL;
    people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);$$),
        -- The version before holds these limits as well, but neither shows nor changes them. It
        -- does not know the storage of a company, and would sell a subscription besides.
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('customers and resellers that got a plan or a total from another portal', (
        SELECT (SELECT count(*) FROM billing.given_plans) + (SELECT count(*) FROM billing.reseller_totals)))
    ) x (what, how_many)$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
