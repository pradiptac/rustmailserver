# 15. Monitoring and recovery

## Alarms

Prometheus collects figures from every process, and the Alertmanager tells people by email and Telegram. Neither needs the platform or its database, so they also work while those are down. The platform keeps a history (`GET /service-alerts`), which is only for looking back.

| Urgent: email and Telegram | Important: email |
|---|---|
| Mail server, database, Redis, API or a worker down | Mail queue growing, storage or disk above 80% |
| Books of a wallet differ | Razorpay refuses the key, a payment notification was given up |
| A move is stuck after the redirection | A mailbox is missing on the mail server |
| A mail server shows password hashes | Emails of the platform fail or the provider refuses all of them, a job fails repeatedly |
| No good backup for 26 hours, log older than 15 minutes, gap in the log, failed test restore | No test restore for more than eight days, backup storage above 80% |
| A database went back in time | Moves wait for a decision after a restore, imports of old mail stand still |
| The clock jumped, or everything was off for more than a day | |
| One of our addresses is on a blocklist, a mail server reports no events | Mailbox blocked for sending, spam complaint |
| The proxy does not answer, or shows a certificate that browsers refuse | A certificate of a mail server or of the portals ends within 14 days |

- **Each alarm says what to do first.** A second message tells when it is over.
- **What only follows from another alarm stays quiet:** while the platform database is down, nobody hears about each job that fails because of it. In the rules, an alarm with `causes: <word>` hides those with the same word in `hidden_by`.
- **A mail server in planned maintenance** raises no alarm.
- **If the whole machine is gone,** nothing there can send. The Alertmanager therefore calls an address outside every minute (`ALERT_WATCHDOG_URL`). Use a service that calls you when these calls stop.
- **For portals and webmail, only the way in has an alarm:** `PortalsUnreachable` and `PortalCertificate`, about Traefik and its certificate, in production only. **If a portal, the webmail or HAProxy itself is away, no alarm comes.** So the same service must open these addresses every minute and call you if one does not answer: the sign-in pages of the admin, reseller and customer portal, and the webmail. From outside it also sees faults of the network.

| Setting in `.env` | Meaning |
|---|---|
| `ALERT_EMAIL_TO`, `ALERT_EMAIL_HOST`, `ALERT_EMAIL_USERNAME`, `ALERT_EMAIL_PASSWORD` | Must not be one of our own mail servers |
| `ALERT_TELEGRAM_TOKEN`, `ALERT_TELEGRAM_CHAT` | Bot and group |
| `ALERT_WATCHDOG_URL` | Outside service, see above. It also watches the portals and the webmail; that is set there, not here |
| `ALERT_REPEAT` | How often an open alarm is repeated |
| `MONITOR_HOSTS` | Machines whose processor, memory and disk are watched |

After a change: `scripts/deploy.sh apply` (in development `scripts/dev-up.sh`). It warns if nobody would be told.

**To know:** a mail server that is down is reported after about two and a half minutes. "Over" comes two to four minutes late for alarms that explain others, on purpose. Without a capacity in the admin portal, there is no alarm about the storage of a mail server.

### Checking

**In production,** once after the installation and after every change of these settings: `docker compose stop redis`. Within a few minutes an urgent alarm must come by email and by Telegram. Then `docker compose start redis`, and "over" must come too. People can work all the time.

**In development** two scripts do it, which are not on a production server:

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

## What users notice when a single part fails

Measured with `scripts/test-failover.sh`. All the time people send and read mail, order mailboxes, sign in and invite others, while one part after the other is killed, stopped or hangs. Afterwards every message, mailbox and invitation is counted: **each was there, and once,** unless the table says otherwise. The times are those of a small machine with little mail. Last complete run: 2 January 2027, version 0.14.0, all parts passed.

| What fails | What users notice | Alarm after | When it is back |
|---|---|---|---|
| PostgreSQL of the platform, killed | Portals: at most 1 second | none | By itself |
| the same, stopped or hangs | No portal, no sign-in, no order. **Mail works** | `DatabaseDown`, 1.5 min | Everything within 30 s |
| Redis, killed, stopped or hangs | Nothing. Limits are half as high | `RedisDown`, 1.5 min | By itself |
| Mail server, killed | Mail programs: 2 seconds | none | By itself |
| the same, stopped or hangs | No mail program works. **Portals work;** orders wait | `MailServerDown`, 3 min | Waiting orders within 2.5 min |
| PostgreSQL of a mail server, killed | Mail programs: 2 to 4 seconds | none | By itself |
| the same, stopped or hangs | No mail program works. Portals work, orders wait. Mail programs show "temporary failure", not a wrong password | `MailDatabaseDown`: stopped 1.5 min, hangs 3.5 min | Within 1.5 min |
| A worker, killed 6 times | Nothing | none | By itself. Its work goes on within 2 min |
| A worker, stopped or hangs | Orders, emails or figures wait | `ProcessDown` or `MonitoringWorkerDown`, 2.5 min | Within 1 min |
| API, killed 6 times in 26 s | Portals: errors while it starts, a few seconds each time | none | By itself |
| the same, stopped or hangs | No portal works, no sign-in. **Mail works** | `ApiDown`, 1.5 min | At once |
| Traefik, stopped | Webmail away, in production also all portals. Mail programs work | In production `PortalsUnreachable`, 6 min. In development none | At once |
| Traefik lost its certificate | Browsers refuse all portals and the webmail. Mail programs work | `PortalCertificate`, 11 min | It **does not** come back by itself, see [10](10-docker-deployment.md#the-proxy-lost-its-certificate) |
| HAProxy, stopped | The webmail opens but shows no mail | **none** | At once |
| Webmail or a portal, stopped | Only this one is away | **none,** only the outside service | At once |
| One of these four, killed | 3 to 8 seconds | none | By itself |
| Email provider of the platform, stopped, hangs or too busy | Invitations and links come late | `EmailsFailing`: five late emails after 16 min, a single one after 65 min | All within 1 min after 90 s |
| the same, refuses every address | The same | `EmailProviderRefuses`, 11 min | All within 10 min after 11 min |
| DNS server | Mail to outside waits. Inside, mail works | none | It leaves by itself, once |
| Backup storage | Nothing | `BackupLogLate`, 17 min | The log is handed over within 3 min, without a gap |
| Prometheus and Alertmanager | Nothing, **but no alarm comes** | only by the outside service | By itself |
| Disk of the platform's database, full | At first nothing, then no sign-in and no order: "internal error". Mail works | `DiskFilling`, long before | By itself as soon as there is room |
| Disk of a mail server's database, full | Sending says "try again", reading works. As soon as its log needs a new file, the database stops, and no mail program works | `DiskFilling`, long before. Then `MailServerDown` | By itself, within 3 min after there is room |
| Disk of the mail server itself, full | Nothing in 2 minutes. Mail is in the database | `DiskFilling`, long before | By itself |
| `/tmp` full in every container | Webmail: 2 to 13 seconds | none | By itself |
| Clock of one process 10 minutes wrong | API: everybody signs in again, and once more when it is right again. Others: nothing | none | By itself |
| Everything killed at once, then started | Everything away for 15 to 60 seconds, the webmail longest | none | By itself, in any order. All work done within 1 min |

**The two alarms about Traefik in production** were measured with the settings of production, but only with Traefik, the monitoring worker, Prometheus and a simulated authority.

**Two at once:** with two of every worker nothing is done twice. With two APIs, one of them killed again and again, a sign-in at one is good at the other. In production there is one of each; the test shows that it does no harm if a second one runs for a moment.

**Not tried:** a real power cut: every process was killed at once, but the disk kept what it had taken. The resolver of production (Unbound) and its certificates while mail flows: only that Unbound starts and stops within its limits. The DNS server of the test stands for it. A mail server that is damaged but answers. The times of the alarms about backups, full disks and late emails are those of the rules (`scripts/test-alerts.sh`), not measured here.

### What to do

First always `scripts/deploy.sh status`, `df -h` and `docker compose logs --tail 100 <part>`. A part that ended by itself is started again by Docker at once. So an alarm mostly means that it cannot start, or hangs.

| Part | In this order |
|---|---|
| `postgres` | Read its log. Full disk: see below. Hangs: `docker compose restart postgres`. The rest comes back by itself. If the files are damaged: [recovery](#recovery) |
| `mail-postgres` | The same. The mail server finds it again by itself |
| `redis` | Not in a hurry: everything works, only every limit is half as high. `docker compose restart redis` |
| `stalwart` | See that `monitoring-worker` runs, then `docker compose restart stalwart`. Other servers keep their mail for days |
| A worker | `docker compose restart <worker>`. Work that was begun is done again, not twice |
| `proxy` | `docker compose restart proxy`. If browsers warn about the certificate: [10](10-docker-deployment.md#the-proxy-lost-its-certificate) |
| `api`, a portal, `webmail`, `webmail-gateway` | `docker compose restart <part>` |
| Backup storage | Look at the provider of the storage. The databases keep their log until it answers and **need disk space for that**. Afterwards: `docker compose exec backup-platform backup.sh log_check` |
| `prometheus`, `alertmanager` | Nobody is warned meanwhile, except by the service that waits for the watchdog. `docker compose restart prometheus alertmanager` |
| Email provider | Read its answer in the log of `notification-worker`. Emails wait for a day and leave by themselves, see below |
| `resolver` | `docker compose restart resolver`. Mail to outside waits in the queue |
| The whole machine | Start it. Everything starts by itself, in any order. Then `scripts/deploy.sh status` |
| A full disk | See [below](#a-full-disk) |
| A wrong clock | `timedatectl`, then see [below](#a-wrong-clock) |

### A full disk

Make room, in this order. **Never delete a volume.** A database that stopped starts by itself as soon as there is room.

1. **Old data of a restore.** It is as large as the database. `docker compose exec DATABASE sh -c 'du -sh /var/lib/postgresql/18/docker.before-*'` shows it, with `postgres`, `mail-postgres` or `mail-postgres2` as DATABASE. In the first week after the restore leave it, and during a restore delete none at all. After that: `docker compose exec DATABASE rm -r /var/lib/postgresql/18/docker.before-...` with the full name of the folder. If the database does not run, begin with step 2.
2. **Images of old versions.** `docker images` lists them. Delete them by name with `docker rmi`, but keep those of the version before: `rollback` needs them.
3. **The log of a database** grows while the backup storage does not answer. Repair the storage, never delete the log.
4. Then enlarge the disk.

### A wrong clock

With a clock that is a month ahead, everything looks old and every bill due. So when it jumps by more than a day, `ClockJumped` comes, and **for three days nothing happens only because time has passed:**

- **Nothing is destroyed** because of its age: no deleted mailbox, no old copy after a move, no old record.
- **No email is given up.** Those with a link that seems to have ended wait too.
- **Nobody pays, and nobody is blocked:** no renewal, no monthly invoice, no reminder, no end of a cancelled subscription or an unpaid order.

What a person does counts at once, as always: orders, payments, and destroying something for good. An unpaid subscription goes on as soon as the money is there. Afterwards everything is made up for once, and for the right days.

The same happens when everything was off for more than a day, or a backup older than a day was restored. The platform cannot tell these apart. **An outage of some hours stops nothing.** So a clock that is wrong by less than a day is not noticed here: `scripts/doctor.sh` checks that the machine keeps its time right.

1. Compare `timedatectl` with a clock that is right. `timedatectl set-ntp true` keeps it right.
2. **It was wrong:** once it is right, the alarm ends within two minutes, and the waiting too.
3. **It is right:** do nothing, or end the waiting. The reason goes into the audit log:

   ```bash
   docker compose exec provisioning-worker resellermail-provisioning-worker \
     confirm-clock --reason "Anna compared it with her phone"
   ```

   It shows the time that it confirms. It refuses if no worker has looked at the clock within the last five minutes.

**Set it right within three days.** After that the platform takes the new time for the real one. Did it take longer? Then set it right and run `confirm-clock`. Without it, records with a time that has not come yet stay for three more days, because perhaps the clock is behind now.

**What was written with a time that is ahead** is put right within some minutes: work that was put off goes on, a check of a mail server from the future is deleted, a backup counts as made now. What waits on purpose goes on waiting: deleted mailboxes, planned moves, paid periods, what is held after a restore. Usage that was counted for a day in the future stays, because nobody can delete it.

**Prometheus** measures on, and the alarms come. But Grafana counts no open alarms until the time that was written has come. To see them at once, remove the history. Its charts begin anew then:

```bash
docker compose rm -sf prometheus
docker volume rm resellermail_prometheus
docker compose up -d prometheus
```

What the waiting does not cover:

- **Trash and junk folders.** The mail server itself empties them of what is older than 30 days, each night and by its own clock. Bring such mail back from a [backup](#one-mailbox).
- **Dates.** What a person orders or pays meanwhile gets the wrong date: the period, and the invoice. Look at the orders and documents of that time.
- **Moves to another server** begin when the clock says so.
- **The alarm itself.** With a clock that is months off, no certificate counts as valid, so perhaps no email leaves. Then the service behind `ALERT_WATCHDOG_URL` calls you.

API keys and links that seemed to have ended work again once the clock is right. People may have to sign in again. A mailbox that somebody deleted meanwhile has a wrong date for its end: delete it again, for good, or restore it.

### Emails of the platform

Invitations, links for a new password and notices are tried for at least 24 hours, with pauses that grow to 15 minutes.

- **A link that ended is not sent.** Most work for half an hour only. The alarm `EmailsFailing` comes then, and the person has to ask again.
- **One address that is wrong** is given up as soon as the provider takes others. That is no alarm.
- **If the provider refuses every address,** they all wait, and `EmailProviderRefuses` comes. Mostly our account or sender is blocked there.
- **A given-up email cannot be sent again:** its content is erased on purpose, because it can sign somebody in. Invite the person again, or let them ask for a new link.
- **Twice:** if the worker is killed in the second in which the provider takes an email, it comes twice. Both have the same `Message-ID`, so many mail programs show one.

### Messages to the selling portal

Only if [another portal sells](19-selling-portal.md). The alarm `SellingPortalNotTold` comes when messages wait for more than an hour, half an hour long, or were given up after three days. What to do is in the [runbook](16-production-runbook.md#the-selling-portal-gets-no-messages).

- **Twice:** if the worker is killed between sending and noting, a message goes out again after two minutes, with the same ID.
- **With a wrong clock** none is given up.
- **After a restore** of the platform database, what waited in the backup is not sent: most of it was sent already. Instead `platform.restored` asks the other portal to compare everything. `after-restore` says so, and that address and secret are those of the backup.

### Events that are lost

The mail server tells the monitoring worker what is sent and who signs in. What it could not tell yet waits in its memory: for an hour at most, and at most 65,536 events. **If the mail server stops before the worker has them, they are gone,** and nobody can find them out later: it keeps no figures for each mailbox. A stolen mailbox is then noticed later. Its limits hold all the same, because the mail server itself watches them.

| What restarts | Of 24 messages, the platform counted |
|---|---|
| Only `monitoring-worker` | 24. The mail server tells the rest afterwards |
| Only the mail server, 3 seconds after the last message | 24 |
| Only the mail server, at once after the last message | 23 |
| The mail server while `monitoring-worker` is away | **0** |

The mail log ("Where is my email?") has the same limits, in a queue of its own. It fills much faster: at 800 reports a second in 80 seconds, with 10,000 mailboxes in the busiest hour in about a quarter of an hour. What is lost is shown to people as a gap. After a restore of the platform's database the time since the backup is a gap too. `resellermail_mail_log_events_total` counts what was taken in. How long the log is kept is `MAIL_LOG_DAYS`, see [10](10-docker-deployment.md#how-long-the-mail-log-is-kept). Backups have it for some weeks more.

So **never stop both at once**: first bring `monitoring-worker` up, wait ten seconds, then restart the mail server. `deploy.sh` keeps to this.

## Backup

In production it is always on. In development `scripts/dev-up.sh --backup` switches it on.

Everything is encrypted before it leaves the machine. It goes to a storage with the S3 interface, which must be with another company or at another place.

| What | How often | Kept |
|---|---|---|
| Platform: customers, orders, wallets, invoices | Whole every 7 days, changes every day, log every minute | 35 days |
| Each mail server: all mail, passwords, filters | Whole every 2 days, changes every day, log every minute | 14 days |
| `.env`, `.env.move`, `.mail-nodes`, certificates, settings of the mail servers and of the webmail | Once a day | 16 days |

With the log, a database can go back to any second within that time, not only to a backup.

**Not in the backup:** Redis (the limits begin to count anew), the figures of Prometheus, emails of the platform that waited to be sent, and the programs themselves. Those come from Git and the image registry.

**Our promise:** a mailbox is destroyed 30 days after its deletion, and is gone from the backups at most 21 days later: 14 days kept, 2 until the next whole backup, 1 to make it, 4 in which the storage keeps deleted files. The last 4 are a rule of the storage. Set it there yourself (remove older versions after 4 days). No script checks it.

### How much is lost, how long it takes

| | Lost at most | Back within |
|---|---|---|
| Platform | About a minute, because the log leaves every minute. Not measured with real sizes. The alarm comes at 15 | Not measured with real sizes |
| Mail server | About a minute, because the log leaves every minute. Not measured with real sizes. The alarm comes at 15 | Not measured with real sizes |
| Settings | One day | Under a minute |

**In the first five minutes after a database has started, it can be five minutes instead of one,** for example after an upgrade or a restart of the machine. PostgreSQL begins to look at the clock only then. With much work, or while a backup is made, the log leaves earlier. Something is lost only if the disk is lost in that time.

Measured in tests with databases of 30 to 40 MB: a restore takes 18 to 50 seconds, `after-restore` 20 to 70, and a new machine with all three databases about 9 minutes. Of these, two minutes for each database are the look at other machines, which a restore does wherever no old data is left. Real mail servers hold very much more, so there the copy decides. What we measured with more mail is in [18](18-load.md#how-long-a-mail-server-takes-to-come-back). **Measure it once with real sizes before you promise anything:** each weekly test restore writes its duration to `GET /backup-jobs`.

### Checks

Once a week every backup is restored in a separate place and read completely, with the log since then. A gap in the log is found every day; the container then makes a new whole backup by itself, or half an hour later if the last one failed. It does the same if the test finds a [damaged file](#a-damaged-file-in-the-storage). **The test reads only the newest backup and the log after it.** Damage in older files is noticed only when somebody restores them. Alarms are in the table at the top.

By hand (`platform`, `node01` or `node02`):

```bash
compose="docker compose"
$compose exec backup-node01 backup.sh full           # a whole backup now
$compose exec backup-node01 backup.sh test_restore   # the test now
$compose logs --tail 50 backup-node01                # what went wrong
scripts/backup-secrets.sh list                       # copies of the settings
```

### Settings

| Setting in `.env` | Meaning |
|---|---|
| `BACKUP_S3_ENDPOINT`, `_REGION`, `_BUCKET`, `_KEY_ID`, `_KEY_SECRET` | The storage. `_PATH` for a folder in it, `_CA_FILE` for a certificate of your own |
| `BACKUP_CIPHER_PLATFORM`, `_NODE01`, `_NODE02` | Passphrases. **Never change them:** older backups cannot be opened with a new one |
| `BACKUP_REPORT_PASSWORD_PLATFORM`, `_FILES`, `_NODE01`, `_NODE02` | With these the backup containers tell the platform what they did. Each has its own and can speak for its own server only. To change them: [10](10-docker-deployment.md#replacing-secrets) |
| `BACKUP_AGE_RECIPIENT` | Public half of the key for the settings |
| `BACKUP_STORAGE_GB` | What you have bought, for the alarm at 80% |
| `BACKUP_PLATFORM_AT`, `_NODE01_AT`, `_NODE02_AT`, `_FILES_AT` | Time of day in UTC (20:30, 21:00, 21:30, 20:00) |
| `BACKUP_PLATFORM_KEEP_DAYS`, `BACKUP_MAIL_KEEP_DAYS`, `BACKUP_FILES_KEEP_DAYS` | 35, 14, 16. Longer for mail breaks the promise above |
| `BACKUP_TEST_EVERY_DAYS` | 7 |

**The storage** needs versions switched on, and a key that can neither delete older versions nor change its rules: `infrastructure/backup/storage-policy.json`. Then a thief with that key cannot destroy the backups.

### The key that must not be on the machine

The passphrases are in `.env`, and `.env` is in the backup, encrypted with a key of its own. Without the private half of that key a burnt machine means that **everything is lost for good**.

The installation makes this key and shows it **once**. The server keeps only the public half (`BACKUP_AGE_RECIPIENT`).

1. Write down the line that begins with `AGE-SECRET-KEY-`, on two papers or in two password managers that do not need this server. **Two people** keep one each, at different places. The two lines above it are not needed.
2. Beside it, each keeps the address of the storage, the region, the bucket, ID and secret of its key, and `BACKUP_S3_PATH` if it is used. Without those nobody finds the backups.
3. Twice a year both try it on the server. `/run` is in memory, so nothing stays on the disk:

   ```bash
   nano /run/backup.key                                          # only the line AGE-SECRET-KEY-...
   scripts/backup-secrets.sh open /run/backup.key /run/opened
   ls -A /run/opened/platform                                    # must have .env
   rm -r /run/backup.key /run/opened
   ```

In development the private half is in `.env.backup-key`, for tests only.

#### A new offline key

Only if somebody else may have seen the old one, or it is lost:

1. On another computer, with the package `age`: `age-keygen -o backup.key`. It shows the public half (`age1...`).
2. On the server, put the public half into `BACKUP_AGE_RECIPIENT` in `.env`, then `scripts/deploy.sh apply` and `scripts/backup-secrets.sh now`.
3. Both people get the new key and try it as above.
4. Keep the old one for 16 days. Until then it opens the older copies. If a stranger has it, also [replace all secrets](10-docker-deployment.md#replacing-secrets): it opens copies of `.env`.

## Recovery

### First

1. **Breathe.** The backups do not run away. A wrong command costs more than ten minutes of reading.
2. **Do you need a restore at all?** If a database only does not start, look at its log and at the free disk space. If one mailbox lost mail, only that one comes back, see "One mailbox".
3. **Which side is damaged?** The platform and each mail server have a database of their own. Restore only what is broken. The other side then keeps everything.
4. **To which moment?** `--newest` if the machine or disk broke. With a mistake or an attack: `--to`, one minute before it. Always UTC, which is India time minus 5 hours 30 minutes.
5. Tell the others that you are working on it.

Both scripts show first what they will do, and ask. Both can be started again if something interrupts them. The old data is kept beside the new.

### Only the platform is damaged

Mail works on all the time, and no mail is lost. Lost is what people did in the portals after that moment.

```bash
scripts/restore.sh platform --newest
# or: scripts/restore.sh platform --to "2026-12-24 14:05:00"
scripts/after-restore.sh
```

Then the list "What is left for you" below.

### Only one mail server is damaged

The mail that it got after that moment is lost. The other mail servers and the money are not touched.

```bash
scripts/restore.sh node01 --newest
scripts/after-restore.sh
```

Mail programs load all mailboxes of this server again. That is right, and can take them hours. Messages that waited to be sent at that moment can arrive twice.

### Both are damaged

Restore **all of them first**, to the same moment, and compare once:

```bash
scripts/restore.sh platform --to "2026-12-24 14:05:00"
scripts/restore.sh node01 --to "2026-12-24 14:05:00"
scripts/after-restore.sh
```

A suspension or deletion made after that moment is then forgotten on both sides. Nobody can know of it any more.

**Noticed only later that the other side has to go back too?** Restore it and run `after-restore` again. The order does no harm. What people did in between on the side that you now restore is lost.

### Too little room for a restore

A restore needs room for the database and a tenth more, and for the log that it repeats: 16 MB for each file, at most 4.3 GB. The old data stays beside the new and is not counted. If the room is too small for certain, `restore.sh` says how much it needs, and nothing has changed. If it could be too small, it says that before it asks.

If the disk gets full all the same while the log is repeated, it says `THE DISK IS FULL` and waits. Make room [as above](#a-full-disk), beginning with step 2. **Delete no `docker.before-...` during a restore:** one of them is the data from before it. The database tries again every minute, and the restore goes on by itself. Nothing is lost. If `restore.sh` was cut off meanwhile, start the same command again: it throws away its own unfinished copy and nothing else.

### A damaged file in the storage

Disks and storages can damage a file without saying so. A file of the log has a sum of its content in its name, and a restore compares the two. If they differ, **the database is not opened**, because everything after that file would be missing. `restore.sh` names the file and ends. Then you have two ways:

1. **Put the file back. Nothing is lost.** With versions switched on, the storage keeps the older version of a file that was written over, for 4 days with the rule above. So do it soon: in the console of the storage, copy the version from before the damage over the newer one. Then start the same command again. If the file has only one version, ask the provider: the damage happened there.
2. **Without that file.** `restore.sh` prints the command with the last moment that works. Everything after it is lost, also what whole files after the damaged one hold.

**Was a restore made to too early a moment,** for example by this second way or by version 0.9, which did not notice such files? Then `--newest` follows the new history from that moment on, and does not bring back what was left behind. With the file put back, take `--to` with a time shortly before that restore. What was changed since the restore is lost then.

**If a backup itself is damaged,** the copy does not finish, each time at the same place. `restore.sh` then lists the others that can be used. An older one and the log hold the same, it only takes longer:

```bash
scripts/restore.sh platform --newest --backup 20261224-203011F
```

It refuses a backup that does not lead to that moment, before anything stops.

### A new machine

You need: the archive of the version that ran last (`resellermail-VERSION.tar.gz`), a token for the registry, the key from the safe, and the storage (address, region, bucket, ID and secret of its key).

**First switch the old machine off for good**, if it still runs or could start again. Two machines that write into the same backups destroy them: the next restore of one brings back the other. `restore.sh` looks for two minutes whether another machine still writes, and then refuses. A mail server that nobody uses can write nothing in that time, so do not rely on it.

1. Unpack the archive into `/opt/resellermail` as for an [installation](10-docker-deployment.md#install), but do not start `install` yet.
2. Write the one line `AGE-SECRET-KEY-...` from the paper into `/run/backup.key`, with an editor. `/run` is in memory, not on the disk.
3. Open the settings and put them in place. The third line asks for the secret of the storage and shows nothing, so that it does not stay in the history of the shell:

   ```bash
   cd /opt/resellermail
   docker login ghcr.io
   read -rs BACKUP_S3_KEY_SECRET; export BACKUP_S3_KEY_SECRET
   export BACKUP_S3_ENDPOINT=... BACKUP_S3_REGION=... BACKUP_S3_BUCKET=... BACKUP_S3_KEY_ID=...
   export IMAGE_BACKUP_FILES="$(sed -n 's/^IMAGE_BACKUP_FILES \([^ ]*\) .*/\1/p' images.lock)"
   scripts/backup-secrets.sh open /run/backup.key opened
   scripts/backup-secrets.sh place opened
   rm -r opened /run/backup.key
   ```
4. If the public address changed, change `PUBLIC_IPV4` and `PUBLIC_IPV6` in `.env`.
5. Bring everything back:

   ```bash
   scripts/deploy.sh install                              # stops at the databases, and says so
   scripts/restore.sh platform --newest
   scripts/restore.sh node01 --newest
   scripts/after-restore.sh
   scripts/deploy.sh install                              # the rest
   ```
6. If the public address changed, change the DNS records (`scripts/deploy.sh records`) and the reverse DNS name.

**In development:** get the images with `scripts/build-images.sh`, leave out the first `install`, and take `scripts/dev-up.sh` for the second. The address is in `.mail-nodes`.

### What `after-restore` does

From the restore until its end **the whole platform is locked**: every change is refused (`503`), no job runs, and a restored mail server can be reached by nobody. An alarm says so and hides those that follow from it.

It first shows a report and asks. `change` means it does this now, `check` that you should look, `DECIDE` that only you can. If an older mail server had opened a mailbox again, the report says what closed it: a suspension, two-step sign-in that its company asks for, or the networks of the company.

| It finds | It does |
|---|---|
| Suspended or deleted on one side | Closed on both |
| Stopped from sending, on one side | Stopped on both: mail still arrives. An old mail server is closed for sending before it can be reached, the mail that waited is cancelled, app passwords end. If the platform had forgotten it, there is a new case, which only the platform can close |
| Mailbox made after the moment, platform went back | Taken over, with its mail |
| Mailbox made after the moment, mail server went back | Made again, empty |
| Password or app password that was replaced after the moment, mail server went back | Works no longer, because it may be stolen. A mailbox with a new password since then is closed for signing in until somebody sets another one. Mail still arrives, the portal says why, and the customer gets an email |
| Forwarding address that was deleted or changed after the moment, mail server went back | Deleted or changed there too, before the server can be reached |
| Members of a shared mailbox or list changed after the moment, platform went back | Taken over from the mail server. So is who may write to a list, and whether every mailbox is in it. If a shared mailbox or a member is closed on the server, it does not say who was in: they stay members, and a `check` names them. Look before you open them |
| Members, who may write to a list, catch-all, alias or second name of a domain, taken away after the moment, mail server went back | Taken away there before the server can be reached, with the way that leads from an old name to a list. If another list has the name by now, senders are told to come back until the worker has made it. What was added comes from the worker a little later. The same for an old copy that `settle` opens |
| New address of a mailbox after the moment, platform went back | Taken over from the mail server. If the address was given away, the mailbox stays closed and is destroyed after 30 days. One that was also created after the moment has only its closed name; restore it with a new address if somebody needs it |
| The same, mail server went back | The address of today, set again before the server can be reached. If somebody else has the old address by now, the mailbox is closed under another name until the worker has done it. Nobody gets the mail of somebody else |
| Mailbox that was handed over, mail server went back | An account that was open for the copy is closed before the server can be reached. The copy starts again and takes what is missing; a note says so |
| The same, platform went back to before the hand-over | The address stays with the shared mailbox. The old mailbox stays closed and is destroyed after 30 days, like one whose address was given away: restore it with a new address if somebody needs it. Copied mail stays |
| Second name of a domain or catch-all, set or ended after the moment, platform went back | Taken over from the mail server, which has the names of every address. If the platform does not know the other domain, a `check` says of which one it was the second name. If the server stopped in the few seconds of a hand-over, it has no catch-all, and a note says that nobody gets unknown names: choose the mailbox again |
| About to be destroyed | 7 more days. Nothing is destroyed right after a restore |
| Customer who was erased after the moment, platform went back | Closed and erased again, see [below](#customers-who-must-stay-erased) |
| Mail of an erased customer, mail server went back | Closed, destroyed after 7 days, and then the names are erased once more |
| Domain on two servers, or in a move | Held until you decide |
| Domain that moved away from a mail server less than a week ago, or whose old copy is still there, and this server went back to before the move | Its old copy is switched off, and the server passes the mail on to the new one again. Until then the server is closed, so whoever sends mail tries again later. Nothing for you to do, except to say that the move goes on |
| Import of old mail that is not finished, mail server went back | What the server lost comes once more from the old provider |
| The same, platform went back | **Its password is deleted**, because it may have been deleted already after the moment, and we said so. The customer gets an email, enters it again within a week, and the import goes on. It looks at every message again: date and size say what is here, so nothing comes twice. Imports from Microsoft 365 have no password and go on by themselves |
| Mail log, platform went back | What the servers reported since the backup is lost, and they do not say it again. So the log shows a gap for each server from the moment until now |
| Mail log, mail server went back | Nothing changes: it still says that mail was delivered which the server has lost. A `check` reminds you |
| Import that has ended, mail server went back | `check`: which mailboxes. Ask the customer to import them once more |
| Customer who now has more mailboxes or storage than it was given | Everything is kept. A `check` at the very end names it; nothing can be added there until it fits again |
| Payment that Razorpay has and we do not | Entered, if the platform had asked for it |
| Numbers of invoices | 1000 left out in each series, so that none is given twice. 2000 after the second restore of the platform, 3000 after the third |
| Sessions, links for a new password, support access | Ended. Everybody signs in again |
| Two-step sign-in and networks of mailboxes, platform went back | What owners had begun on their page, and their open pages, have ended. `check`: rules and exemptions are those from before the moment, and recovery codes that were used or replaced since work again, only together with the password |
| ActiveSync of a company or a mailbox, platform went back | The switches are those from before the moment. `check` names the companies whose phones synchronize: compare them with what they asked for. A mailbox that recovery had to make again has it off. The list of phones fills itself again |
| Settings of a restored mail server: limits, events, reports, password for figures | Set to those of today, from `.env` |
| Keys of a restored mail server | All new. Those from before stop working |

**Which account is which mailbox** (`crates/recovery/src/pairing.rs`): first the permanent mark; without one, from a backup before 0.13, the number of the account together with a name that the mailbox has or had; then the address, if creation and kind fit. For what is left a person decides.

### Customers who must stay erased

The backup from before an erasure still has the customer. So the platform tells the container `backup-files-reports` every minute which customers were closed or had to be erased: only IDs and times. It keeps them in the volume `backup-gone`, and the daily copy of the settings has them too. The list only grows. `restore.sh platform` asks the old database once more, if it still answers.

`after-restore` compares this list with the platform:

- **Erased since:** `change`. The customer is closed, its subscription ends, its mail is deleted as far as a mail server has it, and then its data is erased. Nothing is destroyed by the script itself: the workers do it after the opening. Mail that is still on a mail server goes after 7 days, and the names go after that.
- **Closed since:** `check`, with name and ID. Close it once more, if that is still right.
- **On the list, but unknown to the platform:** `check`. It was created and erased after the moment. A mail server that went back too can still have its domain: delete it there.
- **After the time of the list:** `check`. Nobody can know who was erased then. Look at your letters and emails. On a new machine, the list is as old as the copy of the settings, up to a day.
- **There is no list,** because the copy of the settings is from a version before 0.10: `check`. Erase again whoever was erased since.

**The list cannot be read:** the script stops and changes nothing. Take the one from the newest good copy of the settings (`scripts/backup-secrets.sh open backup.key opened`):

```bash
docker compose run --rm --no-deps -T --entrypoint sh backup-files-reports \
  -c 'cat > /gone/new && mv /gone/new /gone/customers' < opened/gone/customers
rm -r opened
scripts/after-restore.sh
```

If there is no good one: `scripts/after-restore.sh --without-list`. Then you have to know who was erased.

If the list is older than a day, the copy of the settings is reported as failed (`BackupMissing` follows), and the page "Backups" says why. The copy itself is good.

### What is left for you

Keep the report. After a restore of the **platform**:

- **Payments that fit nothing** (`DECIDE`): the order was made after the moment. Ask the customer, then enter it by hand or pay it back at Razorpay.
- **Bank transfers** entered after the moment: compare with the statement of the bank and enter them again.
- **Invoice numbers** that are left out: tell the accountant. Customers may hold documents that we no longer have; ask them for a copy.
- **Refunds and disputes** at Razorpay: compare with their dashboard.
- **Customers who were erased or closed** after the time that the report names: erase or close them again.
- **Imports of old mail** that were started after the moment are not known any more: the customers start them again. Those that are open wait for their password, also if they were stopped after the moment: the report names them. Imports from Microsoft 365 go on, so stop them again if they were stopped.
- **Users who were blocked** and passwords for the portals that were changed after the moment are as before. Block them again.
- **Domains that only the mail server knows:** say whose they are.

```bash
scripts/after-restore.sh adopt example.com --on node01 --customer CUSTOMER-ID
```

After a restore of a **mail server**:

- **Passwords changed after the moment:** if they were set in a portal, nobody can sign in to these mailboxes until they have a new one. Their customers got an email. The report names the mailboxes: ask those who do not react.
- **Passwords that people changed themselves in the webmail:** the platform does not know of them, so the old one works again, also a stolen one. The same goes for two-step sign-in and app passwords. Tell all customers of this server.
- **The platform went back too?** Then nobody knows of passwords that were set in a portal after both moments either. The old ones work again, also stolen ones. The report says from when on. Tell the customers of this server that as well.
- **Mailboxes made again, empty:** set a password. Tell their owners that mail is lost. If their domain came from another mail server after the moment, the report has a command that brings most of it back from the backup of that server.
- **Domains made again:** they have new keys for signing. The customer has to change the DKIM records.

For a domain that is held. It stays so until you say where it belongs, and each further restore asks again:

```bash
scripts/after-restore.sh settle example.com --on node01   # it belongs there
scripts/after-restore.sh settle example.com --go-on       # its move goes on
```

- **`--on`** opens the domain on that server and switches every other copy off. The other servers then pass its mail on to that one, because old entries in the DNS live on for a while. Nothing is deleted: the other copy is yours to delete.
- **`--go-on`** works only if no server of the move went back too far. Otherwise it refuses, changes nothing, and says what to do. If the domain already works on the new server, the old one may have gone back: its copy is deleted a week after the move, as always.
- **If the domain was on two servers**, both may take mail until you decide, each into its own copy. So decide soon.

Write down what you did and when. If mail or personal data was lost, somebody has to decide whether customers and authorities must be told.

### Upgrading PostgreSQL

`scripts/deploy.sh upgrade` never changes the main version of PostgreSQL (from 18 to 19). You do that by hand, one server at a time, and nobody can use it meanwhile.

**Why it needs a word from you:** after such an upgrade, a database that was restored once begins a new history. That looks exactly as if somebody had put another database there, and the platform locks everything. So say it before. The script then counts every table before and after, and opens only if every row is there and the same. It also compares what protects them: rights, rules for rows, constraints and triggers.

```bash
scripts/accept-database.sh before platform --reason "PostgreSQL 19"   # locks, counts, stops the database
# now the upgrade, see below
scripts/accept-database.sh accept platform                            # counts again, then opens and makes a new backup
```

The upgrade itself, for a volume with the folder `18/docker`. It needs an image with the programs of **both** versions; the official ones have one each. Make it before you say `before`:

```bash
docker build -t postgres-18-and-19 - <<'FILE'
FROM postgres:19
RUN apt-get update && apt-get install -y --no-install-recommends postgresql-18 && rm -rf /var/lib/apt/lists/*
FILE
docker run --rm postgres-18-and-19 ls /usr/lib/postgresql   # must say 18 and 19
```

**This image was never built and never tried with 19.** The package is from the same source as the official image. Try all of it on a copy first.

```bash
docker run --rm -it --network none --user postgres -v resellermail_postgres:/var/lib/postgresql --entrypoint bash postgres-18-and-19
cd /var/lib/postgresql && mkdir 19 && /usr/lib/postgresql/19/bin/initdb -D 19/docker -U postgres --auth-host=scram-sha-256 --auth-local=trust
cd /tmp && /usr/lib/postgresql/19/bin/pg_upgrade -U postgres \
  -b /usr/lib/postgresql/18/bin -B /usr/lib/postgresql/19/bin \
  -d /var/lib/postgresql/18/docker -D /var/lib/postgresql/19/docker
cp /var/lib/postgresql/18/docker/pg_hba.conf /var/lib/postgresql/19/docker/
```

- **Needs a release of ours that knows 19:** the folder `18/docker` and the image of the database stand in `infrastructure/compose/base.yml`, `infrastructure/backup` and `scripts/restore.sh`. Install that release between `before` and `accept`, not earlier.
- `docker volume ls` shows the name of the volume.
- **After `accept`** the database is slow until it knows its tables again: `docker compose exec postgres vacuumdb -U postgres --all --analyze-in-stages`.
- **The way back:** the folder of 18 stays as it was. Put the old image back and run `cancel`. If `18/docker/global/pg_control.old` exists, rename it to `pg_control` first. Delete the old folder after a week.
- **Tested** with `scripts/test-failover.sh upgrade`, with 18 on both sides, because no 19 was at hand. So the way is proven, and what changes between 18 and 19 is not.

`node01` instead of `platform` for a mail server. Nothing works in the portals from `before` to `accept`, and the mail server of that database stands still; other servers wait with their mail. Counting reads everything once before and once after. **Try it on a copy first** to know how long it takes with your size.

| It says | Do |
|---|---|
| `does not hold the same as before`, with names of tables | The upgrade lost something. Put the old folder back and repeat it. Everything stays locked |
| `no upgrade of ... was announced` | Nobody said `before`, or an older copy of the platform came back. Nothing can be proven then: `scripts/after-restore.sh --since platform=TIME`, with the time of the last change |
| You changed your mind | `scripts/accept-database.sh cancel platform`, while the old database is in place |
| Rows are gone, and no old folder is left | `scripts/accept-database.sh lost platform`, then `scripts/after-restore.sh --since ...` as it says |

While an upgrade is announced, `scripts/after-restore.sh` does nothing and says so. The alarm `RecoveryNotFinished` can come meanwhile.

Every step is in the audit log with your reason. The backups from before belong to the old database, and stay restorable for their time.

### Never

- **Never start a restored mail server or worker by hand.** It would send old mail again or destroy newer mail. `scripts/deploy.sh` refuses it too.
- **Never delete the backup storage, a volume or files of a database** to make room.
- **Never copy a volume of a database** in place of a restore. The platform cannot always see that such a copy is old, and works on with it.
- **Never end the lock by changing the database.** It is there because both sides do not fit together.
- **Never change a passphrase** of the backups while you need the old ones.
- **Never delete the old data** (`docker.before-...`) in the first week. **After it, do:** it has mail that should have been destroyed, and nobody else removes it. `restore.sh` says where it is.

### If something fails

| It says | Do |
|---|---|
| `password authentication failed`, after a change in `.env` | `.env` and the database have different passwords. No restore is needed: [10](10-docker-deployment.md#if-it-says-password-authentication-failed) |
| `wrong passphrase` | The `.env` is not the one that belongs to these backups. Nothing was changed |
| The log up to that moment is not in the storage yet | It leaves every minute. Wait a minute and start **the same command** again. Do not take `--newest`: it would bring the mistake back. Only if the database itself is gone, `--newest` is right |
| `cannot be restored`, `missing` | That moment is too old, or a piece of the log is gone. Choose another one |
| The copy did not finish | The storage or the network. Start the same command again. Always at the same place: the backup is [damaged](#a-damaged-file-in-the-storage) |
| `A FILE OF THE LOG IS DAMAGED` | Nothing was opened, nothing is lost yet. See [there](#a-damaged-file-in-the-storage) |
| The backup container does not report | `docker compose ... logs backup-node01`. Without it nobody knows whether its server was restored |
| `Nothing was changed. The platform went back to before a change of its keys`, with the name of a key | Put the old key behind the new one, see [10](10-docker-deployment.md#encryption-keys), step 5. If nobody has it any more: `scripts/after-restore.sh --without-keys`, then the people concerned set up two-step sign-in again |
| `... has to pass on the mail for ...` | The move worker could not change the restored server; the lines before say why. It needs `.env.move` with the keys of every mail server. The daily copy of the settings has that file. Then start `after-restore` again |
| `after-restore` ends without success | It says why. Everything stays locked. Start it again: what is done stays done |
| The alarm comes although nobody restored anything | Somebody or something replaced a database, or an upgrade was announced and not ended (`scripts/after-restore.sh` says so). **Find out what before you run anything** |

### Testing it

These scripts are for development, and not on a production server:

```bash
scripts/test-recovery.sh                 # everything, one after another
scripts/test-recovery.sh platform node   # only these parts
```

starts environments of its own, destroys their databases with the volumes, brings them back and looks at mail, money and mail programs. The parts are `platform`, `node`, `both`, `faults` (wrong passphrase, storage away, a gap, damaged files, killed in the middle, a new machine), `again` (one restore after another), `moved` (a domain has moved to another mail server, then one side or both go back) and `groups` (a customer with a shared mailbox, lists, second domains, a catch-all and imports; four restores, while strangers try all the time what was taken away). It needs about 3 GB of memory and touches nothing else. Razorpay is simulated.

`scripts/test-failover.sh` breaks one part after the other in the same way, see [above](#what-users-notice-when-a-single-part-fails). Its parts run alone too, for example `scripts/test-failover.sh redis mail`. `restore-room` fills the disk in the middle of a restore. All of them take about two hours. `KEEP=1` leaves the environment for the next run.

Last complete run: 2 January 2027, version 0.14.0, all seven parts passed. With databases of 30 to 40 MB, a restore took 16 to 27 seconds with old data and 132 to 175 without, `after-restore` up to 69. A new machine took nine minutes with version 0.10.0. The storage was a simulated one on the same machine.

#### Practise

Twice a year, on another machine, by somebody who has not done it before, with only this page. **Never with the real storage:** the machine for practice would write into the backups, and the next real restore would bring back what was practised.

1. Copy the bucket into another one, with a key of its own that knows only the copy.
2. Follow "A new machine" with that copy, but stop after `backup-secrets.sh place`. **In the new `.env`, change all `BACKUP_S3_*` to the copy.** It still has the real ones. Take out `RAZORPAY_*` as well.
3. Run the first `scripts/deploy.sh install`. It stops at the databases, and before that it writes the files of the secrets again. Without it, the restore would still use the key of the real storage.
4. Run `restore.sh` for each server and note how long it takes. **Stop there.** `after-restore` and a second `install` would start a second platform with real customers, which sends real emails.
5. Look whether the newest changes are there: `docker compose exec postgres psql -U postgres -d resellermail_platform -c "SELECT max(created_at) FROM audit.audit_logs"`
6. Delete the machine with its disk, the copy of the bucket and its key. All of it is personal data.

## One mailbox

If somebody deleted mail by accident, it can come back without touching anything else:

```bash
scripts/restore-mailbox.sh anna@example.com --to "2026-12-24 14:05:00" --reason "Deleted by mistake, ticket 123" --by admin@example.com
```

The time is UTC and must be before the mistake. The customer can read the reason in the audit log; it needs at least 10 characters.

**If it says that the log up to that moment is not in the storage yet,** wait a minute and start the same command again. `--newest` takes the last moment in the backup, so it would include the mistake.

- **It only adds.** What the mailbox had at that moment and has nowhere any more comes into the folder "Restored", with the old folders below it. The temporary key for it can neither change nor delete mail.
- **If it fails, start it again.** It adds nothing twice.
- **How it works:** the mail server of that moment runs a second time beside the real one, on data of its own. It has no way out, so it cannot send old mail again. It is removed at the end. If the machine stops in between, this copy with everybody's mail stays until the next start of the command: so start it again, even if you no longer need the mail.
- **It needs** Docker 28 or newer, the keys of the move worker (`.env.move`), and disk space for the backup of the whole mail server plus a fifth plus 2 GB. The time depends on the size of the server, not of the mailbox.
- **Another address since then:** give the one of today. The copy is searched under the address at that moment, and an account with the mark of another mailbox is never opened. Whoever got an address that was given away does not get the mail from before.
- **A shared mailbox** gets its mail back in the same way. Only its members of today see it.
- **It refuses** a shared mailbox where a person had one at that moment, or the other way round, because others would read that mail. It also refuses aliases, blocked mailboxes, mailboxes that encrypt their mail, mail of an earlier owner of the address, and a mailbox without enough room. While a move is planned or running, it waits for the end of the move.
- **Not brought back:** contacts, calendars and files.

`scripts/test-restore-mailbox.sh` tests it with real mail on a system of its own.
