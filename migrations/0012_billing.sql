-- Plans, prices, subscriptions, wallets, payments, invoices and API keys.
--
-- A seller is a reseller, or NULL for the platform. A buyer is a reseller or a
-- customer. Money is in paise. Days are days in India.

SELECT set_config('app.scope', 'system', true);

CREATE FUNCTION billing.today() RETURNS date LANGUAGE sql STABLE PARALLEL SAFE
RETURN (now() AT TIME ZONE 'Asia/Kolkata')::date;

-- Customers -------------------------------------------------------------------

ALTER TABLE customer.customers
    -- Not paid. Separate from the status: a payment lifts this and nothing
    -- else, and nobody loses a block for abuse because of an unpaid bill.
    ADD COLUMN billing_blocked_at timestamptz,
    -- From before subscriptions existed. Ends with the first one.
    ADD COLUMN billing_exempt boolean NOT NULL DEFAULT false,
    -- Unpaid days of a subscription that ended, charged with the next one.
    ADD COLUMN billing_owed_days smallint NOT NULL DEFAULT 0
        CHECK (billing_owed_days BETWEEN 0 AND 7);
UPDATE customer.customers SET billing_exempt = true;

-- Plans and prices --------------------------------------------------------------

-- What a plan includes never changes, so nobody loses what they paid for. A
-- different offer is a new plan, and the old one is retired.
CREATE TABLE billing.plans (
    id uuid PRIMARY KEY,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    description text CHECK (length(description) BETWEEN 1 AND 1000),
    -- Retired: no new subscriptions.
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'retired')),
    mailboxes integer NOT NULL CHECK (mailboxes BETWEEN 1 AND 10000),
    storage_bytes bigint NOT NULL CHECK (storage_bytes BETWEEN 10485760 AND 1099511627776),
    domains integer NOT NULL CHECK (domains BETWEEN 1 AND 1000),
    -- Per domain.
    forwarders integer NOT NULL CHECK (forwarders BETWEEN 0 AND 1000),
    -- Per mailbox.
    aliases integer NOT NULL CHECK (aliases BETWEEN 0 AND 100),
    api_access boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX plans_name ON billing.plans (lower(name)) WHERE status = 'active';

-- Never changed, only ended and followed by another. Without tax.
CREATE TABLE billing.prices (
    id uuid PRIMARY KEY,
    plan_id uuid NOT NULL REFERENCES billing.plans,
    interval text NOT NULL CHECK (interval IN ('month', 'year')),
    seller_id uuid REFERENCES reseller.resellers,
    -- Both NULL: for all buyers of the seller.
    buyer_reseller_id uuid REFERENCES reseller.resellers,
    buyer_customer_id uuid REFERENCES customer.customers,
    -- Under which name the seller offers the plan.
    plan_name text CHECK (length(plan_name) BETWEEN 1 AND 100),
    base_minor bigint NOT NULL CHECK (base_minor BETWEEN 0 AND 100000000000),
    -- For each mailbox beyond the included ones. NULL: not for sale.
    extra_mailbox_minor bigint CHECK (extra_mailbox_minor BETWEEN 0 AND 10000000000),
    created_by uuid NOT NULL REFERENCES identity.users,
    created_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz,
    CHECK (num_nonnulls(buyer_reseller_id, buyer_customer_id) <= 1)
);
CREATE UNIQUE INDEX prices_current ON billing.prices
    (plan_id, interval, seller_id, buyer_reseller_id, buyer_customer_id)
    NULLS NOT DISTINCT WHERE ended_at IS NULL;
CREATE INDEX ON billing.prices (seller_id);
CREATE INDEX ON billing.prices (buyer_reseller_id);
CREATE INDEX ON billing.prices (buyer_customer_id);

-- Subscriptions -----------------------------------------------------------------

CREATE TABLE billing.subscriptions (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    plan_id uuid NOT NULL REFERENCES billing.plans,
    interval text NOT NULL CHECK (interval IN ('month', 'year')),
    extra_mailboxes integer NOT NULL DEFAULT 0 CHECK (extra_mailboxes BETWEEN 0 AND 10000),
    -- pending: waits for its first payment
    -- grace:   the period is over and unpaid; everything still works
    -- blocked: unpaid for too long
    status text NOT NULL CHECK (status IN ('pending', 'active', 'grace', 'blocked', 'ended')),
    -- Paid from the first day up to, but not including, the last.
    period_start date,
    period_end date,
    -- Day of the month on which periods start, also after a short month.
    anchor_day smallint CHECK (anchor_day BETWEEN 1 AND 31),
    -- What the customer's own seller asks for, if the platform does not charge
    -- it. Only shown.
    sale_base_minor bigint CHECK (sale_base_minor >= 0),
    sale_extra_mailbox_minor bigint CHECK (sale_extra_mailbox_minor >= 0),
    -- Applies from the next period on.
    next_plan_id uuid REFERENCES billing.plans,
    next_interval text CHECK (next_interval IN ('month', 'year')),
    next_extra_mailboxes integer CHECK (next_extra_mailboxes BETWEEN 0 AND 10000),
    cancel_at_period_end boolean NOT NULL DEFAULT false,
    -- Counts every change. An open payment belongs to one of them.
    version bigint NOT NULL DEFAULT 1,
    -- Messages already sent about the current period.
    notices text[] NOT NULL DEFAULT '{}',
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    created_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz,

    -- Work of the billing worker.
    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),

    UNIQUE (id, customer_id),
    UNIQUE (customer_id, request_key),
    CHECK ((status = 'ended') = (ended_at IS NOT NULL)),
    CHECK (status IN ('pending', 'ended') OR num_nonnulls(period_start, period_end, anchor_day) = 3),
    CHECK (period_end > period_start),
    CHECK (num_nonnulls(next_plan_id, next_interval, next_extra_mailboxes) IN (0, 3))
);
CREATE UNIQUE INDEX subscriptions_open ON billing.subscriptions (customer_id)
    WHERE status <> 'ended';
CREATE INDEX ON billing.subscriptions (customer_id, id DESC);
CREATE INDEX ON billing.subscriptions (plan_id);
CREATE INDEX ON billing.subscriptions (next_plan_id);
CREATE INDEX subscriptions_due ON billing.subscriptions (next_run_at) WHERE status <> 'ended';

-- Prices that a running period was sold at, for each level that is charged.
-- Something added later in the period costs the same.
CREATE TABLE billing.subscription_prices (
    subscription_id uuid NOT NULL REFERENCES billing.subscriptions,
    -- 0 is the lowest: what the reseller of the customer pays, or a direct
    -- customer itself.
    level smallint NOT NULL CHECK (level >= 0),
    seller_id uuid REFERENCES reseller.resellers,
    buyer_reseller_id uuid REFERENCES reseller.resellers,
    buyer_customer_id uuid REFERENCES customer.customers,
    base_minor bigint NOT NULL CHECK (base_minor >= 0),
    extra_mailbox_minor bigint CHECK (extra_mailbox_minor >= 0),
    PRIMARY KEY (subscription_id, level),
    CHECK (num_nonnulls(buyer_reseller_id, buyer_customer_id) = 1)
);
CREATE INDEX ON billing.subscription_prices (seller_id);
CREATE INDEX ON billing.subscription_prices (buyer_reseller_id);
CREATE INDEX ON billing.subscription_prices (buyer_customer_id);

-- What a customer may have. `state`:
--   exempt: from before subscriptions existed, with the limits of that time
--   paid:   running
--   unpaid: keeps what it has, but nothing can be added
--   none:   can prepare domains
CREATE FUNCTION billing.limits(customer uuid) RETURNS TABLE (
    state text, mailboxes bigint, storage_bytes bigint, domains bigint, forwarders bigint,
    aliases bigint, api_access boolean
) LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN c.billing_blocked_at IS NOT NULL OR s.status IN ('grace', 'blocked')
                    THEN 'unpaid'
                WHEN s.id IS NOT NULL THEN 'paid'
                WHEN c.billing_exempt THEN 'exempt'
                ELSE 'none' END,
           CASE WHEN s.id IS NOT NULL THEN p.mailboxes + s.extra_mailboxes
                WHEN c.billing_exempt THEN 200 ELSE 0 END::bigint,
           CASE WHEN s.id IS NOT NULL THEN p.storage_bytes
                WHEN c.billing_exempt THEN 10737418240 ELSE 0 END::bigint,
           CASE WHEN s.id IS NOT NULL THEN p.domains
                WHEN c.billing_exempt THEN 1000 ELSE 10 END::bigint,
           CASE WHEN s.id IS NOT NULL THEN p.forwarders
                WHEN c.billing_exempt THEN 20 ELSE 0 END::bigint,
           CASE WHEN s.id IS NOT NULL THEN p.aliases
                WHEN c.billing_exempt THEN 20 ELSE 0 END::bigint,
           coalesce(p.api_access AND s.status = 'active', false)
    FROM customer.customers c
    LEFT JOIN billing.subscriptions s
        ON s.customer_id = c.id AND s.status IN ('active', 'grace', 'blocked')
    LEFT JOIN billing.plans p ON p.id = s.plan_id
    WHERE c.id = customer
$$;

-- Tax and addresses -------------------------------------------------------------

-- The platform as a seller. Valid is the row with the latest day that has come,
-- and of several for one day the last, so that a mistake can be corrected.
CREATE TABLE billing.tax_settings (
    id uuid PRIMARY KEY,
    valid_from date NOT NULL,
    legal_name text NOT NULL CHECK (length(legal_name) BETWEEN 1 AND 200),
    address text NOT NULL CHECK (length(address) BETWEEN 1 AND 500),
    state_code text NOT NULL CHECK (state_code ~ '^[0-9]{2}$'),
    -- Without one, no tax is charged.
    gstin text CHECK (length(gstin) = 15),
    sac text NOT NULL CHECK (sac ~ '^[0-9]{4,8}$'),
    -- Hundredths of a percent; 1800 is 18 %.
    rate_bp integer NOT NULL CHECK (rate_bp BETWEEN 0 AND 10000 AND rate_bp % 2 = 0),
    -- Whether money that is paid in advance gets a receipt voucher.
    receipt_vouchers boolean NOT NULL DEFAULT true,
    created_by uuid NOT NULL REFERENCES identity.users,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (gstin IS NOT NULL OR rate_bp = 0)
);

-- Whom invoices are made out to.
CREATE TABLE billing.profiles (
    id uuid PRIMARY KEY,
    reseller_id uuid UNIQUE REFERENCES reseller.resellers,
    customer_id uuid UNIQUE REFERENCES customer.customers,
    legal_name text NOT NULL CHECK (length(legal_name) BETWEEN 1 AND 200),
    address text NOT NULL CHECK (length(address) BETWEEN 1 AND 500),
    state_code text NOT NULL CHECK (state_code ~ '^[0-9]{2}$'),
    gstin text CHECK (length(gstin) = 15),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CHECK (num_nonnulls(reseller_id, customer_id) = 1)
);

-- Every state a profile ever had. A buyer that moves to another state still gets
-- an invoice with its earlier address for what it bought before.
CREATE TABLE billing.profile_versions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    profile_id uuid NOT NULL REFERENCES billing.profiles,
    legal_name text NOT NULL,
    address text NOT NULL,
    state_code text NOT NULL,
    gstin text,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON billing.profile_versions (profile_id, id DESC);
CREATE FUNCTION billing.keep_profile() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO billing.profile_versions (profile_id, legal_name, address, state_code, gstin)
    VALUES (NEW.id, NEW.legal_name, NEW.address, NEW.state_code, NEW.gstin);
    RETURN NULL;
END
$$;
CREATE TRIGGER keep_profile AFTER INSERT OR UPDATE ON billing.profiles
    FOR EACH ROW EXECUTE FUNCTION billing.keep_profile();

-- Charges -----------------------------------------------------------------------

CREATE TABLE billing.charges (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    subscription_id uuid NOT NULL REFERENCES billing.subscriptions,
    seller_id uuid REFERENCES reseller.resellers,
    buyer_reseller_id uuid REFERENCES reseller.resellers,
    buyer_customer_id uuid REFERENCES customer.customers,
    -- grace: days that were used before a late payment
    kind text NOT NULL CHECK (kind IN ('start', 'renewal', 'change', 'grace')),
    -- What is charged, for example `renewal:2026-04-01`. Charged only once.
    reference text NOT NULL CHECK (length(reference) BETWEEN 1 AND 100),
    description text NOT NULL CHECK (length(description) BETWEEN 1 AND 500),
    period_start date NOT NULL,
    period_end date NOT NULL CHECK (period_end > period_start),
    net_minor bigint NOT NULL CHECK (net_minor >= 0),
    -- Only the platform charges tax here; a reseller does that itself.
    tax_rate_bp integer NOT NULL CHECK (tax_rate_bp BETWEEN 0 AND 10000),
    cgst_minor bigint NOT NULL CHECK (cgst_minor >= 0),
    sgst_minor bigint NOT NULL CHECK (sgst_minor >= 0),
    igst_minor bigint NOT NULL CHECK (igst_minor >= 0),
    total_minor bigint NOT NULL,
    sac text,
    -- As they were on that day.
    seller_state text CHECK (seller_state ~ '^[0-9]{2}$'),
    buyer_state text CHECK (buyer_state ~ '^[0-9]{2}$'),
    UNIQUE NULLS NOT DISTINCT (subscription_id, seller_id, reference),
    CHECK (num_nonnulls(buyer_reseller_id, buyer_customer_id) = 1),
    CHECK (total_minor = net_minor + cgst_minor + sgst_minor + igst_minor),
    CHECK (cgst_minor = sgst_minor AND (cgst_minor = 0 OR igst_minor = 0)),
    CHECK (seller_id IS NULL OR (tax_rate_bp = 0 AND total_minor = net_minor))
);
CREATE INDEX ON billing.charges (seller_id, id DESC);
CREATE INDEX ON billing.charges (buyer_reseller_id, id DESC);
CREATE INDEX ON billing.charges (buyer_customer_id, id DESC);

-- Wallets -----------------------------------------------------------------------

-- What a reseller has paid in advance to the one above it.
CREATE TABLE reseller.reseller_wallets (
    reseller_id uuid PRIMARY KEY REFERENCES reseller.resellers,
    currency text NOT NULL DEFAULT 'INR' CHECK (currency = 'INR'),
    -- Can fall below the credit limit through a lost dispute, so there is no
    -- constraint; post_wallet_entry decides.
    balance_minor bigint NOT NULL DEFAULT 0,
    credit_limit_minor bigint NOT NULL DEFAULT 0
        CHECK (credit_limit_minor BETWEEN 0 AND 100000000000),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE reseller.wallet_ledger (
    id uuid PRIMARY KEY,
    -- Order of the entries of one wallet, without gaps.
    sequence bigint NOT NULL CHECK (sequence > 0),
    reseller_id uuid NOT NULL REFERENCES reseller.reseller_wallets,
    kind text NOT NULL CHECK (kind IN
        ('top_up', 'manual_payment', 'manual_credit', 'manual_debit', 'charge', 'refund',
         'refund_returned', 'dispute', 'dispute_returned')),
    credit_minor bigint NOT NULL CHECK (credit_minor >= 0),
    debit_minor bigint NOT NULL CHECK (debit_minor >= 0),
    balance_before_minor bigint NOT NULL,
    balance_after_minor bigint NOT NULL,
    -- What it belongs to: the charge, the payment or what a person entered.
    reference text NOT NULL CHECK (length(reference) BETWEEN 1 AND 100),
    description text NOT NULL CHECK (length(description) BETWEEN 1 AND 500),
    created_by uuid REFERENCES identity.users, -- NULL: the system
    created_at timestamptz NOT NULL DEFAULT now(),
    -- Of a person who enters something. The same request is booked only once.
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    UNIQUE (reseller_id, request_key),
    UNIQUE (reseller_id, kind, reference),
    UNIQUE (reseller_id, sequence),
    CHECK ((credit_minor = 0) <> (debit_minor = 0)),
    CHECK (balance_after_minor = balance_before_minor + credit_minor - debit_minor)
);
CREATE INDEX ON reseller.wallet_ledger (reseller_id, id DESC);

INSERT INTO reseller.reseller_wallets (reseller_id) SELECT id FROM reseller.resellers;
CREATE FUNCTION reseller.open_wallet() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    INSERT INTO reseller.reseller_wallets (reseller_id) VALUES (NEW.id);
    RETURN NULL;
END
$$;
CREATE TRIGGER open_wallet AFTER INSERT ON reseller.resellers
    FOR EACH ROW EXECUTE FUNCTION reseller.open_wallet();

-- The only way to change a balance. `amount` is negative for a debit. Returns
--   posted:       done
--   repeated:     this entry exists already, with the same amount
--   mismatch:     the reference was used for another amount
--   insufficient: neither balance nor credit covers it
CREATE FUNCTION reseller.post_wallet_entry(
    entry uuid, wallet uuid, entry_kind text, amount bigint, entry_reference text,
    entry_description text, actor uuid, entry_key text DEFAULT NULL
) RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    account reseller.reseller_wallets;
    known bigint;
    floor_minor bigint;
BEGIN
    IF split_part(coalesce(current_setting('app.scope', true), ''), ':', 1) <> 'system' THEN
        RAISE EXCEPTION 'wallet entries need the system scope' USING ERRCODE = '42501';
    END IF;
    IF amount = 0 OR (amount > 0) <> (entry_kind IN
            ('top_up', 'manual_payment', 'manual_credit', 'refund_returned',
             'dispute_returned')) THEN
        RAISE EXCEPTION 'wrong sign for %', entry_kind USING ERRCODE = '22023';
    END IF;
    SELECT * INTO STRICT account FROM reseller.reseller_wallets
    WHERE reseller_id = wallet FOR UPDATE;
    SELECT credit_minor - debit_minor INTO known FROM reseller.wallet_ledger
    WHERE reseller_id = wallet AND kind = entry_kind AND reference = entry_reference;
    IF FOUND THEN
        RETURN CASE WHEN known = amount THEN 'repeated' ELSE 'mismatch' END;
    END IF;
    floor_minor := CASE entry_kind
        WHEN 'charge' THEN -account.credit_limit_minor
        WHEN 'manual_debit' THEN -account.credit_limit_minor
        WHEN 'refund' THEN 0 -- credit is never paid out
    END;
    IF account.balance_minor + amount < floor_minor THEN
        RETURN 'insufficient';
    END IF;
    INSERT INTO reseller.wallet_ledger (id, sequence, reseller_id, kind, credit_minor,
        debit_minor, balance_before_minor, balance_after_minor, reference, description, created_by,
        request_key)
    VALUES (entry,
        (SELECT coalesce(max(sequence), 0) + 1 FROM reseller.wallet_ledger
         WHERE reseller_id = wallet),
        wallet, entry_kind, greatest(amount, 0), greatest(-amount, 0), account.balance_minor,
        account.balance_minor + amount, entry_reference, entry_description, actor, entry_key);
    UPDATE reseller.reseller_wallets
    SET balance_minor = balance_minor + amount, updated_at = now()
    WHERE reseller_id = wallet;
    RETURN 'posted';
END
$$;
REVOKE EXECUTE ON FUNCTION reseller.post_wallet_entry FROM PUBLIC;
GRANT EXECUTE ON FUNCTION reseller.post_wallet_entry TO platform_app;
REVOKE INSERT, UPDATE, DELETE ON reseller.reseller_wallets, reseller.wallet_ledger
    FROM platform_app;
GRANT UPDATE (credit_limit_minor, updated_at) ON reseller.reseller_wallets TO platform_app;

-- Payments ----------------------------------------------------------------------

-- Something the platform asked to be paid online. The payment provider gets the
-- ID without dashes as reference.
CREATE TABLE billing.payment_requests (
    id uuid PRIMARY KEY,
    buyer_reseller_id uuid REFERENCES reseller.resellers,
    buyer_customer_id uuid REFERENCES customer.customers,
    -- top_up:  of the wallet of a reseller
    -- start:   first period of a subscription, also after a block
    -- renewal: next period, up to the end of the grace period
    -- change:  more within the running period
    purpose text NOT NULL CHECK (purpose IN ('top_up', 'start', 'renewal', 'change')),
    subscription_id uuid,
    -- The payment is only worth something while the subscription is at this version.
    subscription_version bigint,
    -- What the subscription becomes.
    plan_id uuid REFERENCES billing.plans,
    interval text CHECK (interval IN ('month', 'year')),
    extra_mailboxes integer CHECK (extra_mailboxes >= 0),
    -- Charged by the payment, as calculated when it was asked for. An array of
    -- charges in the form of the billing crate.
    charges jsonb NOT NULL DEFAULT '[]',
    description text NOT NULL CHECK (length(description) BETWEEN 1 AND 500),
    -- With tax.
    amount_minor bigint NOT NULL CHECK (amount_minor BETWEEN 100 AND 100000000000),
    currency text NOT NULL DEFAULT 'INR' CHECK (currency = 'INR'),
    -- creating:   the provider does not have it yet, or did not confirm it
    -- open:       can be paid at `url`
    -- cancelling: no longer wanted; the provider has to be told
    status text NOT NULL DEFAULT 'creating' CHECK (status IN
        ('creating', 'open', 'paid', 'cancelling', 'cancelled', 'expired', 'failed')),
    provider text NOT NULL DEFAULT 'razorpay' CHECK (provider = 'razorpay'),
    provider_ref text CHECK (length(provider_ref) <= 100),
    url text CHECK (length(url) <= 500),
    expires_at timestamptz NOT NULL,
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    created_by uuid REFERENCES identity.users, -- NULL: the billing worker
    created_at timestamptz NOT NULL DEFAULT now(),
    paid_at timestamptz,

    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),

    FOREIGN KEY (subscription_id, buyer_customer_id)
        REFERENCES billing.subscriptions (id, customer_id),
    UNIQUE (provider, provider_ref),
    CHECK (num_nonnulls(buyer_reseller_id, buyer_customer_id) = 1),
    CHECK ((purpose = 'top_up') = (buyer_reseller_id IS NOT NULL)),
    CHECK (num_nonnulls(subscription_id, subscription_version, plan_id, interval, extra_mailboxes)
           = CASE purpose WHEN 'top_up' THEN 0 ELSE 5 END),
    CHECK ((status = 'paid') = (paid_at IS NOT NULL)),
    CHECK (status <> 'open' OR num_nonnulls(provider_ref, url) = 2)
);
CREATE UNIQUE INDEX payment_requests_key_reseller
    ON billing.payment_requests (buyer_reseller_id, request_key) WHERE request_key IS NOT NULL;
CREATE UNIQUE INDEX payment_requests_key_customer
    ON billing.payment_requests (buyer_customer_id, request_key) WHERE request_key IS NOT NULL;
-- One question at a time about a subscription.
CREATE UNIQUE INDEX payment_requests_subscription ON billing.payment_requests (subscription_id)
    WHERE status IN ('creating', 'open');
CREATE INDEX payment_requests_due ON billing.payment_requests (next_run_at)
    WHERE status IN ('creating', 'open', 'cancelling');

-- Money that arrived. Exactly one row per payment of the provider.
CREATE TABLE billing.payments (
    id uuid PRIMARY KEY,
    provider text NOT NULL CHECK (provider = 'razorpay'),
    provider_payment_id text NOT NULL CHECK (length(provider_payment_id) BETWEEN 1 AND 100),
    -- NULL: we never asked for it.
    request_id uuid REFERENCES billing.payment_requests,
    buyer_reseller_id uuid REFERENCES reseller.resellers,
    buyer_customer_id uuid REFERENCES customer.customers,
    amount_minor bigint NOT NULL CHECK (amount_minor > 0),
    currency text NOT NULL CHECK (length(currency) = 3),
    -- applied:   gave what was asked for
    -- unapplied: came too late or twice; is refunded
    -- unmatched: amount, currency or reference do not fit; a person decides
    outcome text NOT NULL CHECK (outcome IN ('applied', 'unapplied', 'unmatched')),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (provider, provider_payment_id),
    CHECK (outcome = 'unmatched' OR (request_id IS NOT NULL AND currency = 'INR'
        AND num_nonnulls(buyer_reseller_id, buyer_customer_id) = 1))
);
CREATE INDEX ON billing.payments (request_id);
CREATE INDEX ON billing.payments (buyer_reseller_id, id DESC);
CREATE INDEX ON billing.payments (buyer_customer_id, id DESC);
-- Only the first payment of a request can count.
CREATE UNIQUE INDEX payments_applied ON billing.payments (request_id) WHERE outcome = 'applied';

CREATE TABLE billing.refunds (
    id uuid PRIMARY KEY,
    payment_id uuid NOT NULL REFERENCES billing.payments,
    amount_minor bigint NOT NULL CHECK (amount_minor > 0),
    -- request:   someone of the platform asked for it
    -- unapplied: the payment gave nothing
    -- external:  made directly at the provider
    reason text NOT NULL CHECK (reason IN ('request', 'unapplied', 'external')),
    -- requested: the provider does not have it yet, or did not confirm it
    -- pending:   accepted by the provider
    status text NOT NULL CHECK (status IN ('requested', 'pending', 'done', 'refused')),
    provider_refund_id text UNIQUE CHECK (length(provider_refund_id) <= 100),
    note text CHECK (length(note) BETWEEN 1 AND 500),
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    created_by uuid REFERENCES identity.users,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,

    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),

    UNIQUE (payment_id, request_key),
    CHECK ((status IN ('done', 'refused')) = (finished_at IS NOT NULL)),
    CHECK (status NOT IN ('pending', 'done') OR provider_refund_id IS NOT NULL)
);
CREATE INDEX refunds_due ON billing.refunds (next_run_at) WHERE status IN ('requested', 'pending');

-- A buyer asked its bank for the money back.
CREATE TABLE billing.disputes (
    id uuid PRIMARY KEY,
    provider_dispute_id text NOT NULL UNIQUE CHECK (length(provider_dispute_id) <= 100),
    payment_id uuid NOT NULL REFERENCES billing.payments,
    amount_minor bigint NOT NULL CHECK (amount_minor > 0),
    status text NOT NULL CHECK (status IN ('open', 'won', 'lost', 'closed')),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON billing.disputes (payment_id);

-- Notifications of the provider, stored before anything is done with them.
CREATE TABLE billing.payment_webhooks (
    id uuid PRIMARY KEY,
    provider text NOT NULL CHECK (provider = 'razorpay'),
    event_id text NOT NULL CHECK (length(event_id) BETWEEN 1 AND 200),
    event text NOT NULL CHECK (length(event) <= 100),
    -- Has personal data of whoever paid. Erased after 90 days.
    body jsonb,
    received_at timestamptz NOT NULL DEFAULT now(),
    processed_at timestamptz,

    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),
    UNIQUE (provider, event_id)
);
CREATE INDEX payment_webhooks_due ON billing.payment_webhooks (next_run_at)
    WHERE processed_at IS NULL;

-- Invoices ----------------------------------------------------------------------

-- Numbers without gaps, which the law asks for and sequences do not give.
CREATE TABLE billing.number_series (
    kind text NOT NULL CHECK (kind IN
        ('invoice', 'credit_note', 'receipt_voucher', 'refund_voucher')),
    -- Year in which the financial year starts, on 1 April.
    fiscal_year smallint NOT NULL,
    last_number integer NOT NULL CHECK (last_number BETWEEN 1 AND 999999),
    PRIMARY KEY (kind, fiscal_year)
);

-- Everything the platform issues as a seller. Complete in itself: later changes
-- of names, addresses or taxes don't reach it.
CREATE TABLE billing.documents (
    id uuid PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN
        ('invoice', 'credit_note', 'receipt_voucher', 'refund_voucher')),
    number text NOT NULL UNIQUE CHECK (number ~ '^[A-Z0-9/-]{1,16}$'),
    issued_on date NOT NULL,
    buyer_reseller_id uuid REFERENCES reseller.resellers,
    buyer_customer_id uuid REFERENCES customer.customers,
    -- legal_name, address, state_code, gstin
    seller jsonb NOT NULL,
    buyer jsonb NOT NULL,
    -- Code of the state that gets the tax.
    place_of_supply text NOT NULL CHECK (place_of_supply ~ '^[0-9]{2}$'),
    currency text NOT NULL DEFAULT 'INR' CHECK (currency = 'INR'),
    net_minor bigint NOT NULL CHECK (net_minor >= 0),
    cgst_minor bigint NOT NULL CHECK (cgst_minor >= 0),
    sgst_minor bigint NOT NULL CHECK (sgst_minor >= 0),
    igst_minor bigint NOT NULL CHECK (igst_minor >= 0),
    total_minor bigint NOT NULL,
    -- The invoice of a credit note, or the voucher of a refund voucher.
    corrects_id uuid REFERENCES billing.documents,
    reason text CHECK (length(reason) BETWEEN 1 AND 500),
    -- Of vouchers, and of the invoice of a direct customer.
    payment_id uuid REFERENCES billing.payments,
    refund_id uuid REFERENCES billing.refunds,
    ledger_entry_id uuid REFERENCES reseller.wallet_ledger,
    -- For an invoice over a month: its first day.
    month date,
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    created_by uuid REFERENCES identity.users,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (num_nonnulls(buyer_reseller_id, buyer_customer_id) = 1),
    CHECK (total_minor = net_minor + cgst_minor + sgst_minor + igst_minor),
    CHECK (cgst_minor = sgst_minor AND (cgst_minor = 0 OR igst_minor = 0)),
    CHECK ((kind IN ('credit_note', 'refund_voucher')) = (corrects_id IS NOT NULL)),
    UNIQUE (corrects_id, request_key)
);
CREATE INDEX ON billing.documents (buyer_reseller_id, id DESC);
CREATE INDEX ON billing.documents (buyer_customer_id, id DESC);
CREATE INDEX ON billing.documents (corrects_id);
CREATE UNIQUE INDEX documents_payment ON billing.documents (kind, payment_id)
    WHERE payment_id IS NOT NULL AND kind <> 'refund_voucher';
CREATE UNIQUE INDEX documents_refund ON billing.documents (refund_id);
CREATE UNIQUE INDEX documents_ledger ON billing.documents (ledger_entry_id);

CREATE TABLE billing.document_items (
    document_id uuid NOT NULL REFERENCES billing.documents,
    -- In a credit note, the same as in the invoice.
    position smallint NOT NULL CHECK (position > 0),
    -- Each charge is on one invoice only.
    charge_id uuid UNIQUE REFERENCES billing.charges,
    description text NOT NULL CHECK (length(description) BETWEEN 1 AND 500),
    sac text NOT NULL,
    tax_rate_bp integer NOT NULL CHECK (tax_rate_bp BETWEEN 0 AND 10000),
    net_minor bigint NOT NULL CHECK (net_minor >= 0),
    cgst_minor bigint NOT NULL CHECK (cgst_minor >= 0),
    sgst_minor bigint NOT NULL CHECK (sgst_minor >= 0),
    igst_minor bigint NOT NULL CHECK (igst_minor >= 0),
    PRIMARY KEY (document_id, position)
);

-- How much of an advance an invoice uses up, with tax. The tax on that part was
-- already due when the advance arrived.
CREATE TABLE billing.document_advances (
    document_id uuid NOT NULL REFERENCES billing.documents,
    voucher_id uuid NOT NULL REFERENCES billing.documents,
    amount_minor bigint NOT NULL CHECK (amount_minor > 0),
    PRIMARY KEY (document_id, voucher_id)
);
CREATE INDEX ON billing.document_advances (voucher_id);

-- API keys ----------------------------------------------------------------------

CREATE TABLE identity.api_keys (
    id uuid PRIMARY KEY,
    -- A key acts for this person and never has more rights.
    user_id uuid NOT NULL REFERENCES identity.users ON DELETE CASCADE,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- Start of the key, to recognise it.
    prefix text NOT NULL CHECK (length(prefix) BETWEEN 8 AND 24),
    secret_hash bytea NOT NULL UNIQUE CHECK (length(secret_hash) = 32),
    permissions text[] NOT NULL CHECK (cardinality(permissions) > 0),
    -- Empty: from everywhere.
    networks inet[] NOT NULL DEFAULT '{}' CHECK (cardinality(networks) <= 20),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    last_used_at timestamptz,
    revoked_at timestamptz
);
CREATE INDEX ON identity.api_keys (user_id, id DESC);
REVOKE DELETE ON identity.api_keys FROM platform_app;
ALTER TABLE identity.api_keys ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON identity.api_keys USING (
    (SELECT identity.scope_kind()) = 'system'
    OR EXISTS (SELECT 1 FROM identity.users u WHERE u.id = user_id));

-- Rights --------------------------------------------------------------------------

REVOKE DELETE ON ALL TABLES IN SCHEMA billing FROM platform_app;
GRANT DELETE ON billing.subscription_prices TO platform_app;
REVOKE UPDATE ON billing.charges, billing.payments, billing.documents, billing.document_items,
    billing.document_advances, billing.tax_settings FROM platform_app;
REVOKE INSERT, UPDATE ON billing.profile_versions FROM platform_app;
REVOKE UPDATE ON billing.plans, billing.prices FROM platform_app;
GRANT UPDATE (name, description, status, updated_at) ON billing.plans TO platform_app;
GRANT UPDATE (ended_at) ON billing.prices TO platform_app;

-- Reading and writing have separate conditions. Nobody but the system changes
-- what concerns money: a reseller that could write its own price or balance
-- would only have to find one missing check. What belongs to a customer directly
-- is shown to that customer only: one that moves does not show its new reseller
-- what it bought before.
DO $$
DECLARE
    t text;
    visible text;
BEGIN
    FOR t, visible IN VALUES
        ('billing.plans', $q$(SELECT identity.scope_kind()) IN ('reseller', 'customer')$q$),
        ('billing.prices', $q$
            seller_id IN (SELECT reseller.visible_resellers())
            OR ((SELECT identity.scope_kind()) = 'reseller'
                AND seller_id IS NOT DISTINCT FROM (SELECT r.parent_id FROM reseller.resellers r
                                                    WHERE r.id = (SELECT identity.scope_id()))
                AND buyer_customer_id IS NULL
                AND (buyer_reseller_id IS NULL OR buyer_reseller_id = (SELECT identity.scope_id())))
            OR ((SELECT identity.scope_kind()) = 'customer'
                AND seller_id IS NOT DISTINCT FROM (SELECT c.reseller_id FROM customer.customers c
                                                    WHERE c.id = (SELECT identity.scope_id()))
                AND buyer_reseller_id IS NULL
                AND (buyer_customer_id IS NULL OR buyer_customer_id = (SELECT identity.scope_id())))$q$),
        ('billing.subscriptions', $q$customer_id IN (SELECT customer.visible_customers())$q$),
        ('billing.subscription_prices',
            $q$seller_id IN (SELECT reseller.visible_resellers())
            OR buyer_reseller_id IN (SELECT reseller.visible_resellers())
            OR ((SELECT identity.scope_kind()) = 'customer'
                AND buyer_customer_id = (SELECT identity.scope_id()))$q$),
        ('billing.charges',
            $q$seller_id IN (SELECT reseller.visible_resellers())
            OR buyer_reseller_id IN (SELECT reseller.visible_resellers())
            OR ((SELECT identity.scope_kind()) = 'customer'
                AND buyer_customer_id = (SELECT identity.scope_id()))$q$),
        ('billing.payment_requests',
            $q$buyer_reseller_id IN (SELECT reseller.visible_resellers())
            OR ((SELECT identity.scope_kind()) = 'customer'
                AND buyer_customer_id = (SELECT identity.scope_id()))$q$),
        ('billing.payments',
            $q$buyer_reseller_id IN (SELECT reseller.visible_resellers())
            OR ((SELECT identity.scope_kind()) = 'customer'
                AND buyer_customer_id = (SELECT identity.scope_id()))$q$),
        ('billing.refunds', $q$EXISTS (SELECT 1 FROM billing.payments p WHERE p.id = payment_id)
            AND (SELECT identity.scope_kind()) IN ('reseller', 'customer')$q$),
        ('billing.disputes', 'false'),
        ('billing.payment_webhooks', 'false'),
        ('billing.number_series', 'false'),
        ('billing.tax_settings', 'false'),
        ('billing.documents',
            $q$buyer_reseller_id IN (SELECT reseller.visible_resellers())
            OR ((SELECT identity.scope_kind()) = 'customer'
                AND buyer_customer_id = (SELECT identity.scope_id()))$q$),
        ('billing.document_items',
            $q$EXISTS (SELECT 1 FROM billing.documents d WHERE d.id = document_id)
            AND (SELECT identity.scope_kind()) IN ('reseller', 'customer')$q$),
        ('billing.document_advances',
            $q$EXISTS (SELECT 1 FROM billing.documents d WHERE d.id = document_id)
            AND (SELECT identity.scope_kind()) IN ('reseller', 'customer')$q$),
        ('billing.profile_versions', 'false'),
        ('billing.profiles', $q$reseller_id IN (SELECT reseller.visible_resellers())
            OR customer_id IN (SELECT customer.visible_customers())$q$),
        ('reseller.reseller_wallets', $q$reseller_id IN (SELECT reseller.visible_resellers())$q$),
        ('reseller.wallet_ledger', $q$reseller_id IN (SELECT reseller.visible_resellers())$q$)
    LOOP
        EXECUTE format('ALTER TABLE %s ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY reading ON %s FOR SELECT USING (%s)', t, visible);
        EXECUTE format('CREATE POLICY everything ON %s
            USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
    END LOOP;
END
$$;

-- Exceptions: a seller sets its own prices, and addresses are kept by whoever
-- can see the tenant.
CREATE POLICY own_prices ON billing.prices FOR INSERT
    WITH CHECK ((SELECT identity.scope_kind()) = 'reseller' AND seller_id = (SELECT identity.scope_id()));
CREATE POLICY end_own_prices ON billing.prices FOR UPDATE
    USING ((SELECT identity.scope_kind()) = 'reseller' AND seller_id = (SELECT identity.scope_id()))
    WITH CHECK ((SELECT identity.scope_kind()) = 'reseller' AND seller_id = (SELECT identity.scope_id()));
CREATE POLICY own_profiles ON billing.profiles FOR INSERT
    WITH CHECK (reseller_id IN (SELECT reseller.visible_resellers())
        OR customer_id IN (SELECT customer.visible_customers()));
CREATE POLICY change_own_profiles ON billing.profiles FOR UPDATE
    USING (reseller_id IN (SELECT reseller.visible_resellers())
        OR customer_id IN (SELECT customer.visible_customers()))
    WITH CHECK (reseller_id IN (SELECT reseller.visible_resellers())
        OR customer_id IN (SELECT customer.visible_customers()));

-- Mail follows the billing block ----------------------------------------------------

DROP VIEW mail.mailbox_details;
DROP FUNCTION mail.mailbox_access;
CREATE FUNCTION mail.mailbox_access(
    reason text, deleted boolean, customer_status text, customer_reason text, unpaid boolean,
    sending boolean
) RETURNS text LANGUAGE sql IMMUTABLE PARALLEL SAFE
RETURN CASE
    WHEN deleted OR reason = 'abuse'
        OR (customer_status <> 'active' AND customer_reason = 'abuse') THEN 'refused'
    WHEN reason IS NOT NULL OR customer_status <> 'active' OR unpaid THEN 'blocked'
    WHEN NOT sending THEN 'no_sending'
    ELSE 'full' END;

CREATE VIEW mail.mailbox_details WITH (security_invoker = true) AS
SELECT m.id, m.customer_id, m.domain_id, m.local_part || '@' || d.name AS address,
       m.display_name, m.state, m.suspension_reason, m.purge_at, m.quota_bytes, m.used_bytes,
       m.checked_at, m.missing_since, m.import_id, m.created_at, m.server_work, m.last_error,
       d.suspension_reason IS NOT NULL AS domain_suspended,
       mail.mailbox_access(m.suspension_reason, m.purge_at IS NOT NULL, c.status,
                           c.suspension_reason, c.billing_blocked_at IS NOT NULL,
                           d.sending_since IS NOT NULL) AS access,
       ARRAY(SELECT a.local_part || '@' || d.name FROM mail.addresses a
             WHERE a.mailbox_id = m.id AND a.alias ORDER BY a.local_part) AS aliases
FROM mail.mailboxes m
JOIN mail.domains d ON d.id = m.domain_id
JOIN customer.customers c ON c.id = m.customer_id
WHERE m.status <> 'deleted';

DROP TRIGGER mail_follows ON customer.customers;
CREATE TRIGGER mail_follows
    AFTER UPDATE OF status, suspension_reason, billing_blocked_at ON customer.customers
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status
        OR OLD.suspension_reason IS DISTINCT FROM NEW.suspension_reason
        OR (OLD.billing_blocked_at IS NULL) <> (NEW.billing_blocked_at IS NULL))
    EXECUTE FUNCTION mail.apply_customer_status();

-- Permissions -------------------------------------------------------------------------

INSERT INTO identity.permissions (code, description) VALUES
    ('billing:read', 'See subscriptions, prices, invoices, payments and the wallet'),
    ('billing:manage', 'Order, change and cancel subscriptions, pay, and change billing addresses'),
    ('plans:manage', 'Set prices; for the platform also plans and taxes'),
    ('wallets:manage', 'Enter payments and credit limits of the resellers right below'),
    ('api-keys:manage', 'Create and revoke own API keys');
INSERT INTO identity.role_permissions (role, permission)
SELECT role, permission
FROM unnest(ARRAY['SUPER_ADMIN', 'MASTER_RESELLER', 'RESELLER_ADMIN']) AS role,
     unnest(ARRAY['billing:read', 'billing:manage', 'plans:manage', 'api-keys:manage']) AS permission
UNION ALL VALUES
    ('SUPER_ADMIN', 'wallets:manage'), ('MASTER_RESELLER', 'wallets:manage'),
    ('SUPPORT_AGENT', 'billing:read'),
    ('CUSTOMER_ADMIN', 'billing:read'), ('CUSTOMER_ADMIN', 'billing:manage'),
    ('CUSTOMER_ADMIN', 'api-keys:manage');
INSERT INTO identity.grantable_permissions (role, tenant_kind, permission) VALUES
    ('RESELLER_STAFF', 'master', 'billing:read'), ('RESELLER_STAFF', 'master', 'billing:manage'),
    ('RESELLER_STAFF', 'reseller', 'billing:read'),
    ('RESELLER_STAFF', 'reseller', 'billing:manage'),
    ('CUSTOMER_STAFF', 'customer', 'billing:read');
