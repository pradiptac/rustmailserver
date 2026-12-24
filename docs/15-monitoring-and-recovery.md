# 15. Monitoring and recovery

## Alarms

Prometheus collects figures from every process, and the Alertmanager tells people by email and Telegram. Neither needs the platform or its database, so they also work while those are down. The platform keeps a history (`GET /service-alerts`), which is only for looking back.

| Urgent: email and Telegram | Important: email |
|---|---|
| Mail server, database, Redis, API or a worker down | Mail queue growing, storage or disk above 80% |
| Books of a wallet differ | Razorpay refuses the key, a payment notification was given up |
| A move is stuck after the redirection | A mailbox is missing on the mail server |
| A mail server shows password hashes | Emails of the platform fail, a job fails repeatedly |
| No good backup for 26 hours, log older than 15 minutes, gap in the log, failed test restore | No test restore for more than eight days, backup storage above 80% |
| A database went back in time | Moves wait for a decision after a restore |
| One of our addresses is on a blocklist, a mail server reports no events | Mailbox blocked for sending, spam complaint |
| | A certificate ends within 14 days |

- **Each alarm says what to do first.** A second message tells when it is over.
- **What only follows from another alarm stays quiet:** while the platform database is down, nobody hears about each job that fails because of it. In the rules, an alarm with `causes: <word>` hides those with the same word in `hidden_by`.
- **A mail server in planned maintenance** raises no alarm.
- **If the whole machine is gone,** nothing there can send. The Alertmanager therefore calls an address outside every minute (`ALERT_WATCHDOG_URL`). Use a service that calls you when these calls stop.

| Setting in `.env` | Meaning |
|---|---|
| `ALERT_EMAIL_TO`, `ALERT_EMAIL_HOST`, `ALERT_EMAIL_USERNAME`, `ALERT_EMAIL_PASSWORD` | Must not be one of our own mail servers |
| `ALERT_TELEGRAM_TOKEN`, `ALERT_TELEGRAM_CHAT` | Bot and group |
| `ALERT_WATCHDOG_URL` | Outside service, see above |
| `ALERT_REPEAT` | How often an open alarm is repeated |
| `MONITOR_HOSTS` | Machines whose processor, memory and disk are watched |

After a change, run `scripts/dev-up.sh` again. It warns if nobody would be told.

**To know:** a mail server that is down is reported after about two and a half minutes. "Over" comes two to four minutes late for alarms that explain others, on purpose. Without a capacity in the admin portal, there is no alarm about the storage of a mail server.

### Checking

```bash
scripts/test-alerts.sh
```

checks every rule without starting anything: that it raises its alarm, and that it stays quiet when all is well.

```bash
python3 scripts/test-monitoring.py
```

breaks the running development system on purpose and waits for the messages in a test mailbox and at a simulated Telegram.

## Figures

Grafana has dashboards for servers, databases, queues, delivery, sign-ins and jobs. It is internal: never publish it. The admin portal shows the most important figures itself and does not need Grafana.

## One mailbox

If somebody deleted mail by accident, it can come back without touching anything else:

```bash
scripts/restore-mailbox.sh anna@example.com --to "2026-12-24 14:05:00" --reason "Deleted by mistake, ticket 123" --by admin@example.com
```

The time is UTC and must be before the mistake. `--newest` takes the last moment in the backup. The customer can read the reason in the audit log.

- **It only adds.** What the mailbox had at that moment and has nowhere any more comes into the folder "Restored", with the old folders below it. The temporary key for it can neither change nor delete mail.
- **If it fails, start it again.** It adds nothing twice.
- **How it works:** the mail server of that moment runs a second time beside the real one, on data of its own. It has no way out, so it cannot send old mail again. It is removed at the end. If the machine stops in between, this copy with everybody's mail stays until the next start of the command: so start it again, even if you no longer need the mail.
- **It needs** Docker 28 or newer, the keys of the move worker (`.env.move`), and disk space for the backup of the whole mail server plus a fifth plus 2 GB. The time depends on the size of the server, not of the mailbox.
- **It refuses** aliases, blocked mailboxes, mailboxes that encrypt their mail, mail of an earlier owner of the address, and a mailbox without enough room. While a move is planned or running, it waits for the end of the move.
- **Not brought back:** contacts, calendars and files.

`scripts/test-restore-mailbox.sh` tests it with real mail on a system of its own.

