-- Without a WITH CHECK clause, PostgreSQL checks new rows with the condition for
-- reading. That refused every reseller created by a master, because the hierarchy
-- is only filled after the insert. It also let a customer's scope choose another
-- owner for itself. What is written now has to be below a visible reseller.

ALTER POLICY scope ON reseller.resellers WITH CHECK (
    (SELECT identity.sees_everything())
    OR parent_id IN (SELECT reseller.visible_resellers()));

ALTER POLICY scope ON customer.customers WITH CHECK (
    (SELECT identity.sees_everything())
    OR reseller_id IN (SELECT reseller.visible_resellers()));
