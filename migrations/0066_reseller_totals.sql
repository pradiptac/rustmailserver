-- The platform blocked this customer for not paying, and then its plan ended. A share that its
-- reseller gives it afterwards does not lift that block: otherwise ending a share, or closing and
-- restoring the customer, would be a way around it. Only the platform frees it, or gives a plan.
-- The version before goes on: it never reads this, and our own billing lifts a block as before.
ALTER TABLE customer.customers ADD COLUMN billing_block_kept boolean NOT NULL DEFAULT false;
