# 08. Stalwart integration

Pinned: **v1.3.2**, commit `afc56f6ed00d7cf58a03fff6d44afeff26f24ce4`. Checked against the tagged source, the official documentation and running servers.

## Interface

Management is JMAP (RFC 8620): `POST /jmap/` with capability `urn:stalwart:jmap` and objects such as `x:Domain` and `x:Account`. The OpenAPI file covers only sign-in, the schema, tokens and live streams. There is no REST endpoint for accounts.

| `MailEngine` method | Stalwart call |
|---|---|
| `health` | `x:Domain/query` with limit 1, which also proves the key works |
| `create_domain`, `find_domain` | `x:Domain/query`, `/get`, `/set` create |
| `get_domain_dns_records` | `x:Domain/get`, property `dnsZoneFile` |
| `set_domain_enabled` | patch `isEnabled` |
| `delete_domain` | destroy the domain; if only `x:DkimSignature` objects are left, set DKIM to manual, destroy them and try again |
| `create_account` | `x:Account/set` create, `@type: User` |
| `update_account` | patch `description`, `quotas/maxDiskQuota` |
| `set_aliases` | replace `aliases` |
| `reset_password` | patch `credentials/<slot>/secret` |
| `suspend_account`, `restore_account` | `permissions.disabledPermissions` |
| `get_account_usage` | `usedDiskQuota` and `quotas` |
| `delete_account` | `x:Account/set` destroy |
| `create_forwarder`, `get_forwarder`, `set_forwarder_destinations`, `delete_forwarder` | `x:MailingList/set`, `/get`; `recipients` is a set of addresses |

| `MailQueue` method | Stalwart call |
|---|---|
| `queue_length` | `x:QueuedMessage/query` with `calculateTotal`; also the health check of the monitoring worker |
| `queued_messages` | `x:QueuedMessage/query` sorted by `due`, then `/get` without `blobId`. The server's filter compares the case, so it only finds the domain and the engine compares the rest |
| `retry_message` | patch `nextRetry` to now |
| `cancel_message` | `x:QueuedMessage/set` destroy |

`verify_domain` from the blueprint is not here: proving that a customer owns a domain is our DNS logic (crate `dns`), not a Stalwart operation.

## Behaviour that shapes the design

- **Errors come on three levels:** HTTP status, a method-level `error`, and per-object `notCreated`/`notUpdated`/`notDestroyed` inside HTTP 200. The client checks all three.
- **Lists are objects** keyed by position (`{"0": ...}`). Arrays are refused.
- **Creation is not idempotent**, but a duplicate returns `primaryKeyViolation` with the existing ID. The engine looks up, creates, and looks up again when the answer was lost. Forwarding addresses cannot be searched exactly, so there the engine uses the ID in the refusal.
- **Ownership marker.** The `description` of a domain or forwarding address holds `resellermail:<platform ID>`. A retry recognises its own object; one with another marker is a conflict and is never touched.
- **Suspension has no flag.** `AccessBlocked` disables `authenticate` and `emailSend`. `FullyBlocked` also disables `emailReceive`. Other permission changes on the account are kept.
- **A fully blocked mailbox bounces mail.** The server accepts the message from an authenticated sender, then returns a permanent failure. That mail is lost to the recipient.
- **A disabled domain** (`isEnabled: false`, shown on a running server): nobody in it can sign in or send, outside senders get `550 5.7.1 Relay not allowed`, and stored mail is kept and back after enabling. Mail from other customers on the same server is accepted and then sent to the domain's public MX. That is this server again, so it should be refused there; **to be proven on the first real mail server**, because development sends outside mail to Mailpit.
- **DKIM keys appear moments after the domain**, first Ed25519, then RSA, and sign immediately. Read the DNS records right after creation and one key is missing, so the worker waits for both before a customer sees the records. Until the customer publishes them, receivers see failing signatures. Phase 5 should block sending until DNS is verified.
- **DKIM keys are not replaced by themselves.** Stalwart does that every 90 days only when it publishes DNS itself, which we do not use. Published records stay valid.
- **We propose softer policies than the server.** It suggests SPF `-all` and DMARC `p=reject`, which loses mail of a domain that also sends through other services. Customers get `v=spf1 mx ~all` and `v=DMARC1; p=none`, and any valid DMARC policy of their own counts as right.
- **Deleting an account is final** in the Community edition. Retention happens on our side, before the call.
- **Settings such as routes** take effect when the server restarts.
- **Five messages per second** are accepted from one IP address; beyond that the server closes the connection. A webmail server (Phase 7) sends for everyone from one address and needs its own rule.
- **Domain names** must end in a public suffix or a reserved name such as `.test`. International names must be given in punycode.

## Forwarding

Administrators get **forwarding addresses**: an address without a mailbox that passes mail on to several others, here or outside. Forwarding from inside a mailbox, with or without a copy, is a rule of its owner (`x:MailRule`). Setting it for someone else needs `impersonate`, which opens every mailbox, so we do not do it: owners set it themselves after signing in (Phase 7).

Shown by the live test:

- The sender is not rewritten. SPF therefore fails at an outside destination. The sender's DKIM signature is still on the message (the test checks that it is there, not that it verifies). Without a valid one, strict receivers may refuse the mail.
- Forwarded mail uses the reputation of our IP address. Customers get forwarding in Phase 5, together with limits.
- An address belongs to one mailbox, alias or forwarding address; the server refuses a second use.

## Queue

- A message with several recipients is one queue entry. A retry delivers only to those still missing.
- Cancelling is final, and the sender is **not** told.
- While a message is being delivered it is locked; the engine reports `Busy`.
- Mail for a full mailbox waits in the queue and stays there when the mailbox is deleted. Phase 5 must cancel it when it deletes a mailbox.

## Credentials

`scripts/stalwart_bootstrap.py` creates a service account with three API keys in `Replace` mode. `scripts/test-environment.sh` checks their limits, and that no other container holds them.

| Key | Permissions | Held by |
|---|---|---|
| `STALWART_API_KEY` | User role plus `sysDomain*`, `sysAccount*`, `sysDkimSignature*`, `sysMailingList*` | Provisioning worker |
| `STALWART_QUEUE_KEY` | `sysQueuedMessage*` | API |
| `STALWART_MONITOR_KEY` | `sysQueuedMessageQuery`: counts messages, also those of a given sender or recipient | Monitoring worker |

Stalwart only lets a caller manage accounts whose permissions the caller holds. As a result the first key **cannot create or change administrators, or read server settings**. It cannot open a mailbox directly either, but it can set a new password for one, so it must be guarded like a master key. That is why the API does not have it: what a user asks for goes through the database to the worker.

**Whoever may read queue entries may also download the waiting messages.** Stalwart has one permission for both (`BlobClass::Queued` in `crates/jmap/src/blob/download.rs`, confirmed on a running server). That is why the queue has a key of its own, which only the API holds. The engine never asks for the content or its ID.

**The monitoring key cannot read an entry, but whoever holds it can guess addresses.** The server counts messages that contain a given text in an address, so repeated questions reveal who writes to whom. Stalwart has no narrower permission, and the Community edition does not report the queue length in its metrics.

**The provisioning key can create further keys** with at most its own rights. It cannot do without that permission: the server then refuses to create mailboxes. `create-keys` therefore removes every key and app password of the service account, not only its own three, so that nothing made with a stolen key survives.

After a Stalwart upgrade that adds User permissions, the key must be reissued, or it can no longer manage mailboxes. `dev-up.sh` issues all three together and renews them when one is missing. App passwords act on behalf of a user and would also need `impersonate`; they stay with the owner.

## Licence

The official image compiles in code under the proprietary Stalwart Enterprise License, inactive without a key. We build with `--no-default-features` and without `enterprise`, and the build fails if any dependency turns it on. The resolved feature list is in the image at `/usr/share/doc/stalwart/build-features.txt`.

Upstream does not publish or test this variant as its main image, so every upgrade must pass our live test. The AGPL still applies: users who interact with the server over a network must be able to obtain its source. **Needs legal review before launch.**

## Upgrades

Change version, commit and, if needed, the Rust image in the Dockerfile (upstream declares no minimum; v1.3.2 needs Rust 1.98) → build → `scripts/test-live.sh` → staging node → backup → production, one node at a time.
