# Assumptions and open questions

## Confirmed

| Assumption | Result |
|---|---|
| Domains and accounts can be managed through a supported API | Yes, JMAP |
| Quota, aliases, password reset, suspension and usage work in Community | Yes, live test |
| A restricted key is enough | Yes; it cannot create administrators |
| Stored mail survives a suspension | Yes, live test |
| Forwarding works without the `impersonate` permission | Yes for forwarding addresses, live test. Rules inside a mailbox need it; decided: only the owner sets them |
| The queue can be watched, retried and cancelled | Yes, live test. A key that may read entries can also read the messages, so it is separate |
| A single domain can be switched off without losing mail | Yes, on the running server. Mail from other customers of the same server to it still has to be proven on the real one |
| DKIM keys stay valid once published | Yes: the source replaces them only with automatic DNS, which we do not use |
| Depth of the hierarchy | Decided: platform → master → reseller → customer |

## To be verified

| Assumption | How | Phase |
|---|---|---|
| Outbound limits per account work in Community | Test `x:MtaOutboundThrottle` and `x:MtaQueueQuota` | 5 |
| A domain can move between nodes without losing mail | Trial with Stalwart's migration tooling | 8 |
| PostgreSQL as mail store is fast enough | Load test with realistic mailboxes; compare RocksDB | before 8 |
| An existing JMAP webmail works with this version | Trial of candidates | 7 |

## Decided

| Question | Answer |
|---|---|
| Cloudflare token of a customer | Used for one request, never stored. Records are replaced only after a preview and consent |

## Decisions needed from the business

| Question | Needed by |
|---|---|
| Days between the two stages of a billing suspension | 5 |
| Days a deleted mailbox is kept | 5 |
| Move basic outbound limits to Phase 5? | 5 |
| GST details: registration, place of supply, invoice series; does the platform bill end customers or only resellers? | 6 |
| Domain and hosting provider for the first real mail server, port 25 open | 5 |
| Service that sends the platform's own emails | before the first external user |
| Legal review of AGPL obligations | before launch |
