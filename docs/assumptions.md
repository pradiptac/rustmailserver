# Assumptions and open questions

## Confirmed in this phase

| Assumption | Result |
|---|---|
| Domains and accounts can be managed through a supported API | Yes, JMAP |
| Quota, aliases, password reset, suspension and usage work in Community | Yes, live test |
| A restricted key is enough | Yes; it cannot create administrators |
| Stored mail survives a suspension | Yes, live test |

## To be verified

| Assumption | How | Phase |
|---|---|---|
| Forwarding can be managed without the `impersonate` permission | Test `x:MailRule` and Sieve; otherwise a second key used only by that job | 3 |
| Outbound limits per account work in Community | Test `x:MtaOutboundThrottle` and `x:MtaQueueQuota` | 5 |
| The queue can be watched through `x:QueuedMessage` | Test with the restricted key plus read access | 3 |
| A domain can move between nodes without losing mail | Trial with Stalwart's migration tooling | 8 |
| PostgreSQL as mail store is fast enough | Load test with realistic mailboxes; compare RocksDB | before 8 |
| An existing JMAP webmail works with this version | Trial of candidates | 7 |

## Decisions needed from the business

| Question | Needed by |
|---|---|
| Days between the two stages of a billing suspension | 5 |
| Days a deleted mailbox is kept | 5 |
| Move basic outbound limits to Phase 5? | 5 |
| GST details: registration, place of supply, invoice series; does the platform bill end customers or only resellers? | 6 |
| Depth of the hierarchy: is master → reseller → customer final? | 2 |
| Domain and hosting provider for the first real mail server, port 25 open | 4 |
| Legal review of AGPL obligations | before launch |
