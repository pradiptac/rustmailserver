-- The old mail server can be corrected until a sign-in worked there.
ALTER TABLE imports.mailboxes
    -- How often. What a worker found out at the server before is of no interest any more.
    ADD COLUMN server_changes integer NOT NULL DEFAULT 0,
    -- Who entered the password, or NULL if not known. Only this person can have it sent to
    -- another server. Not a foreign key: it is only compared.
    ADD COLUMN password_by uuid;

-- NULL: the old server refused the password. Otherwise nobody got as far as that, and this word
-- says why; `source` is then the hash of host and port. The two have limits of their own: a wrong
-- name is no guess at a password, but nobody shall search networks through us either.
ALTER TABLE imports.failed_sign_ins ADD COLUMN unreached text;
