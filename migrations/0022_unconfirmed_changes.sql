-- Whether the last work on it was cut off: a call to the mail server had no answer, or
-- the worker was killed. The server may then have stored a change and still act on the
-- old state, so the next work on it ends with telling the server to read everything
-- again. Set with the claim. Only a result takes it away, so nobody else may reset it.
ALTER TABLE mail.domains ADD COLUMN unconfirmed boolean NOT NULL DEFAULT false;
ALTER TABLE mail.mailboxes ADD COLUMN unconfirmed boolean NOT NULL DEFAULT false;
ALTER TABLE mail.mail_forwarders ADD COLUMN unconfirmed boolean NOT NULL DEFAULT false;
ALTER TABLE infrastructure.mail_moves ADD COLUMN unconfirmed boolean NOT NULL DEFAULT false;
