# 14. Portals

Three Next.js applications for three kinds of people, all from the same parts.

| Application | For | Development |
|---|---|---|
| `frontend/admin-portal` | Staff of the platform | `http://localhost:3000` |
| `frontend/reseller-portal` | Masters and resellers | `http://localhost:3001` |
| `frontend/customer-portal` | Customers | `http://localhost:3002` |
| `frontend/packages/portal` | The shared parts, not an application | |

Portals contain no rules. They show what the API allows and explain what it refuses. A hidden menu entry is convenience, never protection.

## Rules for every screen

1. **Real operations only.** Everything visible is connected to an endpoint. What does not exist yet is not shown, also not as "coming soon".
2. **Calls** go through `api()`, `request()`, `useApi()` and `useList()`. Their types come from the API's own description, so a wrong path or field does not compile. After a change in the API run `scripts/api-types.sh`; CI refuses old types.
3. **Money** is in paise and shown with `money()`. Typed amounts are read with `paise()`, never with floating point.
4. **Orders and payments** send a key from `useAttempt()`: the same content keeps its key, so a second click does nothing twice. The exact amount comes from the preview of the API and appears while people choose. The button works only while the shown amount belongs to the choice, and the API refuses it if the price has changed.
5. **Work in the background** is shown as such: `useApi` and `useList` read again while something is pending.
6. **Dangerous actions** open a dialog that names what they affect. The button says what happens ("Close customer"), not "OK".
7. **Secrets** such as new passwords and API keys are shown once, in a `SecretDialog`, and are kept nowhere.
8. **Look:** first the parts of `src/ui` and `src/components`, then classes of Tailwind. See [Look](#look). Status is never shown by colour alone.
9. **Every state** has a text: loading, empty (says how to begin), error (with "Try again" if that can help), done (`useNotice`).
10. **Values over time** use `Chart`, below a heading. `null` stays a gap, and `lines={null}` means that the values could not be read, which is not zero. Each chart can be used with the keyboard and has its values as a table. Lines differ by colour and by dashes. The parts of a whole use `Ring`, whose names and numbers stand next to it as a table.
11. **One word for one thing:** "Two-step sign-in", "Current password", "Your provider" for whoever is above a tenant. Fields that may stay empty end with "(optional)".

## Look

The look comes from [shadcn/ui](https://ui.shadcn.com), [ReUI](https://reui.io) and [React Bits](https://reactbits.dev). We copied the parts we need and changed them; nothing is loaded from there. Each file in `src/ui` says where it is from, `licences/` has the texts, and the page "Licences" shows them.

- **`src/ui`** has the small parts: buttons, fields, windows, menus, notes, steps. **`src/components`** makes screens of them: `Screen`, `Card`, `Board`, `Figures`, `Tasks`, `ShortList`, `Limits`, `Facts`, `DataTable`, `FormDialog`. A page uses those first.
- **Colours** are names in `src/styles.css`, for light and dark; the device decides which. Our own look is white with a blue accent, or deep navy with a green one. A brand brings `--brand` and `--brand-ink`; `server/branded.tsx` then also changes the three that are chosen for our own accent only (`--brand-text`, `--tile`, `--chart-2`), because what is right for a blue cannot be read in a pale yellow. The second line of a chart is green, and blue next to a green brand (`companion()`). A brand is sure to be seen on every surface (3:1) and to carry `text-primary-foreground` (4.5:1), but not to be readable as text: that is `text-brand-text`. `text-warning-foreground` and the like are readable text in the colour of a state.
- **`test/look.test.ts`** refuses classes that do not exist, colours of one's own and `style`. Tailwind's palette is switched off. `test/brand-look.test.ts` calculates the contrast of our own colours and of some thousand brands on every surface. No surface may be darker than `--muted` in the light version or lighter in the dark one: the API makes a brand visible on that one.
- **The security policy** refuses `style` in pages that the server prepares. Take the browser's own element (`<progress>`, `<details>`) or set the value in an effect.
- **Behaviour:** windows, side sheets, the bell and the account menu use Base UI. Fields for a choice are the browser's own, because phones have better lists than any library. The menu is an accordion of `<details name>`.
- **One main button** per screen. Movement is short, and ends for people who switched it off. The moving background is only on the pages before the sign-in and is loaded after the form.
- **Marks for tests:** `data-slot` names a part (`dialog`, `alert`, `spinner`, `notices`), because classes change. `common.mjs` has them once, and `behaviour.mjs` sees each of them appear: otherwise "there is no error" would pass because the mark is gone.

## Keyboard and screen readers

The shared parts do this; a new screen gets it by using them.

- **Focus is always visible,** in the menu too, where the current entry has a colour of its own (`styles.css`).
- **Focus is never lost.** If the focused element disappears, `useKeptFocus()` moves the focus to the heading of the section or page. "Show more" moves it to the first new row.
- **Errors of forms:** `useSubmit()` moves the focus to the first wrong field, in dialogs and on pages. A closed part such as "More settings" opens if the wrong field is in it. An error that no field shows becomes the message of the form. An error goes as soon as its field changes. Fields that are compared with each other, such as two days, stand in one element with `data-together`.
- **Notices** wait until the dialog is closed, because screen readers hear nothing behind an open one.
- **Loading** is announced after a second, and then its end.
- **Pages of one thing** use `DetailPage` and `DetailHeader`: heading, way back and the name in the window title, also while loading and after an error.
- **Pages without permission** say who can allow it, and offer nothing that cannot work. A page that is not in the menu but needs more than its entry is listed under `inner` in `portal.tsx`.
- **Unknown addresses** show `pages/not-found.tsx` in all portals, with or without a sign-in.
- **Windows** keep the focus and give it back. One with something typed in it closes with Escape or "Cancel", not by a click beside it. One with a new secret closes only after its checkbox. While it saves, it stays. The buttons and the message of the form (`DialogActions`) stay in sight at the bottom of a long window. The window keeps as much room free when the focus moves, so that nothing with the focus is behind them (WCAG 2.4.11). In a window lower than 30rem, such as a phone on its side or a page at 200 %, they scroll with the text.
- **Search:** Ctrl K, or ⌘ K, in every portal. It finds customers, domains and mailboxes as far as the person may see them, and the pages of the menu.
- **Long lists** keep their rows in memory for the way back and for a refresh, until the sign-out or a reload of the page.
- **Test:** `node scripts/portal-tests/accessibility.mjs` checks WCAG 2.2 A and AA with axe-core on every page, tab and kind of dialog, for every kind of person, light and dark, at 1280 and 390 pixels, and the points above that axe cannot see. It takes about four minutes; `ONLY=customer,guest` limits it. It keeps to 100 page loads a minute, so run no other portal test at the same time. Text on the pages before the sign-in must stand on a surface that lets nothing of the moving light through; the test checks that, and then looks at the contrast without the light. axe finds only part of all problems: it does not replace a person with a keyboard and a screen reader.

## Frame

- **Menu on the left.** Sections open like an accordion, one at a time (`<details name>`). Every entry has an icon; the type demands it. On phones the menu is a side sheet.
- **The person** is at the bottom of the menu and at the top right, with initials: nobody uploads a picture. Both open the same menu with profile, security, sessions, licences and "Sign out".
- **Bell:** what needs this person, the same list as on the dashboard, on every page. Each entry leads to where it is solved. `useAttention` of each portal finds them; `AttentionProvider` asks the API once for the bell and the dashboard, every 5 minutes, and every minute on the dashboard. There is no "read" and no history: an entry goes when its reason is gone.
- **Bar of phones:** four pages and "More", which opens the menu. Each portal lists its addresses in `bar`, and a person gets the first four that they may see. Each entry is as wide as its label needs, so labels in it are one or two words. It is not there on a phone on its side.
- **Menu for one person:** `menuFor()` hides entries by permission and kind of tenant, and sections that would be empty.
- **Footer at the bottom of the page body,** not in the menu: year, name of the product or brand, version, and "Developed by Altis Infonet Private Limited" with a link.
- Accounts of another portal see a page that says so.

## Dashboards

Figures first, then `Board`: charts and short lists, with "Needs attention" beside them, on phones before them. At the end a table with the newest entries. Each part asks only for what the person may read, and is not there otherwise.

- **A change in percent** (`Change`) stands only where the API says what was before. The figure next to it is from the same record: "Mailboxes" counts active ones now, the days count what the plans count, so a change does not belong there. On a young platform it names the days that are known: "in 4 days".
- **`GET /usage/total`** gives the days of everything in the scope for these changes and for "Storage". Customers have no history of single days ([07](07-authorization.md)), so their dashboard has no line chart: a ring shows how full the mailboxes are, and with more than 200 of them the storage.
- **Mail in 7 days** in the admin portal comes from the monitoring. Without Prometheus the storage takes its place.
- **"View all"** at the end of a short list leads to the page with all of them.

## When another portal sells

`GET /me` says with `billing_elsewhere` that orders, prices and payments are somewhere else ([13](13-billing.md)). While it is off, nothing of this is there.

- **Menu:** each entry has `billing`. `here` is there only while we sell, and its address then says where billing is now (`components/billing-elsewhere.tsx`). `past` holds old papers: not in the menu any more, but it opens, with a note above it. `elsewhere` is there only while another portal sells.
- **Words:** "plan" instead of "subscription" (`planWord`, `usePlanWord`), "total" of a reseller, "share" of a customer. Never "quota". No price, date of renewal or payment stands anywhere; `selling.mjs` reads every page of the three menus for such words.
- **"Manage plan and billing"** leads to the other portal in a new tab, if the API names its address. Whoever buys from a reseller reads "Ask your provider", because that reseller bills in its own way.
- **Old papers** (`OldRecords`) are on "Plan", "Total" and "Connection to your portal", and only if there are any.
- **Refusals:** `lib/refusals.ts` has the words for `LIMIT_REACHED`, `DOES_NOT_FIT`, `UNPAID`, `NO_PLAN` and `BILLING_ELSEWHERE`. The API speaks of an order, which is wrong then. All forms and `errorText` use it.
- **Total** (`/total` of a reseller, a tab of a reseller for those above): what was given and what is left, and who has got what. A form says while people type what would be left. A rounded size that nobody touched is sent as it was.
- **New customer with a share:** two calls. If only the share is refused, the customer is there, the window says so and asks only for the share again.
- **"Is anything stopped?"** on the page of a customer or reseller keeps three things apart: not paid, suspended by a person, stopped for abuse. Each ends by itself.
- **Connection to your portal** (admin portal, `plans:assign`): the address for messages, a test that says what came of it, what was sent and why it did not arrive (`selling/events.ts`), and the keys that may give plans, with their end.
- **Test:** `MOCK=yes node scripts/portal-tests/selling.mjs`, with a made-up API (`users/mock-selling.mjs`).

## Mail rules

- **One page for the company** (`mail/mail-rules.tsx`): footer, attachments, false names and the spam filter are saved together, because the API has one document. Senders are added one by one and count at once. After a change the page reads again until every mail server has it: "Saved. The mail server is taking it over". `waiting` says that nothing of the change holds yet.
- **Nobody above the company writes its rules.** They see the same page to read, and switch parts off. The window says that the company gets an email.
- **What people would otherwise learn too late** stands where they decide: a file in a ZIP file is not seen; the copy in "Sent" has no footer; "Only inside the company" loses mail that a filter passes on to outside, without a message.
- **Copies to a supervisor** need the own password and a tick that the people were told. The page of the owner (`/mailbox/security`) always shows who gets them.
- **Test:** `MOCK=yes node scripts/portal-tests/mail-rules.mjs`, with `users/mock-rules.mjs`.

## Version

One number for everything, in `Cargo.toml` and `frontend/package.json`; CI compares them. Raise it with every release and describe the change in `CHANGELOG.md` and `FEATURES.md`. The middle number is the development phase.

## Security

- The access token lives in memory only, the refresh token in a cookie that scripts cannot read. Tabs share a sign-in through `BroadcastChannel`. The name `__Host-rm_refresh` makes browsers refuse the cookie from any other host.
- **Licences:** `/licences` in every portal, without a sign-in, from the account menu and from the pages before the sign-in. It shows the source of the mail server and the webmail, and the licence of every npm package in the portals. `node scripts/licences.mjs` checks both it and the list of licences that we accept.
- **Headers of every page:** a content security policy with a nonce, `Cache-Control: private, no-store`, no frames, no window handle for other sites, and `Permissions-Policy` against camera, microphone, location, payment and the like. HSTS for one year comes only if the proxy in front says `X-Forwarded-Proto: https`, so never in development. It does not name subdomains and is not for the preload list: the owner of the domain decides that. `frontend/packages/portal/test/headers.test.ts` checks them.
- The content security policy allows only scripts and styles with the nonce of the page (`server/security-policy.ts`).
- The browser talks to its portal only. `server/forward.ts` passes API calls on, with a fixed list of headers. It adds no rights.
- After the sign-in, only addresses of the same portal are possible (`lib/next-page.ts`).

## Admin portal

- **Two kinds of people**: administrators, and support agents. Agents see names of customers and resellers, mail servers and alarms. They open one customer with a reason for an hour, and read there what the customer sees. A bar at the top shows whom they have opened, how long it lasts, and a button to end it. The access is only in the memory of this tab; after a reload "Go on" takes it up again. Entries with `when: notSupport` are hidden from them, and a page that needs an open customer leads to "Support access". They change nothing. See [07](07-authorization.md#support-access).
- **Dashboard:** "Needs attention" names domains with DNS problems, unpaid subscriptions, mail servers that are down, show password hashes or wait to be put into use, moves that wait for the move worker, entries in our own DNS zone that are not right, domains that wait for a server with room. What is zero is not shown. The dashboard and the status page never say that all is well while an urgent alarm is open or the alarms cannot be read.
- **Status page:** its headline only says that all is well if every mail server in use runs as well. A server that is down, not checked lately or in maintenance changes it, and so does a failure to read them. Until everything is read, the page shows that it is loading.
- **Mail servers:** the list and a page for each, with use, health, load and what to check before a new one is put into use, and the domains on it. A server that shows password hashes after a move that was cut off is critical, and both say what it means and which command ends it. Only a super admin has the buttons (`mail-nodes:manage`).
- **Moves:** plan the move of one domain, or empty a server. Second names go along with their main domain: the list and the page name them, and searching for one finds the move. The page of a move shows eight steps, the progress of the copy and the comparison. Times are those of the browser's time zone. While a move waits for the move worker, the page shows how to start it: twice for each move, or with `--wait` so that it stays. The commands are those of the development system, and the page says so. Whatever stops a move (`cancel_reason`, `problem` of a mailbox, `last_error`) has a sentence in `mail-moves/states.ts` that says what to do.
- **DNS entries:** the names of the platform's own zone. If a person keeps the zone, entries to make or change come first, with their values to copy.
- **A domain that is closed for its move** is "Being moved" in every portal, also its mailboxes and forwarding addresses. A sentence at the top says why, and the buttons for what the API would refuse are switched off. Suspending and checking the DNS stay. No server is named.
- **A domain without a place** on a mail server is "being prepared" in every portal. Only the admin portal says why, and names servers at all.
- **Monitoring:** what is out of order comes first, then mail, servers and portals over 24 hours, 7 or 30 days. Without Prometheus the page says how to switch it on.
- **Alarms:** urgent before important, each with what to do first. A new alarm rule needs a name in `alarms/names.ts`; the test compares them.
- **Abuse:** cases with their history, "Block sending" and "Allow sending again". Resellers have the same page for their own customers. What the platform blocks, only the platform ends, until it chooses "Let the reseller decide". A whole customer is blocked and allowed again only by the platform, on the page of the customer or in the case; all three portals show it and say what to do.
- **Usage:** days or months for each reseller or customer, also as CSV. What was not counted is a gap or "Not counted", never 0.
- **Backups:** problems first. The limits in `backups/states.ts` are those of the alarm rules. There is no button to restore, only the commands. While a restore is not finished, every page of the admin portal says so.
- **Mail queue:** every look at it is written to the audit log, so the page does not refresh itself.
- **What is new** (`/changes`) is made from `CHANGELOG.md` when the portal is built. The version in the footer leads there.
- **Shared parts:** `features/tenants` (resellers, customers, staff) and `features/security` (audit log, API keys) are used by all portals. They link to other pages through `lib/links.tsx`, because each portal has its own addresses.
- **Test:** `node scripts/portal-tests/admin.mjs` against the running development system with the demo accounts. It opens every menu entry as administrator and as support agent and walks through the main actions. The parts `servers` and `watching` write further mail servers and moves into the development database (`servers.mjs`), with the provisioning worker stopped meanwhile, and remove them at the end. If a run was killed, the next one tidies up.

## Reseller portal

- **Three kinds of people**: a master (resellers below it, invoices, online top-up), a reseller below a master (its wallet is kept by the master, so it sees whom to pay instead of a button), and staff, who only see what their role allows.
- **First steps:** the dashboard of a new reseller names what is still missing (billing address, wallet, brand, first customer), and only what the person may do.
- **Prices:** "Plans" shows what a plan costs the reseller, "My prices" what it takes, with the margin. A reseller never sees what its master pays.
- **Dashboard:** the API counts the renewals of the next 7 days but does not say what they cost. So the portal only warns when the wallet is empty.
- **Addresses:** the page "Brand" lists the present address of the customers' portal and earlier ones, which go on working.
- **Preview of the brand colour:** `lib/brand-colors.ts` repeats the calculation of `crates/brands/src/color.rs`. The browser test compares both.

## Customer portal

- **Three kinds of people:** an administrator, staff with chosen permissions (without any, only the dashboard and support), and customers who buy from the platform itself. Only the last see invoices; the others get them from their reseller.
- **Brand:** name, logo, colours and webmail address follow the host name. An earlier address of a brand redirects, an unknown one answers 404. Customers of a brand never read the name of the platform: not in emails, in the app for sign-in codes, in the DNS record that proves a domain (`_mail-verify`), or in the PDF files of invoices.
- **Dashboard:** until the first mailbox works, it leads through subscription, domain, DNS, mailbox and webmail.
- **Shared parts:** `features/mail` (domains, mailboxes, aliases, forwarding, import) is used by all portals, and so are `features/imports` and `features/reports`.
- **Shared mailboxes** have a list of their own (`/shared-mailboxes`) and the page of a mailbox, without what they do not have: password, app passwords, settings of a mail program. The page says that everybody in it may read, answer and delete, that an answer usually has the name of the member who wrote it, and where members find it. Nobody tells members that they are in, so the page has a sentence that the owner can copy for them. It uses the words of the webmail (“Shared”, closed at first). What they cost is one sentence, `sharedPrice()` in `mail/choosing.ts`. The page "Mailboxes" shows only those of people.
- **Lists** (`/lists`) are for own mailboxes and up to five addresses outside. Forwarding addresses keep their page (`kind=forwarder`).
- **Choosing people** (`mail/people-picker.tsx`): the search is one stop for the Tab key and the list another, arrows move in it, Space chooses. It works for 20 and for 500, and what is chosen stays while people search.
- **Second names of a domain and mail to unknown names** are set on the page of the domain (`mail/second-names.tsx`). Menus for new addresses leave second names out. A notice says when mail still goes to the old provider.
- **Deleting a mailbox** says first what ends with it: mail to unknown names, shared mailboxes and lists. Test of these five: `node scripts/portal-tests/groups.mjs`.
- **Mail programs:** the page of a mailbox shows both ways to send, 465 first and 587 for programs that know only STARTTLS.
- **Optional DNS records** stand below the required ones, with their state. A missing one is never a warning, and no list or dashboard counts it.
- **`postmaster@` and `abuse@`** are in the list of forwarding addresses as "made automatically". They can be changed, not deleted.
- **Sending is blocked:** customers never see cases. The page of the mailbox says that sending is off and names three steps: new password, check the devices, ask the provider.
- **Private to the owner of a mailbox:** filters and forwarding with a copy are set in webmail. The portal says so and links there. An automatic reply can be set in both.
- **Test:** `node scripts/portal-tests/customer.mjs`. It checks passwords and suspensions at the mail server as well, not only in the portal. Run the tests of the three portals one after another: each page load renews the session, and the API limits that per address.

## Everyday work with users

These screens are the same in all three portals.

- **Columns out of sight:** a `DataTable` that is wider than its place has a shadow at the right end until people have scrolled there. On a tablet a column with `spare` is left out, if another one says it too, as the name in the list of mailboxes.
- **A window needs the page to itself:** never put the page inside a `Dialog.Root`. Base UI takes a window in there for a second one and leaves the page bright. The menu of phones therefore has a handle (`Dialog.createHandle`), and its buttons stand elsewhere.
- **Nothing powerful is preselected:** "Invite someone" asks for the role.
- **Several at once:** `DataTable` takes a `selection`. The bar above the rows (`components/selection.tsx`) stays in sight, says how many are chosen, and how many of them the present search hides. What is chosen stays while people search. Every dialog lists the addresses, also the hidden ones. Deleting asks for the number of mailboxes. If a row fails, a table shows the result of each with the failed ones first, and only those stay chosen. The API takes 100 at once, so more cannot be chosen.
- **A way in for a new person** (`mail/invite.tsx`): an invitation by email is the first choice, then a link to pass on, and a password only as the last one. The link is a secret like a password: shown once, in a `SecretDialog`.
- **Card "Password of the owner":** has the owner chosen a password, where did the invitation go, and which address helps with a forgotten one. States in lists: "Waiting for the owner", "Invitation expired", "No password yet". On screens this address is always the "private address". Customers can copy the page where the owner adds it. Resellers and the platform see only where it is, because it is on the domain of the brand.
- **Automatic reply** (`mail/absence.tsx`): people choose days, the API has moments. Days begin where the person sits who chooses, and the last one counts as a whole (`mail/days.ts`). If the owner has filters of their own, nothing is sent until somebody decides that they rest meanwhile. The question is asked only then. The list says "Away until 5 Jan" or "Away from 4 Jan".
- **Another address, the address used again, hand-over** (`mail/addresses.tsx`, `mail/handover.tsx`): the dialogs say first what happens to mail, sign-in and sender. Whoever frees an address reads that the next owner also gets private mail and links for new passwords of other websites. Old mail is handed over only with a reason. If somebody else has the address by now, the dialogs for a restore and for taking a hand-over back ask for another one. `AddressNow` says who has the address of a deleted mailbox (`address_with`, `address_taken`), or offers a new mailbox with it. The new shared mailbox links to the old one (`came_from`), where the hand-over can be taken back. Both pages have the words to pass on to the members, who get no message.
- **Test:** `node scripts/portal-tests/users.mjs` against the development system. With `MOCK=yes` it needs only `pnpm build`: it starts the portals on ports of its own (`PORTS`, 3310 at first) in front of a made-up API (`users/mock.mjs`), shows states that are hard to reach, and checks each screen with axe at 390, 768 and 1440 pixels, light and dark. Every request and answer of the made-up API is compared with `openapi.json`. That it behaves like the real one is not shown by that. `ONLY=invite,bulk` runs some parts, a folder as argument takes pictures.

## Pages for owners of mailboxes

Owners have no account in the portal. The webmail and our emails lead them to `/mailbox/password`, `/mailbox/forgot`, `/mailbox/recovery`, `/mailbox/recovery/confirm`, `/mailbox/recovery/undo` and `/mailbox/security` of the customer portal, in the look of the brand (`pages/mailbox`).

- **The token** is in the fragment, which browsers send to nobody. `useLinkToken()` takes it out of the address at once and keeps it only in memory, so after a reload people open the email again. The step with the code stays for 15 minutes after a reload, because phones load a page again after a look at the email: `sessionStorage` keeps the address and the time, never the code. Only the calls about this link contain it. `/mailbox/*` has `Referrer-Policy: no-referrer`.
- **Opening a page changes nothing.** Confirming and taking back need a button, because programs that check emails open links.
- **The same words for every address:** whether a mailbox exists, or has a private address for a forgotten password, is never said.
- **Nothing leads to the sign-in** of the portal, which is not theirs. A link that does not work says what to do instead.

- **"Security of my mailbox"** (`pages/mailbox/security`): two-step sign-in, app passwords and the password. It has a session of its own, 15 minutes in a cookie that scripts cannot read; `ownerCall()` in `lib/session.ts` speaks to it, and `expired` leads back to the sign-in with a word about why. One thing at a time: `Step` replaces what was there, gives its heading the focus, and a mailbox that waits shows nothing but the way out. What the owner has to prove first is `proof` of the API: a link, a code, or the administrator. Nobody can scan the screen of a phone with the same phone, so there is also a button that opens the app. Recovery codes and app passwords exist only in memory; the browser asks before it leaves the codes. With a recovery code all app passwords end, which the page says before and after. The webmail leads here with "Help" below its sign-in, the page for a forgotten password with a link: whoever is asked for a code there and has none needs it.

### Phones

- **A password for each phone.** The page asks for an app password first, named after the phone. Without two-step sign-in the password of the mailbox works too, but then a lost phone means a new password for everything.
- **iPhone:** `POST /mailbox-security/phone-profile` gives an address for a QR code and a button. It works for 10 minutes, and more than once, because the iPhone fetches it again. The profile sets up mail, calendar and contacts, as far as the mailbox may use them, and has no password in it: the iPhone asks for one.
- **It says "Not Signed" in red.** That is so for every profile without a signature. The page has to say it before, or people stop there. Signing would need a private key in the API, which faces the internet; the only one we have is that of the proxy and stays there. An iPhone then goes to Settings, "Profile Downloaded", Install.
- **ActiveSync takes the password of the mailbox or an app password that was made for it** (`active_sync: true`, docs/11). With two-step sign-in only the second. "Set up a phone" asks for one when the phone will use Exchange: Android with ActiveSync, and an iPhone that may use nothing else. Other app passwords do not work there, so the pages must not offer Exchange as a use of them.
- **Android:** with ActiveSync, "Exchange" in the app for mail, with `phones.active_sync`. Without it IMAP and SMTP, and for calendar and contacts an app such as DAVx5 with the address in `phones.calendars`.
- **List of phones** only with ActiveSync. "Remove" ends what the phone has synchronized. It comes back while its password is right, so the dialog also offers to remove the app password. Nothing is ever erased on a phone, and no screen may promise it.

## Signing in

- **"Confirm it is you":** some changes need the own password once more (403 `CONFIRMATION_NEEDED`). No screen has to know which: `answerOf()` in `lib/session.ts` sends each request through `confirmed()` (`lib/confirm.ts`). It asks, sends the same request again with `confirm`, and gives the screen only the last answer. The window opens above the one that has sent the request (`ConfirmPlace` in each `Dialog` and in the page), so that the focus stays inside and Escape closes only the top one. Cancel ends the request with `CANCELLED`, which `useSubmit` does not show: the form is as it was.
- **"Sign-in rules"** (`features/security/sign-in-rules.tsx`): a page for a company and for the staff of a reseller, and a tab on the page of a customer or reseller for those above. The two parts, mailboxes and portal, need different rights. Before networks for mailboxes are saved, the window shows who would be locked out. That is a second step of the same window, and there is no way around it. Administrators whose own address is not in the list have to tick that they know it. What is no network is said at the field and never gets into the list (`lib/networks.ts`); the API checks again.
- **Another network:** 401 `NETWORK_NOT_ALLOWED` is the session state `elsewhere`. It closes the open portal in this tab, not in the others, and keeps the sign-in: back in the office people go on with "Try again". The text of the API names the contact of whoever sells to the company, because the only administrator can ask nobody else.
- **Countries** come from a list whose licence asks for its name with a link. Whoever shows a country also shows `CountrySource` (`components/country.tsx`). Without a list the API gives no source, and nothing about countries is offered.
- **Phones** (`features/mail/phones.tsx`, `phone-help.tsx`, `pages/mailbox/security/phone.tsx`): `useActiveSyncOffered()` hides ActiveSync everywhere while the operator does not offer it, except on one card of the sign-in rules. A switch that is not shown is not sent either. "Set up a phone" makes the app password first and keeps it on the screen while the code for the iPhone runs out and is made anew: it is shown only once, so no failure of the rest may lose it. The windows that remove a phone say that nothing on it is erased and that it comes back. Test: `MOCK=yes node scripts/portal-tests/phones.mjs [folder for pictures]`.
- **"Waits for two-step sign-in"** is the state of a mailbox whose time is over. "Locked" is not used on screens, because mail still arrives.
- **Test:** `MOCK=yes node scripts/portal-tests/sign-in-rules.mjs [folder for pictures]`, always against the made-up API. The other tests of the portals answer the window by themselves (`confirms()` in `common.mjs`).

## Bring old mail

`/imports` in all portals, menu "Bring old mail". "Create many mailboxes" is something else: it makes new ones from a CSV file.

- **Four steps:** choose the mailboxes, check, copy, switch over. The page of an import begins with one note that says what comes next (`nextOf()` in `imports/words.ts`). The page of the domain says the same while old mail is copied (`copying_import`, `mail/arrives.ts`): the MX record waits, also in the window for Cloudflare. Until the import has ended it says not to close the old accounts, and only once the old mail is here it asks for the MX record. If nothing came from some mailboxes, it names them and the choice. "Start" asks first if mail was found that does not fit.
- **Problems** are words of the API. `PROBLEMS` in the same file says for each what is wrong and what helps, and whether a person has to act or it goes on by itself. A word that the portal does not know still gets a sentence. During a check `problemOfBox()` names the server that was not found, and "Change the server" corrects it without a new import.
- **Old passwords** are sent once. They are in no state of React, not in the address and not in the storage of the browser, and they are never shown again. The table to fill in has none.
- **Microsoft 365:** the portal opens only `https://login.microsoftonline.com`, in a new tab. The commands for the administrator are text to copy.
- **What did not come along** is listed with folder, date and size. Never with the subject.
- **Admin portal:** the switch that stops all imports is above the list, with the last sign of life of the worker. The page of a mail server names the imports that write to it.
- **Test:** `node scripts/portal-tests/imports.mjs`.

## Reports

A section of the menu in the customer portal: "Find an email", "Sign-ins", "Nearly full", "Unused mailboxes", and also "Usage" and "Audit log", which keep their addresses. Resellers, the platform and support staff have no page for it: they search from the page of one mailbox (`reports/mailbox-tabs.tsx`).

- **Each look at the mail log or at sign-ins is recorded.** So nothing is loaded before somebody presses "Search", chooses a mailbox or opens the tab, and nothing refreshes itself. What was searched for is not in the address of the page.
- **Gaps are always shown** (`reports/known.tsx`), above the rows and also when there are none. If nothing was ever reported, the page says that instead of "nothing was found".
- **One plain sentence for each recipient** (`outcome()` in `reports/words.ts`). "Accepted" is not "Arrived": another server does not tell where it puts an email. "Cancelled" says only to the owner of a mailbox that its sending was stopped; everybody else reads that the email was not delivered.
- **The answer of a foreign server** is text under "Details", never a link.
- **"Unused"** needs sign-ins of the whole time. If they are not known for that long yet, the page says since when they are known, without an error, and at the shortest time it does not ask for a shorter one. The table shows the last sign-in, or "Never".
- **Sent and received:** an email between two mailboxes of one company is there twice, so each row says "Sent", "Received" or "Passed on".
- **What a rule refused at once** is not in the log: the server reports neither sender nor recipient. The page says so and where to look.
- **Files:** `components/export.tsx` downloads a list with its filters as CSV. Support staff do not get the button.
- **Test:** `node scripts/portal-tests/reports.mjs`.

## Money

- **A payment counts when the API says so.** The way back from the page of the provider proves nothing and is not read. While something is to be paid, the page reads again every few seconds, and also when people come back to it from another tab (`refresh` of `useApi` and `useList`).
- **States of a page to pay** (`features/billing/pay.tsx`): being prepared, open, waiting for the confirmation, arrived, time is over, could not be made. The last two stay visible for a week and say that nothing was charged.
- **Before an order** (`payer.tsx`): a missing billing address and a wallet that cannot pay the exact amount are said on the page, with a link to where it is repaired. The API checks both again.
- **Focus:** if a button goes away with what it did, the heading of the page gets the focus (`focus.ts`).
- **Test:** `node scripts/portal-tests/billing.mjs`. It starts a platform of its own next to the development system, with a simulated Razorpay, and removes it at the end. It needs Docker, the image `resellermail/platform:dev`, `pnpm install` and `pdftotext`, and the ports 3100 to 3104, 8100, 8101, 25432 and 26379. `ONLY=order,trouble,wallet,admin,brand` runs some parts, `SHOTS=<folder>` takes pictures and keeps the PDF files, `KEEP=1` leaves everything running for the next run. Time is moved by changing dates in its database.
