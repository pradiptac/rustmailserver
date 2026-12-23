-- Findings of the Phase 1 security review.

-- Newest entries of one tenant without reading those of all others.
CREATE INDEX audit_logs_reseller_newest ON audit.audit_logs (reseller_id, id DESC);
CREATE INDEX audit_logs_customer_newest ON audit.audit_logs (customer_id, id DESC);
DROP INDEX audit.audit_logs_reseller_id_created_at_idx;
DROP INDEX audit.audit_logs_customer_id_created_at_idx;
CREATE INDEX users_reseller_newest ON identity.users (reseller_id, id DESC);
CREATE INDEX users_customer_newest ON identity.users (customer_id, id DESC);
DROP INDEX identity.users_reseller_id_idx;
DROP INDEX identity.users_customer_id_idx;

-- Rank of whoever blocked the user: nobody below it may lift the block.
ALTER TABLE identity.users ADD COLUMN blocked_rank smallint,
    ADD CHECK (blocked_rank IS NULL OR status = 'blocked');
