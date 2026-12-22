# 08. Stalwart integration

Pinned: **v1.3.2**, commit `afc56f6ed00d7cf58a03fff6d44afeff26f24ce4`. Checked against the tagged source, the official documentation and running servers.

## Interface

Management is JMAP (RFC 8620): `POST /jmap/` with capability `urn:stalwart:jmap` and objects such as `x:Domain` and `x:Account`. The OpenAPI file covers only sign-in, the schema, tokens and live streams. There is no REST endpoint for accounts.

| `MailEngine` method | Stalwart call |
|---|---|
| `health` | `x:Domain/query` with limit 1, which also proves the key works |
| `create_domain`, `find_domain` | `x:Domain/query`, `/get`, `/set` create |
| `get_domain_dns_records` | `x:Domain/get`, property `dnsZoneFile` |
| `delete_domain` | set DKIM to manual, destroy `x:DkimSignature` objects, destroy the domain |
| `create_account` | `x:Account/set` create, `@type: User` |
| `update_account` | patch `description`, `quotas/maxDiskQuota` |
| `set_aliases` | replace `aliases` |
| `reset_password` | patch `credentials/<slot>/secret` |
| `suspend_account`, `restore_account` | `permissions.disabledPermissions` |
| `get_account_usage` | `usedDiskQuota` and `quotas` |
| `delete_account` | `x:Account/set` destroy |

`verify_domain` from the blueprint is not here: proving that a customer owns a domain is our DNS logic (Phase 4), not a Stalwart operation.

## Behaviour that shapes the design

- **Errors come on three levels:** HTTP status, a method-level `error`, and per-object `notCreated`/`notUpdated`/`notDestroyed` inside HTTP 200. The client checks all three.
- **Lists are objects** keyed by position (`{"0": ...}`). Arrays are refused.
- **Creation is not idempotent**, but a duplicate returns `primaryKeyViolation` with the existing ID. The engine looks up, creates, and looks up again when the answer was lost.
- **Ownership marker.** The domain's `description` holds `resellermail:<platform domain ID>`. A retry recognises its own domain; a domain with another marker is a conflict and is never touched.
- **Suspension has no flag.** `AccessBlocked` disables `authenticate` and `emailSend`. `FullyBlocked` also disables `emailReceive`. Other permission changes on the account are kept.
- **A fully blocked mailbox bounces mail.** The server accepts the message from an authenticated sender, then returns a permanent failure. That mail is lost to the recipient.
- **DKIM keys appear moments after the domain**, first Ed25519, then RSA, and sign immediately. Read the DNS records right after creation and one key is missing, so Phase 4 must wait for both before showing records to a customer. Until the customer publishes them, receivers see failing signatures. Sending should stay blocked until DNS is verified.
- **The proposed DMARC policy is `p=reject`.** That is harsh for a domain that also sends through other services. Phase 4 should propose `p=none` first.
- **Deleting an account is final** in the Community edition. Retention happens on our side, before the call.
- **Domain names** must end in a public suffix or a reserved name such as `.test`. International names must be given in punycode.

## Credential

`scripts/stalwart_bootstrap.py` creates a service account and an API key in `Replace` mode with the User role's permissions plus `sysDomain*`, `sysAccount*` and `sysDkimSignature*`. Stalwart only lets a caller manage accounts whose permissions the caller holds. As a result the key **cannot create or change administrators, or read server settings**; `scripts/test-environment.sh` checks this.

After a Stalwart upgrade that adds User permissions, the key must be reissued, or it can no longer manage mailboxes. Forwarding rules and app passwords act on behalf of a user and would need `impersonate`, which opens every mailbox. That needs its own decision in Phase 5.

## Licence

The official image compiles in code under the proprietary Stalwart Enterprise License, inactive without a key. We build with `--no-default-features` and without `enterprise`, and the build fails if any dependency turns it on. The resolved feature list is in the image at `/usr/share/doc/stalwart/build-features.txt`.

Upstream does not publish or test this variant as its main image, so every upgrade must pass our live test. The AGPL still applies: users who interact with the server over a network must be able to obtain its source. **Needs legal review before launch.**

## Upgrades

Change version, commit and, if needed, the Rust image in the Dockerfile (upstream declares no minimum; v1.3.2 needs Rust 1.98) → build → `scripts/test-live.sh` → staging node → backup → production, one node at a time.
