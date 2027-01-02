# 06. Authentication

| Topic | Design |
|---|---|
| Passwords | Argon2id, 19 MiB, 2 iterations, 1 lane as a minimum; tuned on production hardware. Rehash at sign-in when parameters change. Parallel hashes are limited to the number of CPUs. 12 to 128 characters; easily guessed ones are refused. |
| Access token | JWT, 10 minutes, EdDSA, with `kid` for key rotation. Contains user and session ID, **no roles**, so a role change applies at once. |
| Refresh token | 256 random bits, 30 days, stored as SHA-256, replaced on every use. |
| Reuse detection | A used refresh token seen again ends the whole session. A 10-second grace window covers two tabs refreshing together. A session ends after 90 days in any case. A new password, new MFA or "end all others" also replaces the current session, so a copied token does not survive it. |
| Browser storage | Refresh token in an `HttpOnly; Secure; SameSite=Strict` cookie with the prefix `__Host-`: browsers take it only over HTTPS and only from the portal itself, so no page under another name of the same domain can plant the session of somebody else. Only refresh and logout read it. Access token in memory. Tabs share it and take turns refreshing. The cookie has no `Domain`, so the portal of one brand never gets the session of another. |
| CSRF | State-changing calls need the `Authorization` header, which another site cannot send. The refresh endpoint also checks `Origin`: exactly one of the three portals, or the address of a brand that is switched on. Webmail addresses are none. All of them are the same *site* for a browser, so `SameSite` alone does not separate them. |
| MFA | TOTP with replay protection and ten single-use recovery codes. **Mandatory** for `SUPER_ADMIN`, `MASTER_RESELLER` and `SUPPORT_AGENT`, for everyone who has a permission of their own ([07](07-authorization.md#permissions)), and for the people of a company that [asks for it](#rules-of-a-company): until it is set up, the session can do nothing else. Five wrong codes end the sign-in. |
| Lockout | Growing delay per account in PostgreSQL: after 5 attempts, up to 60 seconds for passwords and 15 minutes for codes. Addresses the user signed in from in the last 30 days have their own counter, so an attacker elsewhere cannot keep the user out. No permanent lock. |
| Rate limits | Per client address in Redis (IPv6: per /64). Each process of the API also counts by itself. **While Redis is away, that count alone decides, and every limit is half as high:** people can sign in, and nobody can guess passwords without end. With several processes of the API, each counts for itself. A restart of the API then begins anew. Password checks, searches (audit log, resellers, customers) and creating tenants (200 an hour) are limited per user. `X-Forwarded-For` counts only behind `RM__HTTP__TRUSTED_PROXIES`. |
| Enumeration | Login gives the same answer and takes the same time for unknown addresses. The API only queues a reset request; the worker looks the address up. |
| Revocation | Session, role and tenant status are read from PostgreSQL on every request, so blocking someone works at once. |
| New email address | Needs the password. The link goes to the new address (24 hours, once); the old one gets a notice. The address counts only after the link was used. Then all sessions end except the one that asked, all other links of the user stop working, and both addresses are told. A newer request, a new password or a block makes the link invalid. If the address belongs to someone else, the answer is the same and only that person gets a message |
| Links | Invitation 3 days, reset 30 minutes, once each, at most three usable resets at a time. A cancelled invitation deletes the user and frees the address. The token is in the URL fragment, which never reaches a server log. Which portal a link leads to follows from the account of the recipient, never from the request: admin portal, reseller portal, or for customers the address of their brand. |
| API keys | `rm_live_` and 256 random bits, shown once, stored as SHA-256. See [below](#api-keys). |

**The first setup needs a code from an email,** so that a stolen password alone cannot register the phone of a thief. The code has eight digits, works once, for 15 minutes and five tries, and a newer one replaces it. An open session needs the password as well. Whoever has a second factor already uses that instead.

**When MFA becomes mandatory in an open session.** The rule (`Identity::mfa_required`) is checked on every request. A session without a second factor then answers `MFA_REQUIRED` and `/me` reports the stage `mfa_setup`. The user enters the password, sets up MFA and goes on with new tokens. The password is needed because, unlike right after a sign-in, someone else may sit at the open browser. If the permissions are taken away first, the session works again.

## The own password once more

A stolen session must not become a lasting way in. So some routes need the own password again, and a code for whoever has two-step sign-in (`Auth::confirm`, field `confirm`):

- inviting a person, resetting the two-step sign-in of one, changing a role or permissions;
- a new password for a mailbox, also when it removes the two-step sign-in, and an invitation to one, by email as well as with a link to show;
- **whatever gives mail to somebody who does not get it now:** a new member of a shared mailbox or a list, a new forwarding address or list, one more destination, also inside the company, the mailbox for unknown names, a hand-over and taking it back;
- whatever makes an address free, because a new mailbox could take it and its mail: an alias that goes, a mailbox destroyed or deleted with its address given away, a forwarding address, a list or a second name of a domain that ends;
- letting a blocked person in again;
- the rules for signing in.

Without it, or if it is wrong, the answer is `403 CONFIRMATION_NEEDED`, and `fields` names `password` and `code`. The session remembers it for ten minutes (`user_sessions.confirmed_at`), and a new session begins without it. A time ahead of the clock does not count. Wrong passwords count as at the sign-in, and there are at most 20 tries in ten minutes. People can remember it so: whoever changes where mail goes confirms it is really them. Taking mail away from somebody needs nothing, nor does a new mailbox: it is empty.

An API key has no password to give. For where mail goes, and for free addresses, it needs none and works as before: it was made by somebody signed in, for exactly these permissions (`confirmed_by_people`). For all else on this list it is refused, also for a hand-over with old mail.

## Rules of a company

A customer or a reseller can ask two things of its own people in the portals, at `/customers/{id}/sign-in-rules/portal` and `/resellers/{id}/sign-in-rules/portal`:

| Rule | What happens |
|---|---|
| Two-step sign-in from a time on, at most 30 days ahead | Until then nothing but a notice (`two_step_required_from` in `/me`) and two emails to whoever has none, seven days and one day before. Then as for everybody who must have it: the session can only set it up. Nobody is locked out |
| Certain networks, at most 20 | Counts for sessions and API keys, which can have networks of their own as well. Elsewhere the answer is `401 NETWORK_NOT_ALLOWED`; for a key it is the same as for every key that does not work. The open session goes on in an allowed network. Signing out works from everywhere |

- **`Identity::read` applies them at every request,** so a new rule counts at once, also in open sessions. The address is the one that the rate limits use, never one that the visitor wrote.
- **Only for the company's own people.** Those above it, support staff and resellers below it are not under its rule. So somebody from above can always help.
- **Who may change them:** administrators of the company, and people above it who may manage users. Staff with `users:manage` are no administrators of their own company.
- **Nobody shuts themselves out:** a list without the own address is refused. That does not hold for people from above, who come from somewhere else. A network `/0` is refused.
- **The sign-in says "wrong network" only after the right password.** The history of sign-ins has it as `wrong_network`.
- Each change is in the audit log (`sign_in_rules.portal_changed`). If it was somebody from above, the administrators get an email.
- If the clock is wrong, no reminder goes out.

## Owners of mailboxes

Most people only have a mailbox. Whoever can choose its password can read all of it, so each way to do that is narrow (`crates/mailboxes/src/links.rs` and `recovery.rs`).

| Topic | Design |
|---|---|
| Links | 256 random bits, stored as SHA-256, in the URL fragment, once. Invitation 3 days, link into the mailbox and link to confirm 1 and 24 hours, undo 7 days, after a right code 15 minutes. A newer one ends the one before, and a new password ends all of them |
| Emails with a link | An invitation goes to an address that anybody may have typed. It has the names of the person, the company and the administrator, which customers write, so they are made plain words first: nothing in them becomes a link (`crates/mailboxes/src/words.rs`). An administrator is named only if he belongs to the company |
| Codes | 8 digits, 15 minutes, 5 tries. Only the browser that asked can use one: a random value in a `__Host-` cookie is part of the hash. So a code that the owner has asked for is worth nothing elsewhere. It does not help against somebody who asks himself and then gets the code out of the owner; the email warns of that |
| When a link is used | The state is read again under a lock: suspended, blocked for abuse, deleted, customer closed or unpaid, moving, help switched off. After a block for abuse only an invitation works that is newer than the block |
| Unknown addresses | The API only queues the request, and answers the same after the same 0.4 seconds, with a cookie as well. The worker looks up the mailbox |
| Private address | Named with a link that was sent into the mailbox, and confirmed at the new address. It cannot be on this platform: whoever lost the password could not read it either. If somebody used the mailbox before, it works only after 7 days. The mailbox, the address before and the administrators hear of it at once; the address before can take it back, and an administrator can remove it. While the company asks for two-step sign-in and it is not set up, nobody names or changes one with a link from the mailbox: an app password is enough to read that link, and the address would lead to a new password and then to two-step sign-in of the thief. An address then helps, and counts as a proof, only if it worked before the company began to ask, or if an administrator sent an invitation to it |
| A stolen mailbox | A new password from an administrator, or with an invitation, removes the private address: otherwise a person who has left gets a code and is in again. It stays if the administrator says so (`keep_recovery`), or if the invitation went to that very address. One that is younger than 30 days goes in any case: a thief may have set it |
| Mailboxes that open a portal | If mail to the sign-in address of a portal user reaches a mailbox, by an alias, a second domain, a shared mailbox, a list, a forwarding address or a catch-all, also one after the other, it gets no code. Otherwise the private address would also open the portal. A stranger is not told; an email into the mailbox says it |
| Emails that strangers cause | For each mailbox and day 3 from one network and 10 from all networks where its owner never signed in, and 5 from the others. So a stranger cannot use up those of the owner |
| Afterwards | App passwords end, two-step sign-in stays. Mailbox and private address are told, with the names of the shared mailboxes that open as well. Administrators get one email a day |

### Security of my mailbox

Two-step sign-in, app passwords and a new password have a page of ours (`/mailbox/security`, `crates/mailboxes/src/own_page.rs`), and the webmail and the mail server do not offer them: there a stolen password would be enough for all three. No person has the right to change these things at the mail server.

| Topic | Design |
|---|---|
| Sign-in | Address and password are checked by the mail server, with the address of the visitor: otherwise it would ban our own. Limits for the network, for the mailbox and for both together come before that. Strangers cannot use up what the owner needs: networks where the owner signed in before (a mail program, or the webmail in the mail log) have 20 tries a day of their own, each link has 10, and all others together 60. That is less than the 100 wrong passwords for one name after which the mail server shuts people out. Unknown address, wrong password, closed mailbox and wrong network get one answer, after at least a second. The cookie `__Host-rm_mailbox` lasts 15 minutes, and every change asks for the password again, and for a code |
| Setting it up | The password is not enough where the company asks for two-step sign-in, or where there is a private address: a link is needed too. It goes to the private address; without one into the mailbox, as long as that is not locked; after that only an administrator can give one. Whoever has two-step sign-in needs the code of the present app or a recovery code. For the seconds between the first code and the moment when the mail server has it, the password alone opens nothing here and changes nothing (`409`) |
| What is left | Before the time is over, and without a private address that counts, whoever has the password can also read the link in the mailbox. So can a thief. The owner and the administrators see it: the change is told, and the owner's own sign-ins end. And strangers who try 60 wrong passwords keep an owner out for a day who comes from a network that he never used; a link from an administrator helps |
| The secret | We make it and check the first code before the mail server gets it. Until then it is sealed with a key that only the API and the provisioning worker have (`RM__MAILBOXES__ENCRYPTION_KEYS`), for at most 15 minutes |
| Recovery codes | 10, each once, only their hashes are stored. One opens the page only together with the password, and then nothing is possible but a new set-up with a new password |
| App passwords | None while two-step sign-in is asked for and not set up. The mail server allows nobody to make one; the worker opens a place for one, the API makes it as the owner, and the worker closes the place and removes whatever else came meanwhile, also after a crash |
| Locked | The mail server has a second factor that nobody knows. A new password, a restore, a move or a hand-over does not open it, only the owner, an exemption or the end of the rule. Nothing is locked while the time is not sure |
| Until when | Each mailbox has its own date. The days begin with the rule, with a new mailbox, and with the first password that the owner chooses by an invitation: who comes after weeks finds them all. They begin again after the mailbox, its domain or its customer was suspended, if fewer than half are left, once as long as the rule lasts and not for one that was locked before. More often would be a way around the rule |
| Nobody is locked unprepared | Not before a reminder has left and a day has passed, not while the mailbox is suspended, and not while the API and the worker do not have the same key, because then nobody could set it up. Without a key the rule is refused. If no email leaves for a week, the rule counts nevertheless. Alarms: `MailboxKeyUnusable`, `OwnersNotReminded`. Reminders come once a day at most, also if an administrator asks for one; only the email that says "it is locked now" does not wait |
| A password by the administrator, never used | Nothing begins later here: nobody knows whether somebody has it. The list shows the mailbox among the missing or the locked ones, and a link from the administrator opens the page |
| Networks | At the main password and at every app password, checked by the mail server at each sign-in |

## Mailboxes with another address

The mail server checks the sign-in of a mailbox. After a new address the old one signs in as well, because it is an alias. Once an address is given away it signs in to nothing, and whoever gets it next has his own password: nothing of the mailbox before goes along, see [09](09-provisioning-workflow.md#another-address).

**Handed over to colleagues:** nobody signs in to the closed mailbox, not even its owner. If old mail is copied, the platform replaces the password by a random one that it does not keep, and app passwords end. So after taking the hand-over back, the owner needs a new password. **Two-step sign-in ends as well,** and nothing brings it back: until the owner sets it up again, the new password alone opens the mailbox. The emails about the hand-over and about the new password say so, with the address of the page; if an administrator sets the password, an email in the mailbox does.

All links and codes of the owner end with a hand-over, and none is made while it lasts: an administrator cannot set a password or invite either. The private address gets an email about it. Once the hand-over is taken back, it helps with a forgotten password again only if the old password still works and the address was 30 days old before the hand-over. Otherwise it goes, and the owner can name it again. For the seconds until the mail server has given the address back, no code and no link into the mailbox is sent, because it would still reach the colleagues.

## API keys

- A key acts for the person who made it, with the permissions chosen for it, and **never more than that person has at this moment**. If they are blocked, lose a permission or leave, the key follows at once.
- Never possible with a key: users, passwords of accounts, other keys, the mail queue, moving or closing customers and resellers, and everything that moves money. Reading wallets, invoices and subscriptions is possible.
- It expires after a year at most, and can be limited to networks. With `plans:assign` it must be, to at most /24 (/64 for IPv6) each: whoever has it gives plans and blocks companies. Those of [the company](#rules-of-a-company) count as well. At most 20 usable keys per person.
- People of resellers can always use keys, those of customers while a plan with API access is paid.
- Creating one needs a complete session, with the second factor where it is mandatory, and once more password and code. The owner gets an email, so that a key made by somebody else is noticed.
- Blocking a person, resetting their second factor, and every change of their password revoke all their keys for good. Before a change `GET /me` says how many, and afterwards the answer and an email do.
- **30 and 7 days before a key ends** its owner gets an email (`crates/auth/src/keys_ending.rs`), each once. Not for a key that was made for less time than that, and not while the clock may be wrong.
- The audit log names the key that was used.

## Keys

| Setting | Content | Who has it |
|---|---|---|
| `RM__AUTH__SIGNING_KEY` | Signs access tokens. Ed25519 private key, PKCS#8 in base64 | API |
| `RM__AUTH__PREVIOUS_PUBLIC_KEYS` | Public halves of former signing keys whose tokens still count. No secret | API |
| `RM__AUTH__ENCRYPTION_KEYS` | For the secrets of two-step sign-in. `id:base64`, comma-separated. The first encrypts, all decrypt | API |
| `RM__EMAILS__ENCRYPTION_KEYS` | For emails to users that wait to be sent; they hold links that sign a person in. And for the secret that signs [messages to the selling portal](19-selling-portal.md). The same form | API, and the notification, billing, monitoring and move workers |

- **Until version 0.9 there was one key for both,** and every worker that sends emails could read the secrets of two-step sign-in. Now the two settings must have no key and no name of a key in common, and a worker refuses to start with the settings of `auth`.
- **Upgrade from 0.9:** set `RM__EMAILS__ENCRYPTION_KEYS` to a new key (`scripts/dev-up.sh` does it). Leave `RM__AUTH__ENCRYPTION_KEYS` as it is. An email that waits with the old key is left alone by the notification worker. The API has both keys, gives it the new one within a minute, and it is sent.
- **The newest key for everything:** once a minute the API encrypts again what still has an older key. `resellermail-api renew-encryption` does it at once and says whether an older key is still needed. How to replace each key: [10](10-docker-deployment.md#replacing-secrets).

Losing the key of two-step sign-in means that everyone who uses it has to set it up again. Back it up apart from the database.

## Administrators

There is no default account. `resellermail-api create-admin <email>` prints a link to set the password. `resellermail-api reset-admin-mfa <email>` helps the last administrator who lost phone and recovery codes. `resellermail-api mfa-setup-code <email>` prints the code for the first setup of two-step sign-in, for a new system that cannot send emails yet. All need access to the server and are audited.

`MAILBOX_USER` is not a platform login: mailbox users authenticate against Stalwart. Portal features for them use Stalwart's own sign-in rather than a second copy of the password.

The API hashes mailbox passwords (Argon2id) at once. The hash waits in the database until the worker has given it to the mail server, and is then removed. See [09](09-provisioning-workflow.md).
