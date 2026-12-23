# 12. Development plan

| Phase | Content | Acceptance |
|---|---|---|
| 0 | Foundation, plus the provisioning proof from Phase 3 | Services healthy; live test passes |
| 1 | Authentication, RBAC, audit, account emails, sign-in screens | Route matrix: no cross-tenant access |
| 2 | Resellers, customers, moving customers, staff permissions, cancelling invitations. API only | Same matrix over the hierarchy |
| 3 | Rest of the mail engine: queue and node health, forwarding decision | Live tests |
| 4 | Domains, DNS, Cloudflare | A real domain verified |
| 5 | Mailboxes, jobs, reconciliation, basic outbound limits | Lifecycle through the API; worker killed mid-job |
| 6 | Billing, wallet, Razorpay | Concurrency and repeated webhooks |
| 7 | Portals with daisyUI | Every screen uses a real endpoint |
| 8 | Several nodes, migration | Domains on different nodes; migration without loss |
| 9 | Monitoring, backup, abuse | Documented recovery test |
| 10 | Hardening | No open critical issue |

Each phase starts with a plan and ends with a report of changes, test results and open issues.

**Status:** Phases 0 to 3 are approved. Phase 4 is implemented, awaiting review. **Its acceptance test is still open:** no real domain has been verified yet, because that needs a Cloudflare token. Shown for real so far: lookups at both DNS services, and Cloudflare refusing an invalid token. Everything else at Cloudflare is tested against a simulated server only.

## Notes for later phases

| Phase | Note |
|---|---|
| 5 | **Open from Phase 4**, at the latest with the first real mail server: add a real domain, prove it, publish its records at Cloudflare, and see all of them `verified` |
| 5 | Forwarding addresses need limits on destinations before customers get them, see [08](08-stalwart-integration.md#forwarding) |
| 5 | First real mail server: prove that mail from other customers to a suspended domain comes back with 550, and receive mail through the published records |
| 5 | Block sending until the DNS records of a domain are right |
| 5 | Refuse to delete a domain that still has mailboxes; today only the mail server refuses, and the domain stays in `deleting` |
| 5 | Deleting a mailbox must also cancel mail that waits for it |
| 7 | Webmail sends from one IP address and hits the server's limit of five messages per second |
| 5, 6 | Define what a suspension does to mail. Today suspending a customer or reseller stops sign-in to the platform only; its reason is stored. A single domain can be suspended with effect on mail |
| 6 | Moving a customer must also settle wallet, prices and subscription. Today it changes only the owner, so this phase has to extend or restrict it |
| 7 | Reseller settings: the row policy lets nobody write their own reseller, so changing own contact data needs a deliberate exception |

## Differences from the blueprint

| Blueprint | Here | Why |
|---|---|---|
| Stalwart in Phase 3 | Core operations proven in Phase 0 | Approved: riskiest assumption first |
| shadcn/ui | daisyUI | Product decision |
| One `stalwart_mail` database | One per node | Independent nodes cannot share one |
| `MailEngine::verify_domain` | Crate `dns` | Not a mail-server operation |
| All crates at once | With their phase | No empty crates |
| Prices, credit limits and GST data with resellers | Phase 6 | They need the wallet |
| Official Stalwart image | Own AGPL-only build | Approved |
| A user can hold several roles | One home tenant, one role | One answer to "who owns this user" |
| Notifications in Phase 9 | Account emails in Phase 1 | Invitations and resets need them |
| API keys in Phase 1 | Phase 5 (**proposal**) | Nothing to automate before mailboxes |
| Management screens with resellers and customers | Phase 7 | Phase 2 is API only |
| Changing one's email address | Phase 7 (**proposal**) | Accepting the invitation proves the address |
| Abuse limits in Phase 9 | Basic limits in Phase 5 (**proposal**) | Protects the IP address before launch |
