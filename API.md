# API of ResellerMail

<!-- Written by scripts/api-md.py. Do not change it by hand: run scripts/api-types.sh. -->

Version 0.14.0, 302 operations. The API describes itself at `/api/v1/openapi.json`, and this page is made from that. Rules and reasons are in [docs/05](docs/05-api-specification.md), what the product can do is in [FEATURES.md](FEATURES.md).

## How it works

- **Signing in:** `Authorization: Bearer TOKEN`, with the token of a session or an API key. Each operation says which of them it takes. Permissions and the own tenant are always checked by the server.
- **Answers** are JSON: `{"data": ...}`, for lists with `"page"`, whose `next_cursor` leads to the next part. The type named at an operation is that of `data`.
- **Refusals:** `{"error": {"code": "...", "message": "..."}}`. `401` not signed in, `403` not allowed, `404` not there or not yours, `409` does not fit the present state, `422` wrong input, `429` too many requests.
- **Money** is a whole number of the smallest unit (paise). **Times** are in UTC (RFC 3339).

## Contents

- [Signing in](#signing-in) (8)
- [Own account](#own-account) (19)
- [Users](#users) (14)
- [API keys](#api-keys) (3)
- [Resellers](#resellers) (14)
- [Customers](#customers) (24)
- [Domains](#domains) (15)
- [Mailboxes](#mailboxes) (33)
- [Owners of mailboxes, without a sign-in](#owners-of-mailboxes-without-a-sign-in) (26)
- [Rules of a company for its mail](#rules-of-a-company-for-its-mail) (8)
- [Forwarders](#forwarders) (5)
- [Lists](#lists) (7)
- [Old mail from another provider](#old-mail-from-another-provider) (21)
- [Where is my email, and sign-ins](#where-is-my-email-and-sign-ins) (3)
- [Usage and limits](#usage-and-limits) (4)
- [Plans, prices, subscriptions, tax documents](#plans-prices-subscriptions-tax-documents) (24)
- [Plans, totals and shares from a selling portal](#plans-totals-and-shares-from-a-selling-portal) (7)
- [Messages to a selling portal](#messages-to-a-selling-portal) (7)
- [Wallets](#wallets) (7)
- [Payments](#payments) (6)
- [Brands](#brands) (11)
- [Support contacts](#support-contacts) (5)
- [Audit log](#audit-log) (2)
- [Abuse](#abuse) (9)
- [Mail servers](#mail-servers) (8)
- [Moves between mail servers](#moves-between-mail-servers) (6)
- [Monitoring](#monitoring) (2)
- [Backups](#backups) (2)
- [Health](#health) (2)
- [Types](#types)

## Signing in

### `POST /api/v1/auth/email/confirm`

Confirm a new sign-in address with the link sent to it. Ends all sessions
but the one that asked for the change.

- **Access:** without signing in
- **Body:** [ConfirmEmail](#confirmemail)
- **Answer:** `204` no content
- **Refusals:** `422`, `429`

### `POST /api/v1/auth/invitation/accept`

Accept an invitation by choosing a password.

- **Access:** without signing in
- **Body:** [NewPassword](#newpassword)
- **Answer:** `204` no content
- **Refusals:** `422`

### `POST /api/v1/auth/login`

Sign in with address and password.

- **Access:** without signing in
- **Body:** [Credentials](#credentials)
- **Answer:** `200` [SignIn](#signin)
- **Refusals:** `401`, `429`

### `POST /api/v1/auth/logout`

End the current session. Works from every network.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `401`

### `POST /api/v1/auth/mfa/verify`

Second step of a sign-in.

- **Access:** session
- **Body:** [Code](#code)
- **Answer:** `200` [SignIn](#signin)
- **Refusals:** `422`

### `POST /api/v1/auth/password/forgot`

Ask for a password reset email. The answer is always the same.

- **Access:** without signing in
- **Body:** [ForgotPassword](#forgotpassword)
- **Answer:** `202` no content
- **Refusals:** `429`

### `POST /api/v1/auth/password/reset`

Set a new password with a link from an email. Ends all sessions and all API keys.

- **Access:** without signing in
- **Body:** [NewPassword](#newpassword)
- **Answer:** `200` [PasswordReset](#passwordreset)
- **Refusals:** `422`

### `POST /api/v1/auth/refresh`

Exchange the refresh cookie for a new access token.

The only endpoint that trusts a cookie, so it also requires the portal's
own `Origin`: one of the three portals, or the address of a brand that is
switched on.

- **Access:** without signing in
- **Answer:** `200` [SignIn](#signin)
- **Refusals:** `401`, `403`, `429`

## Own account

### `GET /api/v1/me`

The signed-in user. Also answers before the second factor, so that the
portal knows which step comes next.

- **Access:** session
- **Answer:** `200` [Me](#me)
- **Refusals:** `401`, `403`

### `PATCH /api/v1/me`

Change your own name.

- **Access:** session
- **Body:** [RenameOwn](#renameown)
- **Answer:** `200` [Me](#me)
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/me/brand`

The brand that applies to the caller, the portal where they belong, and their
webmail.

- **Access:** session
- **Answer:** `200` [MyBrand](#mybrand)
- **Refusals:** `401`, `403`

### `POST /api/v1/me/email`

Ask for another sign-in address. It counts once the link sent to it was used,
within 24 hours. The answer does not say whether the address is already taken.

- **Access:** session
- **Body:** [ChangeEmail](#changeemail)
- **Answer:** `202` no content
- **Refusals:** `401`, `403`, `422`, `429`, `503`

### `GET /api/v1/me/login-history`

Sign-in attempts on your own account, newest first.

- **Access:** session
- **Query:**
  - `limit`: integer; 1 to 200, 50 by default
  - `cursor`: uuid; `next_cursor` of the previous page
- **Answer:** `200` [OwnSignIns](#ownsignins)

### `POST /api/v1/me/mfa/confirm`

Finish the setup with the first code from the app.

- **Access:** session
- **Body:** [Code](#code)
- **Answer:** `200` [MfaConfirmed](#mfaconfirmed)
- **Refusals:** `422`

### `POST /api/v1/me/mfa/disable`

Turn two-step sign-in off, unless the role or a personal permission
requires it.

- **Access:** session
- **Body:** [PasswordAndCode](#passwordandcode)
- **Answer:** `204` no content
- **Refusals:** `403`

### `POST /api/v1/me/mfa/recovery-codes`

Replace the recovery codes.

- **Access:** session
- **Body:** [PasswordAndCode](#passwordandcode)
- **Answer:** `200` [RecoveryCodes](#recoverycodes)
- **Refusals:** `403`

### `POST /api/v1/me/mfa/setup`

Start setting up an authenticator app.

- **Access:** session
- **Body:** [BeginMfaSetup](#beginmfasetup)
- **Answer:** `200` [MfaSetup](#mfasetup)
- **Refusals:** `403`

### `POST /api/v1/me/mfa/setup/email-code`

Send the code by email that the first setup of two-step sign-in needs.

- **Access:** session
- **Answer:** `202` no content
- **Refusals:** `403`, `429`

### `POST /api/v1/me/password`

Change your own password. Ends all sessions and starts a new one here. All your API keys end
too; `api_keys` of `GET /me` says before how many these are.

- **Access:** session
- **Body:** [ChangePassword](#changepassword)
- **Answer:** `200` [PasswordChanged](#passwordchanged)
- **Refusals:** `401`, `422`

### `GET /api/v1/me/sessions`

Own active sessions, most recent first.

- **Access:** session
- **Answer:** `200` [OwnSessions](#ownsessions)

### `DELETE /api/v1/me/sessions`

Sign out everywhere, or everywhere else.

- **Access:** session
- **Query:**
  - `keep_current`: boolean; Keep the session that makes this request
- **Answer:** `200` [EndedOwn](#endedown)

### `DELETE /api/v1/me/sessions/{id}`

End one of your own sessions.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `404`

### `GET /api/v1/me/support`

Whom the caller can ask for help: whoever sells to them.

`null` for the platform. `contact` is `null` if the seller has not entered
anything.

- **Access:** session
- **Answer:** `200` null or [SupportSeller](#supportseller)
- **Refusals:** `401`, `403`

### `GET /api/v1/me/tenant`

Your own organization, for its administrators.

- **Access:** session
- **Answer:** `200` [OwnTenant](#owntenant)
- **Refusals:** `401`, `403`

### `PATCH /api/v1/me/tenant`

Change the contact of your own organization. Absent fields stay as they are.
The name can only be changed by whoever is above it.

- **Access:** session
- **Body:** [ChangeContact](#changecontact)
- **Answer:** `200` [OwnTenant](#owntenant)
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/search`

Resellers, customers, domains and mailboxes in your scope by name.

- **Access:** session
- **Query:**
  - `q`: string; Part of a name or address, in any case. 2 to 200 characters; required
- **Answer:** `200` [SearchHits](#searchhits)
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/summary`

Figures of everything in your scope, for the first page of a portal.

- **Access:** session
- **Answer:** `200` [Dashboard](#dashboard)
- **Refusals:** `401`, `403`, `429`

## Users

### `GET /api/v1/roles`

The roles that you can give in a tenant, by invitation or by change.

- **Access:** session
- **Query:**
  - `reseller`: uuid; For users of this reseller. Your own tenant without both
  - `customer`: uuid; For users of this customer
- **Answer:** `200` list of [GrantableRole](#grantablerole)
- **Refusals:** `401`, `403`, `404`, `422`, `429`

### `GET /api/v1/users`

Users in your scope, newest first.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [UserStatus](#userstatus)
  - `reseller`: uuid; Only users of this reseller, without those of its customers
  - `customer`: uuid; Only users of this customer
  - `role`: [Role](#role)
  - `search`: string; Part of the address or the name, in any case
- **Answer:** `200` list of [User](#user)
- **Refusals:** `401`, `403`, `404`, `422`, `429`

### `POST /api/v1/users`

Invite a user by email.

- **Access:** session
- **Body:** [InviteUser](#inviteuser)
- **Answer:** `201` [User](#user)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/users/{id}`

One user.

- **Access:** session
- **Answer:** `200` [User](#user)
- **Refusals:** `404`

### `PATCH /api/v1/users/{id}`

Rename a user.

- **Access:** session
- **Body:** [RenameUser](#renameuser)
- **Answer:** `200` [User](#user)
- **Refusals:** `404`

### `DELETE /api/v1/users/{id}`

Cancel an invitation that was not accepted. Deletes the user, so that the
address can be invited again.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `404`, `409`

### `POST /api/v1/users/{id}/block`

Block a user at once and end their sessions.

- **Access:** session
- **Answer:** `200` [User](#user)
- **Refusals:** `404`, `409`

### `POST /api/v1/users/{id}/invitation`

Send a new invitation; the old link stops working.

- **Access:** session
- **Answer:** `202` no content
- **Refusals:** `404`, `409`

### `POST /api/v1/users/{id}/mfa/reset`

Remove a user's second factor, for example after a lost phone.

- **Access:** session
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `204` no content
- **Refusals:** `403`, `404`

### `GET /api/v1/users/{id}/permissions`

Set the permissions of a staff member.
What this person was given on top of the role, and what you could give.

- **Access:** session
- **Answer:** `200` [UserPermissions](#userpermissions)
- **Refusals:** `401`, `403`, `404`, `429`

### `PUT /api/v1/users/{id}/permissions`

Set the personal permissions of a user.

- **Access:** session
- **Body:** [SetPermissions](#setpermissions)
- **Answer:** `200` [User](#user)
- **Refusals:** `403`, `404`, `422`

### `POST /api/v1/users/{id}/restore`

Let a blocked user sign in again.

- **Access:** session
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `200` [User](#user)
- **Refusals:** `404`

### `PUT /api/v1/users/{id}/role`

Change a user's role. Ends the user's sessions.

- **Access:** session
- **Body:** [SetRole](#setrole)
- **Answer:** `200` [User](#user)
- **Refusals:** `403`, `404`, `409`

### `DELETE /api/v1/users/{id}/sessions`

End all sessions of a user.

- **Access:** session
- **Answer:** `200` [Ended](#ended)
- **Refusals:** `404`

## API keys

### `GET /api/v1/api-keys`

API keys, newest first, also expired and revoked ones.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `user`: uuid; Keys of this user, whom you manage. Your own if absent
- **Answer:** `200` list of [ApiKey](#apikey)
- **Refusals:** `403`, `404`

### `POST /api/v1/api-keys`

Create an API key that acts for you.

It can do what you choose here and what you may do yourself at the time. It
never works for your own account, passwords of existing mailboxes, users,
other API keys or money. All your keys are revoked when your password changes
or your two-step sign-in is reset. Customers need a plan with API access.

- **Access:** session
- **Body:** [CreateApiKey](#createapikey)
- **Answer:** `201` [CreatedApiKey](#createdapikey)
- **Refusals:** `401`, `403`, `409`, `422`

### `DELETE /api/v1/api-keys/{id}`

Revoke an API key of your own or of a user you manage. Works at once and
cannot be undone.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `403`, `404`

## Resellers

### `GET /api/v1/resellers`

Resellers in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [TenantStatus](#tenantstatus)
  - `parent`: uuid; Only resellers below this master reseller
  - `search`: string; Part of the name, in any case
  - `external_id`: string; Exactly this number of another portal. Only for the platform
- **Answer:** `200` list of [Reseller](#reseller)
- **Refusals:** `403`, `404`

### `POST /api/v1/resellers`

Create a reseller.

- **Access:** session or API key
- **Body:** [CreateReseller](#createreseller)
- **Answer:** `201` [Reseller](#reseller)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/resellers/{id}`

One reseller.

- **Access:** session or API key
- **Answer:** `200` [Reseller](#reseller)
- **Refusals:** `404`

### `PATCH /api/v1/resellers/{id}`

Change name or contact. Absent fields stay as they are.

- **Access:** session or API key
- **Body:** [ChangeTenant](#changetenant)
- **Answer:** `200` [Reseller](#reseller)
- **Refusals:** `404`, `422`

### `POST /api/v1/resellers/{id}/close`

Close a reseller that has no open customers or resellers. Keeps all data.

With an API key only if another portal sells and bills. Ends its total, which restoring does
not bring back.

- **Access:** session or API key
- **Answer:** `200` [Reseller](#reseller)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/resellers/{id}/first-administrator`

Invite the one who will administer a new reseller. As for a customer.

- **Access:** session or API key
- **Body:** [FirstAdministrator](#firstadministrator)
- **Answer:** `200` [User](#user); `201` [User](#user)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/resellers/{id}/restore`

Undo a suspension or closure.

- **Access:** session or API key
- **Answer:** `200` [Reseller](#reseller)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/resellers/{id}/shares`

Who has which part of a reseller's total: its customers and the resellers right below it,
newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
- **Answer:** `200` list of [Share](#share)
- **Refusals:** `403`, `404`

### `GET /api/v1/resellers/{id}/sign-in-rules/portal`

How the people of a reseller sign in to the portal.

Its customers and the resellers below it have rules of their own.

- **Access:** session
- **Answer:** `200` [PortalRules](#portalrules)
- **Refusals:** `403`, `404`

### `PUT /api/v1/resellers/{id}/sign-in-rules/portal`

Require two-step sign-in or certain networks from the people of a reseller.

Works at once, also for open sessions and API keys. Never for people above the reseller.
Needs an administrator of the reseller, or somebody above it.

- **Access:** session
- **Body:** [SetPortalRules](#setportalrules)
- **Answer:** `200` [PortalRules](#portalrules)
- **Refusals:** `403`, `404`, `422`, `429`

### `POST /api/v1/resellers/{id}/suspend`

Stop sign-in for everyone in and below the reseller.

- **Access:** session or API key
- **Body:** [Suspend](#suspend)
- **Answer:** `200` [Reseller](#reseller)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/resellers/{id}/total`

What a reseller may divide, and how much of it is given away.

- **Access:** session or API key
- **Answer:** `200` [ResellerTotal](#resellertotal)
- **Refusals:** `403`, `404`

### `PUT /api/v1/resellers/{id}/total`

Give a reseller a total to divide, or change it. At once, in both directions.

The platform does it for every reseller (`plans:assign`), a master for a reseller right below
it and out of its own total. Another plan also goes to all shares. Less than what was given
away is `DOES_NOT_FIT`, more than the master has left is `LIMIT_REACHED`; `fields` has the
numbers. Only with `BILLING_ELSEWHERE=on`.

- **Access:** session or API key
- **Body:** [SetTotal](#settotal)
- **Answer:** `200` [ResellerTotal](#resellertotal)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/resellers/{id}/total`

Take the total of a reseller away. Only while nobody has a part of it.

- **Access:** session or API key
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`

## Customers

### `GET /api/v1/customers`

Customers in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [TenantStatus](#tenantstatus)
  - `reseller`: uuid; Only customers directly under this reseller
  - `search`: string; Part of the name, in any case
  - `external_id`: string; Exactly this number of another portal. Only for the platform
- **Answer:** `200` list of [Customer](#customer)
- **Refusals:** `403`, `404`

### `POST /api/v1/customers`

Create a customer.

- **Access:** session or API key
- **Body:** [CreateCustomer](#createcustomer)
- **Answer:** `201` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/customers/export`

Customers in your scope as a CSV file of at most 100,000 lines.

- **Access:** session or API key
- **Query:**
  - `status`: [TenantStatus](#tenantstatus)
  - `reseller`: uuid; Only customers directly under this reseller
  - `search`: string; Part of the name, in any case
- **Answer:** `200` `text/csv`
- **Refusals:** `403`, `404`, `422`, `429`

### `GET /api/v1/customers/{id}`

One customer.

- **Access:** session or API key
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `404`

### `PATCH /api/v1/customers/{id}`

Change name or contact. Absent fields stay as they are.

- **Access:** session or API key
- **Body:** [ChangeTenant](#changetenant)
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `404`, `422`

### `POST /api/v1/customers/{id}/close`

Close a customer. Keeps all data, but ends the plan or subscription.

With an API key only if another portal sells and bills, because what was paid is lost.
Restoring does not bring the plan back.

- **Access:** session or API key
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/customers/{id}/erase`

Erase the personal data of a closed customer. Only for the platform, and for good.

Its name, contact, users and their sign-ins go, and the names in the audit log. Invoices,
payments and the addresses on them stay, because the law wants them kept. The customer
must have no domain, mailbox or forwarding address any more. It is done within minutes:
`erased_at` says when.

- **Access:** session
- **Body:** [EraseCustomer](#erasecustomer)
- **Answer:** `202` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/customers/{id}/first-administrator`

Invite the one who will administer a new customer.

Only while nobody administers it yet. The same address again gets a new link and the answer
is `200`; another address takes the place of an invitation that nobody has accepted. Also for
API keys that may give plans, which can do nothing else with users.

- **Access:** session or API key
- **Body:** [FirstAdministrator](#firstadministrator)
- **Answer:** `200` [User](#user); `201` [User](#user)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/customers/{id}/move`

Give a customer to another reseller, with users and history. The previous
reseller loses access at once.

- **Access:** session
- **Body:** [MoveCustomer](#movecustomer)
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/customers/{id}/password-help`

Whether owners can replace a forgotten mailbox password themselves.

- **Access:** session or API key
- **Answer:** `200` [PasswordHelp](#passwordhelp)
- **Refusals:** `403`, `404`

### `PUT /api/v1/customers/{id}/password-help`

Allow owners to replace a forgotten mailbox password, or not.

Off, no code is sent and none works any more. The private addresses stay.

- **Access:** session
- **Body:** [PasswordHelp](#passwordhelp)
- **Answer:** `200` [PasswordHelp](#passwordhelp)
- **Refusals:** `403`, `404`

### `POST /api/v1/customers/{id}/restore`

Undo a suspension or closure.

- **Access:** session or API key
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`

### `PUT /api/v1/customers/{id}/share`

Give a customer a share of its reseller's total, or change it. At once, in both directions.

Its plan is then the one of that total. More than the total has left is `LIMIT_REACHED`, less
than the customer uses is `DOES_NOT_FIT`; `fields` has the numbers. While the total is not
paid, a share can only become smaller (`UNPAID`). The first share ends an open subscription
and a block for not paying, except one that the platform set. Only with
`BILLING_ELSEWHERE=on`.

- **Access:** session or API key
- **Body:** [SetShare](#setshare)
- **Answer:** `200` [GivenPlan](#givenplan)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/customers/{id}/share`

Take the share of a customer away. It cannot send then; its mail is kept and still arrives.

- **Access:** session or API key
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/customers/{id}/sign-in-rules/countries`

Whether people are told about sign-ins from a new country.

- **Access:** session or API key
- **Answer:** `200` [CountryWarnings](#countrywarnings)
- **Refusals:** `403`, `404`

### `PUT /api/v1/customers/{id}/sign-in-rules/countries`

Tell people about sign-ins from a new country, or not.

- **Access:** session
- **Body:** [ChangeCountryWarnings](#changecountrywarnings)
- **Answer:** `200` [CountryWarnings](#countrywarnings)
- **Refusals:** `403`, `404`

### `GET /api/v1/customers/{id}/sign-in-rules/mailboxes`

How the owners of the mailboxes of a customer sign in, and how far they are.

- **Access:** session or API key
- **Answer:** `200` [MailboxSignInRules](#mailboxsigninrules)
- **Refusals:** `403`, `404`

### `PUT /api/v1/customers/{id}/sign-in-rules/mailboxes`

Change how the owners of the mailboxes of a customer sign in.

When the time for two-step sign-in is over, the password alone opens nothing until the owner
has set it up. Mail arrives, and app passwords from before go on working.

- **Access:** session
- **Body:** [ChangeSignInRules](#changesigninrules)
- **Answer:** `200` [MailboxSignInRules](#mailboxsigninrules)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/customers/{id}/sign-in-rules/mailboxes/preview`

Who signed in from outside a list of networks in the last 30 days.

Changes nothing. Ask before you save the list: these people could not open their mailboxes
any more. Without `mail-log:read` the answer has only numbers.

- **Access:** session or API key
- **Body:** [PreviewNetworks](#previewnetworks)
- **Answer:** `200` [NetworksPreview](#networkspreview)
- **Refusals:** `403`, `404`, `422`

### `GET /api/v1/customers/{id}/sign-in-rules/phones`

Whether the phones of a customer may synchronize by ActiveSync.

- **Access:** session or API key
- **Answer:** `200` [PhoneRules](#phonerules)
- **Refusals:** `403`, `404`

### `PUT /api/v1/customers/{id}/sign-in-rules/phones`

Change whether the phones of a customer may synchronize by ActiveSync.

Each mailbox has a switch of its own, `allowed.active_sync`, which is on at first. A phone
that synchronizes is refused within seconds after this is off; IMAP, calendar and contacts go
on.

- **Access:** session
- **Body:** [ChangePhoneRules](#changephonerules)
- **Answer:** `200` [PhoneRules](#phonerules)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/customers/{id}/sign-in-rules/portal`

How the people of a customer sign in to the portal.

- **Access:** session
- **Answer:** `200` [PortalRules](#portalrules)
- **Refusals:** `403`, `404`

### `PUT /api/v1/customers/{id}/sign-in-rules/portal`

Require two-step sign-in or certain networks from the people of a customer.

Works at once, also for open sessions and API keys. Never for people above the customer.
Needs an administrator of the customer, or somebody above it.

- **Access:** session
- **Body:** [SetPortalRules](#setportalrules)
- **Answer:** `200` [PortalRules](#portalrules)
- **Refusals:** `403`, `404`, `422`, `429`

### `POST /api/v1/customers/{id}/suspend`

Stop sign-in for the customer's users.

- **Access:** session or API key
- **Body:** [Suspend](#suspend)
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`

## Domains

### `GET /api/v1/domains`

Domains in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [DomainStatus](#domainstatus)
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `search`: string; Part of the name, in any case
  - `problems`: boolean; Only active domains with a DNS record that is wrong
  - `being_prepared`: boolean; Only domains that are proven and wait for a place
  - `customer_active`: boolean; Only of customers that are neither suspended nor closed: others can get no new addresses
  - `mail_node`: uuid; The mail server they are on. Needs `mail-nodes:read`, which only the platform has
- **Answer:** `200` list of [Domain](#domain)
- **Refusals:** `403`, `404`

### `POST /api/v1/domains`

Add a domain.

The answer has a TXT record to publish as proof of ownership. It is looked up
regularly for 30 days. After the proof the domain is set up on the mail
server, and `records` then lists what mail needs.

- **Access:** session or API key
- **Body:** [AddDomain](#adddomain)
- **Answer:** `201` [DomainDetail](#domaindetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/domains/{id}`

One domain, with the DNS records it needs and what was found.

- **Access:** session or API key
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `404`

### `DELETE /api/v1/domains/{id}`

Delete a domain.

Without proof of ownership it is gone at once. Otherwise it is `deleting`
until the mail server has removed it.

- **Access:** session or API key
- **Answer:** `204` no content
- **Refusals:** `403`, `404`

### `PUT /api/v1/domains/{id}/catch-all`

Choose who gets the mail to names that nobody has.

That is mostly junk, and it counts towards the size of the mailbox. While the mailbox is
suspended or deleted, unknown names are refused (`catch_all.works`).

- **Access:** session or API key
- **Body:** [SetCatchAll](#setcatchall)
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `400`, `401`, `403`, `404`, `409`, `422`, `429`

### `DELETE /api/v1/domains/{id}/catch-all`

Refuse mail to names that nobody has.

- **Access:** session or API key
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `400`, `401`, `403`, `404`, `409`, `429`

### `POST /api/v1/domains/{id}/check`

Look the records up now.

This happens in the background: the answer has the state from before. Read
the domain again after a few seconds.

- **Access:** session or API key
- **Answer:** `202` [DomainDetail](#domaindetail)
- **Refusals:** `403`, `404`

### `POST /api/v1/domains/{id}/cloudflare/apply`

Publish the records at Cloudflare.

The answer shows the state afterwards.

- **Access:** session or API key
- **Body:** [CloudflareApply](#cloudflareapply)
- **Answer:** `200` [CloudflarePlan](#cloudflareplan)
- **Refusals:** `403`, `404`, `409`, `422`, `429`, `503`

### `POST /api/v1/domains/{id}/cloudflare/preview`

What publishing the records at Cloudflare would change.

Changes nothing. `conflict` marks existing records that are in the way.

- **Access:** session or API key
- **Body:** [CloudflarePreview](#cloudflarepreview)
- **Answer:** `200` [CloudflarePlan](#cloudflareplan)
- **Refusals:** `403`, `404`, `409`, `422`, `429`, `503`

### `GET /api/v1/domains/{id}/dmarc`

What other mail providers report about mail with this domain as its sender.

The last 90 days, oldest first, as one page. Anybody can send such reports, so the
figures are a hint.

- **Access:** session or API key
- **Answer:** `200` list of [DmarcDay](#dmarcday)
- **Refusals:** `403`, `404`

### `PUT /api/v1/domains/{id}/mail-node`

Choose the mail server of a domain that is on none yet.

Once it is on one (`mail_node`), this is refused with 409. If the chosen server
is not active, does not answer or has no room when the ownership is proven, the
platform takes another one.

- **Access:** session
- **Body:** [ChooseMailNode](#choosemailnode)
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `400`, `401`, `403`, `404`, `409`, `422`, `429`, `503`

### `PUT /api/v1/domains/{id}/main`

Make a domain a second name of another one.

Every mailbox, alias, list and forwarding address of the main domain then exists here as
well, also each that is made later. Names that are in use here already stay as they are.
Until SPF and DKIM of this domain are right, nobody can send with its addresses.

- **Access:** session or API key
- **Body:** [SetMainDomain](#setmaindomain)
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `400`, `401`, `403`, `404`, `409`, `422`, `429`

### `DELETE /api/v1/domains/{id}/main`

End that a domain is a second name.

The names of the main domain no longer exist here. Mail that has arrived stays.

- **Access:** session or API key
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `400`, `401`, `403`, `404`, `409`, `429`

### `POST /api/v1/domains/{id}/restore`

Lift the suspension of a domain.

- **Access:** session or API key
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `403`, `404`

### `POST /api/v1/domains/{id}/suspend`

Stop mail for a domain.

Nobody can sign in or send, and mail to it is refused. Stored mail is kept.
Not available to the customer itself.

- **Access:** session or API key
- **Body:** [Suspend](#suspend)
- **Answer:** `200` [DomainDetail](#domaindetail)
- **Refusals:** `403`, `404`, `409`

## Mailboxes

### `GET /api/v1/aliases`

Further addresses of the mailboxes in your scope, newest first. They are
changed at their mailbox.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid; `next_cursor` of the previous page
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `domain`: uuid
  - `search`: string; Part of the address, in any case
- **Answer:** `200` list of [Alias](#alias)
- **Refusals:** `401`, `403`, `404`, `422`, `429`

### `GET /api/v1/mailboxes`

Mailboxes in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `kind`: [MailboxKind](#mailboxkind)
  - `status`: [MailboxStatus](#mailboxstatus)
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `domain`: uuid
  - `import`: uuid
  - `search`: string; Part of the address, in any case
  - `nearly_full`: boolean; Only those that use 80 percent of their storage or more
  - `unused_since`: date; Only active ones of persons without a sign-in since this day, in Indian time. Needs `mail-log:read` as well, and is noted in the audit log
  - `absence`: boolean; Only those with an automatic reply that has not ended
  - `awaiting_password`: boolean; Only those whose owner has not chosen a password yet
  - `two_step`: [TwoStepFilter](#twostepfilter); Mailboxes of people by two-step sign-in. `missing`: neither set up, nor locked, nor exempt
  - `inside_only`: boolean; Only those that are for the inside of the company, or only the others
- **Answer:** `200` list of [Mailbox](#mailbox)
- **Refusals:** `403`, `404`

### `POST /api/v1/mailboxes`

Create a mailbox.

The mail server gets it in the background: the mailbox is `provisioning`
until then. With the same `Idempotency-Key`, a repeated request returns the
mailbox of the first, but not its link.

- **Access:** session or API key
- **Query:**
  - `Idempotency-Key`: string or null
- **Body:** [CreateMailbox](#createmailbox)
- **Answer:** `202` [InvitedMailbox](#invitedmailbox)
- **Refusals:** `403`, `409`, `422`

### `POST /api/v1/mailboxes/bulk`

Suspend, restore, delete, change or remind up to 100 mailboxes.

Each mailbox stands alone: what fails for one is done for the others, and `results` says so
for each. The checks are those of the same action for one mailbox, and each counts as one
change in the hourly limit. Deleted mailboxes can be restored for 30 days; deleting for good
is only possible one by one. After a deletion of several, the administrators of the customer
get an email.

- **Access:** session or API key
- **Body:** [ManyMailboxes](#manymailboxes)
- **Answer:** `200` [ManyMailboxesDone](#manymailboxesdone)
- **Refusals:** `403`, `422`

### `GET /api/v1/mailboxes/export`

Mailboxes in your scope as a CSV file of at most 100,000 lines.

The last sign-ins are in it only with `mail-log:read`.

- **Access:** session or API key
- **Query:**
  - `kind`: `person`, `shared`
  - `status`: [MailboxStatus](#mailboxstatus)
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `domain`: uuid
  - `import`: uuid
  - `search`: string; Part of the address, in any case
  - `nearly_full`: boolean; Only those that use 80 percent of their storage or more
  - `unused_since`: date; Only active ones of persons without a sign-in since this day, in Indian time. Needs `mail-log:read` as well, and is noted in the audit log
  - `absence`: boolean; Only those with an automatic reply that has not ended
  - `awaiting_password`: boolean; Only those whose owner has not chosen a password yet
  - `two_step`: [TwoStepFilter](#twostepfilter); Mailboxes of people by two-step sign-in. `missing`: neither set up, nor locked, nor exempt
  - `inside_only`: boolean; Only those that are for the inside of the company, or only the others
- **Answer:** `200` `text/csv`
- **Refusals:** `403`, `404`, `422`, `429`

### `POST /api/v1/mailboxes/import`

Create many mailboxes from a CSV file.

All rows are checked first. If one has an error nothing is created, and
`fields` names each wrong cell as `row.column`, with the header as row 1.
Missing passwords are generated and appear only in this answer. A repeated
request with the same `Idempotency-Key` creates nothing and has no passwords.

- **Access:** session or API key
- **Query:**
  - `Idempotency-Key`: string or null
- **Body:** [ImportMailboxes](#importmailboxes)
- **Answer:** `202` [ImportResult](#importresult)
- **Refusals:** `403`, `409`, `422`

### `GET /api/v1/mailboxes/imports/{id}`

How far an import is.

- **Access:** session or API key
- **Answer:** `200` [Import](#import)
- **Refusals:** `404`

### `GET /api/v1/mailboxes/{id}`

One mailbox.

- **Access:** session or API key
- **Answer:** `200` [Mailbox](#mailbox)
- **Refusals:** `404`

### `PATCH /api/v1/mailboxes/{id}`

Change the name, the size or the allowed uses of a mailbox.

`allowed.sending` covers mail programs and webmail. Each change of `allowed`
closes all open connections of the mailbox, also those that stay allowed:
mail programs connect again by themselves. Mail programs show a use that is
off as a wrong password or as an error of the server. A suspension applies
besides and does not change what is chosen here.

- **Access:** session or API key
- **Body:** [ChangeMailbox](#changemailbox)
- **Answer:** `200` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/mailboxes/{id}`

Delete a mailbox.

It is closed at once: nobody can sign in, and mail to it is refused. It can
be restored for 30 days and is then destroyed with all mail. Its address stays taken for that
time, unless it is given away with `release_address`.

- **Access:** session or API key
- **Query:**
  - `permanent`: boolean; Destroy it now. This cannot be undone. Its address is free after 15 to 30 minutes
  - `release_address`: boolean; Give its address and aliases away, so that others can have them. That usually takes 15 to 30 minutes, and longer while mail still waits for them. Not with `permanent`. Also for a mailbox that is deleted already
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `202` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/mailboxes/{id}/absence`

The automatic reply of a mailbox, set by whoever manages it.

Also when it has ended, for 30 days. One that the owner has set in the webmail is not here.

- **Access:** session or API key
- **Answer:** `200` [AbsenceOf](#absenceof)
- **Refusals:** `403`, `404`

### `PUT /api/v1/mailboxes/{id}/absence`

Set the automatic reply of a mailbox.

Whoever writes gets one answer in 30 days; lists and other automatic mail get none. It
replaces the one before, also one that the owner has set in the webmail. The owner sees it
there and can change it or turn it off, and then it stays off. If the owner's provider sets
it, the administrators of the customer get an email.

- **Access:** session or API key
- **Body:** [SetAbsence](#setabsence)
- **Answer:** `202` [AbsenceOf](#absenceof)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/mailboxes/{id}/absence`

End the automatic reply of a mailbox.

Filters of the owner that were resting for it run again. If there is none, nothing happens.

- **Access:** session or API key
- **Answer:** `202` [AbsenceOf](#absenceof)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/mailboxes/{id}/address`

Give a mailbox another address.

The old address stays as an alias: mail to it arrives, and mail programs can go on signing in
with it. Mail, password, members and lists stay. A mailbox can have 3 new addresses in 30 days.

- **Access:** session or API key
- **Body:** [NewMailboxAddress](#newmailboxaddress)
- **Answer:** `202` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `PUT /api/v1/mailboxes/{id}/aliases`

Replace the aliases of a mailbox.

An alias that is taken away is free for others at once. One that was once the address of the
mailbox is free usually after 15 to 30 minutes, so that nobody gets mail that was on its way to
its owner. `409` while somebody signs in to a portal with a name that would go.

- **Access:** session or API key
- **Body:** [SetAliases](#setaliases)
- **Answer:** `200` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/mailboxes/{id}/app-passwords`

App passwords and API keys of a mailbox, as the mail server last had them.

The owner makes them on the page of owners; their secrets are shown only there and
only once. If the last check is older than a minute, this request asks for a
new one: `checking` is then true, and the list is current a few seconds later.

- **Access:** session or API key
- **Answer:** `200` [AppPasswords](#apppasswords)
- **Refusals:** `403`, `404`, `409`

### `DELETE /api/v1/mailboxes/{id}/app-passwords`

Revoke all app passwords and API keys of a mailbox.

Done within seconds; `pending` is true until then. The programs that use
them are signed out. The password of the mailbox stays as it is: if someone
else may know it, set a new one instead, which revokes these as well.

- **Access:** session or API key
- **Answer:** `202` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/mailboxes/{id}/connection`

What the owner of a mailbox enters in a mail program, and their webmail. A shared mailbox
has no sign-in of its own: its members find it in theirs.

- **Access:** session or API key
- **Answer:** `200` [Connection](#connection)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/mailboxes/{id}/handover`

Hand the mailbox of a person over to colleagues.

For somebody who has left. The mailbox is closed and keeps its mail, and a new shared mailbox
gets its address and aliases, so nothing sent to them is lost. If wanted, the old mail is copied
into a folder with the name of the person. `handed_over` says how far that is. The closed mailbox
counts in the subscription until it is deleted.

- **Access:** session or API key
- **Body:** [HandOverMailbox](#handovermailbox)
- **Answer:** `202` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/mailboxes/{id}/handover`

Take the hand-over of a mailbox back.

The person gets the address and the aliases back. The shared mailbox stays with all its mail,
under another address. If old mail was copied, nobody knows the password of the person's mailbox
any more, so it needs a new one.

If the shared mailbox was destroyed or gave the address away, somebody else may have it. Then the
answer is 409 with the code `ADDRESS_TAKEN`, and `address` names another one for the person.

- **Access:** session or API key
- **Body:** [TakeHandoverBack](#takehandoverback)
- **Answer:** `202` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/mailboxes/{id}/invitation`

Invite the owner of a mailbox to choose a password.

The link works once and for 3 days; earlier ones stop working. Not possible with an API
key, because whoever has the link opens the mail that is already there.

- **Access:** session
- **Body:** [InviteAgain](#inviteagain)
- **Answer:** `202` [InvitedMailbox](#invitedmailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/mailboxes/{id}/invitation`

Cancel the invitation to a mailbox.

Its link stops working. The mailbox stays as it is; without a password of its owner it
needs a new invitation or a password.

- **Access:** session
- **Answer:** `200` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/mailboxes/{id}/members`

Who can open a shared mailbox.

- **Access:** session or API key
- **Answer:** `200` [SharedMailboxMembers](#sharedmailboxmembers)
- **Refusals:** `403`, `404`, `409`

### `PUT /api/v1/mailboxes/{id}/members`

Choose who can open a shared mailbox.

Every member can read, answer and delete all of its mail. Whoever is no longer a member
loses it within seconds, also in programs that are open.

- **Access:** session or API key
- **Body:** [ChangeMembers](#changemembers)
- **Answer:** `200` [SharedMailboxMembers](#sharedmailboxmembers)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/mailboxes/{id}/memberships`

What a mailbox belongs to: read this before you delete one.

- **Access:** session or API key
- **Answer:** `200` [Memberships](#memberships)
- **Refusals:** `403`, `404`

### `POST /api/v1/mailboxes/{id}/password`

Set a new password for a mailbox.

Mail programs and webmail are signed out within seconds, and app passwords
and API keys of the mailbox end. The audit log shows who did
it, also to the customer. Not possible with an API key, because it opens the
mail that is already there.

- **Access:** session
- **Body:** [NewMailboxPassword](#newmailboxpassword)
- **Answer:** `202` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/mailboxes/{id}/phones`

Phones that synchronize a mailbox by ActiveSync, as the mail server last had them.

If the last check is older than a minute, this request asks for a new one: `checking` is then
true, and the list is current a few seconds later.

- **Access:** session or API key
- **Answer:** `200` [Phones](#phones)
- **Refusals:** `403`, `404`, `409`

### `DELETE /api/v1/mailboxes/{id}/phones/{phone}`

Remove a phone from a mailbox.

It gets nothing more, and what it has stays on it: nothing is erased. While its app password
is right it comes back by itself, so the owner removes that as well, or `allowed.active_sync`
is turned off.

- **Access:** session or API key
- **Answer:** `202` [Phones](#phones)
- **Refusals:** `403`, `404`, `409`

### `DELETE /api/v1/mailboxes/{id}/recovery`

Remove the private address of a mailbox.

The owner can no longer replace a forgotten password with it, and is told.

- **Access:** session
- **Answer:** `200` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/mailboxes/{id}/restore`

Take a deletion back, or lift a suspension.

A deleted mailbox returns to the state it had: if it was suspended, it is
suspended again. If its address was given away, it comes back with it as long as nobody else
has it. Otherwise the answer is 409 with the code `ADDRESS_TAKEN`, and another address in the
same domain is needed. The body can be left out.

- **Access:** session or API key
- **Body:** [RestoreMailbox](#restoremailbox) or null
- **Answer:** `200` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/mailboxes/{id}/sending`

How much a mailbox sent: the last 24 hours, and the last 30 days.

- **Access:** session or API key
- **Answer:** `200` [Sending](#sending)
- **Refusals:** `403`, `404`

### `POST /api/v1/mailboxes/{id}/suspend`

Suspend a mailbox.

Nobody can sign in or send. Incoming mail is still stored, except with the
reason `abuse`: then it is refused.

- **Access:** session or API key
- **Body:** [Suspend](#suspend)
- **Answer:** `200` [Mailbox](#mailbox)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/mailboxes/{id}/two-step/link`

Make a link with which the owner of a mailbox sets up two-step sign-in.

For somebody whose mailbox waits, or whose phone is gone. The link works once and for 24
hours, and only together with the password of the mailbox; earlier ones stop working. The
owner is told.

- **Access:** session
- **Body:** [NewSecurityLink](#newsecuritylink)
- **Answer:** `202` [LinkedMailbox](#linkedmailbox)
- **Refusals:** `403`, `404`, `409`, `422`

## Owners of mailboxes, without a sign-in

### `POST /api/v1/mailbox-password/code`

Exchange a code for a link that sets the password. Every refusal is the same.

- **Access:** without signing in
- **Body:** [MailboxCode](#mailboxcode)
- **Answer:** `200` [CodeAccepted](#codeaccepted)
- **Refusals:** `422`, `429`

### `POST /api/v1/mailbox-password/forgot`

Ask for a code to the private address of a mailbox. The answer is always the same.

Sets a cookie: the code works only in this browser, for 15 minutes.

- **Access:** without signing in
- **Body:** [WhichMailbox](#whichmailbox)
- **Answer:** `202` no content
- **Refusals:** `429`

### `POST /api/v1/mailbox-password/open`

Look at a link that chooses the password of a mailbox. Does not use it up.

- **Access:** without signing in
- **Body:** [LinkToken](#linktoken)
- **Answer:** `200` [PasswordLink](#passwordlink)
- **Refusals:** `409`, `422`, `429`

### `POST /api/v1/mailbox-password/set`

Choose the password of a mailbox with a link. App passwords end, two-step sign-in stays.

- **Access:** without signing in
- **Body:** [ChosenPassword](#chosenpassword)
- **Answer:** `204` no content
- **Refusals:** `409`, `422`, `429`

### `GET /api/v1/mailbox-phone-profile/{token}`

Get the settings of a mailbox for an iPhone, from the link in the QR code.

- **Access:** without signing in
- **Answer:** `200` `application/x-apple-aspen-config`
- **Refusals:** `404`, `429`

### `POST /api/v1/mailbox-recovery/change`

Add a private address. It gets a link to confirm it.

- **Access:** without signing in
- **Body:** [NameAddress](#nameaddress)
- **Answer:** `202` no content
- **Refusals:** `409`, `422`, `429`

### `POST /api/v1/mailbox-recovery/confirm`

Confirm a private address. It works after 7 days, or at once if it worked before.

The address from before and the administrators are told at once.

- **Access:** without signing in
- **Body:** [LinkToken](#linktoken)
- **Answer:** `200` [MailboxRecovery](#mailboxrecovery)
- **Refusals:** `409`, `422`, `429`

### `POST /api/v1/mailbox-recovery/open`

Look at a link about a private address. Does not use it up.

- **Access:** without signing in
- **Body:** [LinkToken](#linktoken)
- **Answer:** `200` [RecoveryLink](#recoverylink)
- **Refusals:** `409`, `422`, `429`

### `POST /api/v1/mailbox-recovery/request`

Ask for a link into the mailbox, to add a private address. The answer is always the same.

- **Access:** without signing in
- **Body:** [WhichMailbox](#whichmailbox)
- **Answer:** `202` no content
- **Refusals:** `429`

### `POST /api/v1/mailbox-recovery/undo`

Bring back the private address from before a change. It works again at once.

- **Access:** without signing in
- **Body:** [LinkToken](#linktoken)
- **Answer:** `204` no content
- **Refusals:** `409`, `422`, `429`

### `GET /api/v1/mailbox-security`

How the mailbox of the owner is opened.

- **Access:** without signing in
- **Answer:** `200` [MailboxSecurity](#mailboxsecurity)
- **Refusals:** `401`, `429`

### `POST /api/v1/mailbox-security/app-passwords`

Make an app password for a phone or a mail program. Takes some seconds.

- **Access:** without signing in
- **Body:** [CreateAppPassword](#createapppassword)
- **Answer:** `201` [CreatedAppPassword](#createdapppassword)
- **Refusals:** `401`, `403`, `409`, `422`, `429`, `503`

### `DELETE /api/v1/mailbox-security/app-passwords`

Remove all app passwords of a mailbox.

- **Access:** without signing in
- **Answer:** `200` [MailboxSecurity](#mailboxsecurity)
- **Refusals:** `401`, `409`, `429`

### `DELETE /api/v1/mailbox-security/app-passwords/{app_password}`

Remove one app password of a mailbox.

- **Access:** without signing in
- **Answer:** `200` [MailboxSecurity](#mailboxsecurity)
- **Refusals:** `401`, `404`, `409`, `429`

### `POST /api/v1/mailbox-security/close`

Sign out of the page of owners.

- **Access:** without signing in
- **Answer:** `204` no content

### `POST /api/v1/mailbox-security/link`

Look at a link to the page of owners. Does not use it up.

- **Access:** without signing in
- **Body:** [LinkToken](#linktoken)
- **Answer:** `200` [SecurityLink](#securitylink)
- **Refusals:** `422`, `429`

### `POST /api/v1/mailbox-security/open`

Sign in to the page of owners.

Sets a cookie for 15 minutes. `MFA_REQUIRED`: the password is right, and a code or a recovery
code is missing. Everything else that is wrong gives the same answer, whether there is such a
mailbox or not.

- **Access:** without signing in
- **Body:** [OpenMailbox](#openmailbox)
- **Answer:** `200` [MailboxSecurity](#mailboxsecurity)
- **Refusals:** `401`, `403`, `409`, `422`, `429`, `503`

### `POST /api/v1/mailbox-security/password`

Change the password of a mailbox as its owner.

All other sign-ins and all app passwords end; two-step sign-in stays.

- **Access:** without signing in
- **Body:** [NewOwnPassword](#newownpassword)
- **Answer:** `200` [MailboxSecurity](#mailboxsecurity)
- **Refusals:** `401`, `403`, `409`, `422`, `429`, `503`

### `POST /api/v1/mailbox-security/phone-profile`

Make the settings of a mailbox for an iPhone: mail, calendar and contacts, as far as they are
allowed. Never with a password, for which the iPhone asks.

- **Access:** without signing in
- **Answer:** `201` [PhoneProfile](#phoneprofile)
- **Refusals:** `401`, `409`, `429`

### `GET /api/v1/mailbox-security/phones`

Phones that synchronize the mailbox of the owner by ActiveSync.

- **Access:** without signing in
- **Answer:** `200` [Phones](#phones)
- **Refusals:** `401`, `429`

### `DELETE /api/v1/mailbox-security/phones/{phone}`

Remove a phone from the mailbox of the owner.

Nothing is erased on it. It comes back by itself while its app password is right: remove that
as well.

- **Access:** without signing in
- **Answer:** `202` [Phones](#phones)
- **Refusals:** `401`, `404`, `409`, `429`

### `POST /api/v1/mailbox-security/recovery-codes`

Make new recovery codes of a mailbox. The old ones stop working.

- **Access:** without signing in
- **Body:** [OwnerProof](#ownerproof)
- **Answer:** `200` [MailboxRecoveryCodes](#mailboxrecoverycodes)
- **Refusals:** `401`, `403`, `409`, `429`, `503`

### `POST /api/v1/mailbox-security/two-step/begin`

Begin to set up two-step sign-in of a mailbox. Changes nothing before `confirm`.

- **Access:** without signing in
- **Body:** [BeginTwoStep](#begintwostep)
- **Answer:** `200` [TwoStepToSetUp](#twosteptosetup)
- **Refusals:** `401`, `403`, `409`, `422`, `429`, `503`

### `POST /api/v1/mailbox-security/two-step/confirm`

Turn two-step sign-in of a mailbox on, with the first code of the app.

All other sign-ins with the password end. App passwords stay, unless the password is new.

- **Access:** without signing in
- **Body:** [ConfirmTwoStep](#confirmtwostep)
- **Answer:** `200` [MailboxRecoveryCodes](#mailboxrecoverycodes)
- **Refusals:** `401`, `409`, `422`, `429`

### `POST /api/v1/mailbox-security/two-step/link`

Send the owner the link that is needed before two-step sign-in is set up.

To the private address, or into the mailbox where there is none. It works once, for one hour,
together with the password.

- **Access:** without signing in
- **Answer:** `202` [SentTo](#sentto)
- **Refusals:** `401`, `409`, `429`

### `POST /api/v1/mailbox-security/two-step/remove`

Turn two-step sign-in of a mailbox off. Not while the company asks for it.

- **Access:** without signing in
- **Body:** [OwnerProof](#ownerproof)
- **Answer:** `200` [MailboxSecurity](#mailboxsecurity)
- **Refusals:** `401`, `403`, `409`, `429`, `503`

## Rules of a company for its mail

### `GET /api/v1/customers/{id}/mail-rules`

Rules of a company for its mail: footer, files, names, spam filter.

- **Access:** session or API key
- **Answer:** `200` [MailRules](#mailrules)
- **Refusals:** `403`, `404`

### `PUT /api/v1/customers/{id}/mail-rules`

Change the mail rules of your company.

The whole document: all four parts are needed. Only the company itself can do this, signed in
or with its own key. The mail servers have it within seconds; until then `state` is `pending`.

- **Access:** session or API key
- **Body:** [ChangeMailRules](#changemailrules)
- **Answer:** `200` [MailRules](#mailrules)
- **Refusals:** `403`, `404`, `422`

### `POST /api/v1/customers/{id}/mail-rules/off`

Switch off one part of the mail rules of a company.

Also for those above the company; its administrators then get an email.

- **Access:** session or API key
- **Body:** [SwitchOff](#switchoff)
- **Answer:** `200` [MailRules](#mailrules)
- **Refusals:** `403`, `404`, `422`

### `GET /api/v1/customers/{id}/mail-rules/senders`

Blocked and allowed senders of a company, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `kind`: [RuleSenderKind](#rulesenderkind)
  - `search`: string; Part of the address or domain, in any case
- **Answer:** `200` list of [RuleSender](#rulesender)
- **Refusals:** `403`, `404`

### `POST /api/v1/customers/{id}/mail-rules/senders`

Block or allow a sender. Only the company itself can.

200 if it is there already.

- **Access:** session or API key
- **Body:** [AddSender](#addsender)
- **Answer:** `200` [RuleSender](#rulesender); `201` [RuleSender](#rulesender)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/customers/{id}/mail-rules/senders/{sender}`

Take a sender off the blocked or allowed ones. Only the company itself can.

- **Access:** session or API key
- **Answer:** `204` no content
- **Refusals:** `403`, `404`

### `GET /api/v1/mailboxes/{id}/copies`

Who gets copies of the mail of a mailbox.

- **Access:** session or API key
- **Answer:** `200` [MailCopies](#mailcopies)
- **Refusals:** `403`, `404`

### `PUT /api/v1/mailboxes/{id}/copies`

Have copies of the mail of a mailbox sent to a supervisor.

Only an administrator of the company itself can, signed in. The owner gets an email when this
begins, changes and ends, and sees on the own page who gets copies.

- **Access:** session
- **Body:** [ChangeCopies](#changecopies)
- **Answer:** `200` [MailCopies](#mailcopies)
- **Refusals:** `403`, `404`, `409`, `422`

## Forwarders

### `GET /api/v1/forwarders`

Forwarding addresses and lists in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `domain`: uuid
  - `kind`: [ForwarderKind](#forwarderkind); Lists have a page of their own, but `/lists` shows their members
  - `search`: string; Part of the address, in any case
- **Answer:** `200` list of [Forwarder](#forwarder)
- **Refusals:** `403`, `404`

### `POST /api/v1/forwarders`

Create a forwarding address.

`Idempotency-Key` works as for mailboxes.

- **Access:** session or API key
- **Query:**
  - `Idempotency-Key`: string or null
- **Body:** [CreateForwarder](#createforwarder)
- **Answer:** `202` [Forwarder](#forwarder)
- **Refusals:** `403`, `409`, `422`

### `GET /api/v1/forwarders/{id}`

One forwarding address.

- **Access:** session or API key
- **Answer:** `200` [Forwarder](#forwarder)
- **Refusals:** `404`

### `PATCH /api/v1/forwarders/{id}`

Change where a forwarding address sends mail. A list is changed under `/lists`.

- **Access:** session or API key
- **Body:** [ChangeForwarder](#changeforwarder)
- **Answer:** `200` [Forwarder](#forwarder)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/forwarders/{id}`

Delete a forwarding address.

It is `deleting` until the mail server has removed it.

- **Access:** session or API key
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`

## Lists

### `GET /api/v1/lists`

Lists in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `domain`: uuid
  - `search`: string; Part of the address, in any case
- **Answer:** `200` list of [MailingList](#mailinglist)
- **Refusals:** `403`, `404`

### `POST /api/v1/lists`

Create a list: one address whose mail every member gets.

It counts as a forwarding address of its domain. `Idempotency-Key` works as for mailboxes.

- **Access:** session or API key
- **Query:**
  - `Idempotency-Key`: string or null
- **Body:** [CreateList](#createlist)
- **Answer:** `202` [MailingList](#mailinglist)
- **Refusals:** `403`, `409`, `422`

### `GET /api/v1/lists/{id}`

One list.

- **Access:** session or API key
- **Answer:** `200` [MailingList](#mailinglist)
- **Refusals:** `404`

### `PATCH /api/v1/lists/{id}`

Change the settings of a list. What is absent stays as it is.

- **Access:** session or API key
- **Body:** [ChangeListSettings](#changelistsettings)
- **Answer:** `200` [MailingList](#mailinglist)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/lists/{id}`

Delete a list. No mailbox is touched.

It is `deleting` until the mail server has removed it.

- **Access:** session or API key
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/lists/{id}/members`

Mailboxes that get the mail of a list, by address.

- **Access:** session or API key
- **Answer:** `200` [MailingListMembers](#mailinglistmembers)
- **Refusals:** `403`, `404`

### `PUT /api/v1/lists/{id}/members`

Choose the mailboxes that get the mail of a list. Not while everybody does.

- **Access:** session or API key
- **Body:** [ChangeMembers](#changemembers)
- **Answer:** `200` [MailingListMembers](#mailinglistmembers)
- **Refusals:** `403`, `404`, `409`, `422`

## Old mail from another provider

### `GET /api/v1/import-providers`

Providers that old mail can come from, and what has to be done there first.

- **Access:** session or API key
- **Answer:** `200` list of [ImportProvider](#importprovider)
- **Refusals:** `403`

### `GET /api/v1/import-switch`

Whether the platform has paused all imports, and whether the import worker runs.

- **Access:** session
- **Answer:** `200` [MailImportSwitch](#mailimportswitch)
- **Refusals:** `403`

### `PUT /api/v1/import-switch`

Pause all imports of the platform, or let them go on.

- **Access:** session
- **Body:** [SetImportSwitch](#setimportswitch)
- **Answer:** `200` [MailImportSwitch](#mailimportswitch)
- **Refusals:** `403`, `422`

### `GET /api/v1/imports`

Imports of old mail in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `state`: [MailImportState](#mailimportstate)
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `domain`: uuid
- **Answer:** `200` list of [MailImport](#mailimport)
- **Refusals:** `403`

### `POST /api/v1/imports`

Prepare an import of old mail.

The import worker checks each old mailbox in the background; ask for the import again
while something is `checking`. Nothing is copied before the start. The old mailboxes are
only read. With the same `Idempotency-Key`, a repeated request returns the import of the
first. 422 names rows as `2.password`.

- **Access:** session
- **Query:**
  - `Idempotency-Key`: string or null
- **Body:** [CreateImport](#createimport)
- **Answer:** `202` [MailImportDetail](#mailimportdetail)
- **Refusals:** `403`, `409`, `422`, `429`

### `GET /api/v1/imports/{id}`

One import with its mailboxes.

- **Access:** session or API key
- **Answer:** `200` [MailImportDetail](#mailimportdetail)
- **Refusals:** `404`

### `PATCH /api/v1/imports/{id}`

Correct the old mail server.

Only until a sign-in worked there. All mailboxes are checked again. Another host gets only
the passwords that you entered yourself; the others have the problem
`password_other_server` and need theirs again.

- **Access:** session
- **Body:** [ChangeImport](#changeimport)
- **Answer:** `202` [MailImportDetail](#mailimportdetail)
- **Refusals:** `404`, `409`, `422`

### `POST /api/v1/imports/{id}/check`

Try all mailboxes again that have a problem.

- **Access:** session
- **Answer:** `202` [MailImport](#mailimport)
- **Refusals:** `404`, `409`

### `GET /api/v1/imports/{id}/failures`

Messages that did not come along. Without their subjects.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `mailbox`: uuid; ID of the mailbox that the mail goes to
- **Answer:** `200` list of [MailImportFailure](#mailimportfailure)
- **Refusals:** `404`

### `POST /api/v1/imports/{id}/finish`

One last round now, also for mail of the last days, and then the end.

- **Access:** session
- **Answer:** `202` [MailImport](#mailimport)
- **Refusals:** `404`, `409`

### `POST /api/v1/imports/{id}/mailboxes`

Add mailboxes to an import.

- **Access:** session
- **Body:** [OldMailboxes](#oldmailboxes)
- **Answer:** `202` [MailImportDetail](#mailimportdetail)
- **Refusals:** `404`, `409`, `422`

### `PATCH /api/v1/imports/{id}/mailboxes/{mailbox}`

Correct the name or password of an old mailbox. It is checked again.

- **Access:** session
- **Body:** [ChangeOldMailbox](#changeoldmailbox)
- **Answer:** `202` [MailImportMailbox](#mailimportmailbox)
- **Refusals:** `404`, `409`, `422`

### `DELETE /api/v1/imports/{id}/mailboxes/{mailbox}`

Take a mailbox out of an import. Mail that came already stays.

- **Access:** session
- **Answer:** `200` [MailImportMailbox](#mailimportmailbox)
- **Refusals:** `404`

### `POST /api/v1/imports/{id}/start`

Start copying.

409 while something is still being checked, or if no mailbox can be read. If somebody
starts it for a customer, the administrators of the customer receive an email.

- **Access:** session
- **Body:** [StartImport](#startimport)
- **Answer:** `202` [MailImport](#mailimport)
- **Refusals:** `404`, `409`

### `POST /api/v1/imports/{id}/stop`

End an import at once and delete its passwords. Mail that came already stays.

- **Access:** session
- **Answer:** `200` [MailImport](#mailimport)
- **Refusals:** `404`

### `GET /api/v1/mail-nodes/{id}/imports`

Open imports into domains of a mail server, newest first.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
- **Answer:** `200` list of [MailImport](#mailimport)
- **Refusals:** `403`, `404`

### `GET /api/v1/microsoft-tenants`

Companies at Microsoft whose administrator accepted our app, newest first.

- **Access:** session
- **Query:**
  - `customer`: uuid
- **Answer:** `200` list of [MicrosoftTenant](#microsofttenant)
- **Refusals:** `403`

### `POST /api/v1/microsoft-tenants/consent`

Get a link to Microsoft where an administrator of the company accepts our app.

- **Access:** session
- **Body:** [AskMicrosoft](#askmicrosoft)
- **Answer:** `201` [MicrosoftConsentLink](#microsoftconsentlink)
- **Refusals:** `403`, `409`, `422`

### `DELETE /api/v1/microsoft-tenants/{id}`

Forget a company at Microsoft. An administrator there can also remove the app itself.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `404`, `409`

### `GET /api/v1/microsoft-tenants/{id}/commands`

What the administrator runs at Microsoft, so that our app can read these mailboxes.

- **Access:** session
- **Query:**
  - `import`: uuid; Names its mailboxes. Absent: with an example
- **Answer:** `200` [MicrosoftCommands](#microsoftcommands)
- **Refusals:** `404`, `409`

### `GET /api/v1/microsoft/consented`

Microsoft sends the browser here. Leads on to the portal, without a sign-in.

- **Access:** without signing in
- **Query:**
  - `state`: string
  - `tenant`: string
  - `admin_consent`: string
  - `error`: string
- **Answer:** 
- **Refusals:** `303`, `429`

## Where is my email, and sign-ins

### `GET /api/v1/domains/{id}/unknown-recipients`

Mail to addresses of this domain that nobody has, such as spelling mistakes.

Each request leaves an entry in the audit log of the customer.

- **Access:** session
- **Query:**
  - `from`: date-time; RFC 3339, inclusive. Seven days before the end if absent, and at most as long as the log is kept
  - `to`: date-time; RFC 3339, exclusive. Now if absent
- **Answer:** `200` [UnknownAddresses](#unknownaddresses)
- **Refusals:** `403`, `404`, `422`, `429`

### `GET /api/v1/mail-log`

What became of each message, one entry for each recipient, newest first.

Neither subjects nor contents. Each request leaves an entry in the audit log of the
customer.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `address`: string; One complete address of yours: a mailbox, an alias, a list or a forwarding address. Only people of the customer may leave it out
  - `from`: date-time; RFC 3339, inclusive. Seven days before the end if absent. Without `address` at most seven days, and otherwise as long as the log is kept
  - `to`: date-time; RFC 3339, exclusive. Now if absent
  - `other`: string; Part of the address of the other side, 3 to 254 characters
  - `direction`: `sent`, `received`, `passed_on`
  - `problems`: boolean; Only what was delayed, refused or given up
- **Answer:** `200` [MailLogPage](#maillogpage)
- **Refusals:** `403`, `422`, `429`

### `GET /api/v1/mailboxes/{id}/sign-ins`

Who signed in to a mailbox, from where and how.

Each request leaves an entry in the audit log of the customer.

- **Access:** session
- **Query:**
  - `from`: date-time; RFC 3339, inclusive. Seven days before the end if absent, and at most as long as the log is kept
  - `to`: date-time; RFC 3339, exclusive. Now if absent
- **Answer:** `200` [MailboxSignIns](#mailboxsignins)
- **Refusals:** `403`, `404`, `422`, `429`

## Usage and limits

### `GET /api/v1/customers/{id}/usage`

Domains, mailboxes and storage of one customer in the past, also of a closed one.

- **Access:** session or API key
- **Query:**
  - `from`: date; The first day, in Indian time. 30 days or 12 months before the end if absent
  - `to`: date; The last day, today if absent. At most 400 days with the first one
  - `by`: `day`, `month`
- **Answer:** `200` [TenantUsage](#tenantusage)
- **Refusals:** `403`, `404`, `422`, `429`

### `GET /api/v1/usage`

Domains, mailboxes and storage in the past, tenants newest first.

The figures of a month are those of its last recorded day. The platform also gets an
entry without an `id` on the first page: the customers directly under it.

- **Access:** session or API key
- **Query:**
  - `limit`: integer; At most 50
  - `cursor`: uuid
  - `from`: date; The first day, for example `2027-01-31`, in Indian time. 30 days or 12 months before the end if absent
  - `to`: date; The last day, today if absent. At most 400 days with the first one
  - `by`: `day`, `month`; One entry for each day, which is the default, or each month
  - `of`: `resellers`, `customers`; Resellers with the sum of the customers directly under each, or customers. The default is resellers for the platform and customers for resellers
  - `reseller`: uuid; Only this reseller, or the customers directly under it
- **Answer:** `200` list of [TenantUsage](#tenantusage)
- **Refusals:** `403`, `404`, `422`, `429`

### `GET /api/v1/usage/export`

The same for all tenants as a CSV file of at most 100,000 lines.

A name that a spreadsheet would run as a formula gets an apostrophe in front.

- **Access:** session or API key
- **Query:**
  - `from`: date; The first day, in Indian time. 30 days or 12 months before the end if absent
  - `to`: date; The last day, today if absent. At most 400 days with the first one
  - `by`: `day`, `month`
  - `of`: `resellers`, `customers`
  - `reseller`: uuid; Only this reseller, or the customers directly under it
- **Answer:** `200` `text/csv`
- **Refusals:** `403`, `404`, `422`, `429`

### `GET /api/v1/usage/total`

The sum of everything in your scope, one entry for each day or month, oldest first.

For the change since a day and for a chart, without reading the pages of all tenants.
Periods without a record are missing.

- **Access:** session or API key
- **Query:**
  - `from`: date; The first day, in Indian time. 30 days or 12 months before the end if absent
  - `to`: date; The last day, today if absent. At most 400 days with the first one
  - `by`: `day`, `month`
- **Answer:** `200` list of [UsagePoint](#usagepoint)
- **Refusals:** `403`, `422`, `429`

## Plans, prices, subscriptions, tax documents

### `GET /api/v1/billing-profiles/{id}`

Name, address and GSTIN for the invoices of a reseller or a customer. The ID
is the one of the reseller or customer. `null` until someone has entered it.

- **Access:** session or API key
- **Answer:** `200` null or [Party](#party)
- **Refusals:** `403`, `404`

### `PUT /api/v1/billing-profiles/{id}`

Enter or replace name, address and GSTIN.

A GSTIN must be from the given state. Another state changes the tax of what
is charged from then on; existing charges and documents stay as they are.

- **Access:** session
- **Body:** [Party](#party)
- **Answer:** `200` [Party](#party)
- **Refusals:** `403`, `404`, `422`

### `GET /api/v1/charges`

What was charged, newest first: what you bought, and what you sold to
resellers right below you.

For a master this is the statement for its resellers. What a reseller takes
from its own customers is not part of it.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `month`: string; For example `2027-01`, in Indian time
  - `reseller`: uuid; Only what this reseller bought
- **Answer:** `200` list of [Statement](#statement)
- **Refusals:** `403`, `404`, `422`

### `POST /api/v1/credit-notes`

Take back all or a part of one item of an invoice. Only for the platform.

A reseller gets the amount with tax in its wallet at once. For a customer
directly under the platform this only writes the document: refund the payment
as well. Repeating the request with the same `Idempotency-Key` returns the
same credit note.

- **Access:** session
- **Query:**
  - `Idempotency-Key`: string; required
- **Body:** [IssueCreditNote](#issuecreditnote)
- **Answer:** `201` [DocumentDetail](#documentdetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/invoices`

Invoices, credit notes and vouchers of the platform, newest first, without
their items. A reseller sees its own and those below it, a customer its own.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `kind`: [DocumentKind](#documentkind)
  - `reseller`: uuid; Only what this reseller got
  - `customer`: uuid; Only what this customer got
  - `from`: date; Issued on this day or later, for example `2027-01-31`
  - `to`: date; Issued on this day or earlier
- **Answer:** `200` list of [Document](#document)
- **Refusals:** `403`, `404`, `422`, `429`

### `GET /api/v1/invoices/{id}`

One invoice, credit note or voucher with its items. An invoice also names the
receipt vouchers whose advance it uses up.

- **Access:** session or API key
- **Answer:** `200` [DocumentDetail](#documentdetail)
- **Refusals:** `403`, `404`

### `GET /api/v1/invoices/{id}/pdf`

The PDF file of an invoice, credit note or voucher.

It is written in the background after the document, usually within seconds, and
never changes. Until then (`pdf_ready` is `false`) the answer is 503 with
`Retry-After`.

- **Access:** session or API key
- **Answer:** `200` `application/pdf`
- **Refusals:** `403`, `404`, `429`, `503`

### `GET /api/v1/plans`

What you can buy, newest first. The platform sees all plans.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [PlanStatus](#planstatus); Only the platform sees retired ones
  - `search`: string; Part of the name, in any case
- **Answer:** `200` list of [Plan](#plan)
- **Refusals:** `403`

### `POST /api/v1/plans`

Create a plan. Only the platform can.

What it includes can never be changed. For a different offer, retire it and
create another. It is for sale once it has a price.

- **Access:** session
- **Body:** [CreatePlan](#createplan)
- **Answer:** `201` [Plan](#plan)
- **Refusals:** `403`, `409`, `422`

### `GET /api/v1/plans/{id}`

One plan.

- **Access:** session or API key
- **Answer:** `200` [Plan](#plan)
- **Refusals:** `404`

### `PATCH /api/v1/plans/{id}`

Rename, describe or retire a plan. Only the platform can.

- **Access:** session
- **Body:** [ChangePlan](#changeplan)
- **Answer:** `200` [Plan](#plan)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/prices`

Your own current prices, newest first. What you pay is shown with the plans.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `plan`: uuid
  - `reseller`: uuid; Only prices for this reseller alone
  - `customer`: uuid; Only prices for this customer alone
- **Answer:** `200` list of [PlanPrice](#planprice)
- **Refusals:** `403`, `404`

### `POST /api/v1/prices`

Set a price.

It replaces the current one for the same buyer. Running subscriptions keep
their price until they are renewed.

- **Access:** session
- **Body:** [SetPrice](#setprice)
- **Answer:** `201` [PlanPrice](#planprice)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/prices/{id}`

End a price.

Without a price the plan is no longer for sale, and running subscriptions
cannot be renewed.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `403`, `404`

### `GET /api/v1/subscriptions`

Subscriptions in your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `status`: [SubscriptionStatus](#subscriptionstatus)
- **Answer:** `200` list of [Subscription](#subscription)
- **Refusals:** `403`, `404`

### `POST /api/v1/subscriptions`

Order a subscription, also again after a block.

Resellers pay from their balance, and the subscription starts at once.
Customers directly under the platform get something to pay online under
`payment`; it starts once that is paid. Customers of a reseller cannot order.

- **Access:** session
- **Query:**
  - `Idempotency-Key`: string; required
- **Body:** [Order](#order)
- **Answer:** `201` [Subscription](#subscription)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/subscriptions/preview`

What an order costs you.

- **Access:** session
- **Body:** [PreviewOrder](#previeworder)
- **Answer:** `200` [Quote](#quote)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/subscriptions/{id}`

One subscription.

- **Access:** session or API key
- **Answer:** `200` [Subscription](#subscription)
- **Refusals:** `404`

### `POST /api/v1/subscriptions/{id}/cancel`

Cancel a subscription.

It ends with its period, without a refund. If the period is already over and
unpaid it ends at once; the days used since then stay owed. The customer is
then blocked, and its mail is kept.

- **Access:** session
- **Answer:** `200` [Subscription](#subscription)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/subscriptions/{id}/change`

Change a subscription.

If neither a limit nor the price falls and the interval stays, it begins at
once and is charged by day until the period ends; who pays online gets it
once it is paid. Everything else begins with the next period, if the use
fits by then. Naming what the subscription is already takes a waiting change
back. An unpaid subscription cannot be changed.

- **Access:** session
- **Query:**
  - `Idempotency-Key`: string; required
- **Body:** [Change](#change)
- **Answer:** `200` [Subscription](#subscription)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/subscriptions/{id}/preview`

What a change costs you now, and when it begins.

- **Access:** session
- **Body:** [Choice](#choice)
- **Answer:** `200` [Quote](#quote)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/subscriptions/{id}/resume`

Take a cancellation back, as long as the period runs.

- **Access:** session
- **Answer:** `200` [Subscription](#subscription)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/tax-settings`

The platform's address and tax as a seller, latest start first. Always one
page. Only for the platform.

- **Access:** session
- **Answer:** `200` list of [TaxSettings](#taxsettings)
- **Refusals:** `403`

### `POST /api/v1/tax-settings`

Add tax settings. Only for the platform.

Settings are never changed. To correct them, add new ones; of several for
one day the last one counts. Existing charges and documents stay as they are.

- **Access:** session
- **Body:** [AddTaxSettings](#addtaxsettings)
- **Answer:** `201` [TaxSettings](#taxsettings)
- **Refusals:** `403`, `422`

## Plans, totals and shares from a selling portal

### `PUT /api/v1/customers/{id}/billing-block`

Block a customer that has not paid elsewhere.

Nobody there can send or add anything, and mail still arrives.

- **Access:** session or API key
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`

### `DELETE /api/v1/customers/{id}/billing-block`

End the block of a customer that has paid.

Never ends a suspension, which has another reason. `NO_PLAN` if it has nothing that could be
paid: give it a plan, which also ends the block.

- **Access:** session or API key
- **Answer:** `200` [Customer](#customer)
- **Refusals:** `403`, `404`, `409`

### `GET /api/v1/customers/{id}/plan`

The plan that a customer was given from elsewhere.

By another portal, or by its reseller out of its total. `404` if there is none; a
subscription of this platform is not shown here.

- **Access:** session or API key
- **Answer:** `200` [GivenPlan](#givenplan)
- **Refusals:** `404`

### `PUT /api/v1/customers/{id}/plan`

Give a customer a plan, or change it.

Only if another portal sells and bills. Works at once, in both directions, and the same again
changes nothing. The first plan also ends a block for not paying. `DOES_NOT_FIT` if the
customer uses more than that; `fields` says of what, and nothing was changed.

- **Access:** session or API key
- **Body:** [PlanToGive](#plantogive)
- **Answer:** `200` [GivenPlan](#givenplan)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/customers/{id}/plan`

End the plan of a customer.

Nobody there can send then, and all mail stays. Also ends a subscription of this platform.
Without effect if there is nothing to end.

- **Access:** session or API key
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`

### `PUT /api/v1/resellers/{id}/billing-block`

Block the total of a reseller that has not paid elsewhere.

It can give away nothing more then. Its customers go on. `NO_PLAN` if it has no total.

- **Access:** session or API key
- **Answer:** `200` [Reseller](#reseller)
- **Refusals:** `403`, `404`, `409`

### `DELETE /api/v1/resellers/{id}/billing-block`

End the block of a reseller that has paid.

- **Access:** session or API key
- **Answer:** `200` [Reseller](#reseller)
- **Refusals:** `403`, `404`, `409`

## Messages to a selling portal

### `GET /api/v1/selling-webhook`

Where the selling portal is told what happened here, and how that goes.

`receiver` is `null` as long as nobody has entered an address. Only for super administrators
who are signed in, as all routes of this address: API keys get `403`.

- **Access:** session
- **Answer:** `200` [SellingWebhook](#sellingwebhook)
- **Refusals:** `401`, `403`, `429`

### `PUT /api/v1/selling-webhook`

Enter the address, or change it or the kinds of messages.

`201` the first time, with the secret. Later `200`, and the secret stays; what waits goes to
the new address.

- **Access:** session
- **Body:** [SetWebhook](#setwebhook)
- **Answer:** `200` [WebhookSet](#webhookset); `201` [WebhookSet](#webhookset)
- **Refusals:** `401`, `403`, `409`, `422`, `429`

### `DELETE /api/v1/selling-webhook`

Remove the address. What waits is not sent any more.

- **Access:** session
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `204` no content
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/selling-webhook/deliveries`

The messages of the last 30 days, newest first.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `state`: [DeliveryState](#deliverystate)
- **Answer:** `200` list of [Delivery](#delivery)
- **Refusals:** `401`, `403`, `422`, `429`

### `POST /api/v1/selling-webhook/deliveries/{id}/again`

Send a message again, whatever became of it. It keeps its ID.

- **Access:** session
- **Answer:** `202` [Delivery](#delivery)
- **Refusals:** `401`, `403`, `404`, `429`

### `POST /api/v1/selling-webhook/secret`

Make a new secret.

For 24 hours messages have two signatures, one with each. Once more in that time: the oldest
ends at once.

- **Access:** session
- **Body:** [OnlyConfirm](#onlyconfirm) or null
- **Answer:** `200` [WebhookSecret](#webhooksecret)
- **Refusals:** `401`, `403`, `404`, `422`, `429`

### `POST /api/v1/selling-webhook/test`

Send a message of the kind `test`. It is tried once.

Read the list of messages until its `state` is not `waiting` any more.

- **Access:** session
- **Answer:** `202` [Delivery](#delivery)
- **Refusals:** `401`, `403`, `404`, `429`

## Wallets

### `GET /api/v1/wallets`

Your own wallet and those of the resellers below you, that of the newest
reseller first. The platform sees all, a customer has none.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid; `next_cursor` of the previous page
  - `below_minor`: integer; Only balances below this amount in paise; 0 finds those that use credit
  - `search`: string; Part of the name of the reseller, in any case
- **Answer:** `200` list of [Wallet](#wallet)
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/wallets/top-ups/{id}`

Status and payment link of a top-up.

- **Access:** session
- **Answer:** `200` [TopUp](#topup)
- **Refusals:** `403`, `404`

### `GET /api/v1/wallets/{id}`

The prepaid money of a reseller.

- **Access:** session or API key
- **Answer:** `200` [Wallet](#wallet)
- **Refusals:** `403`, `404`

### `POST /api/v1/wallets/{id}/adjustments`

Enter a payment that arrived outside of the platform, or a correction.

Only for the wallets of resellers right below you. Repeating a request with
the same `Idempotency-Key` returns the entry of the first.

- **Access:** session
- **Query:**
  - `Idempotency-Key`: string; required
- **Body:** [AdjustWallet](#adjustwallet)
- **Answer:** `201` [WalletEntry](#walletentry)
- **Refusals:** `403`, `404`, `409`, `422`

### `PUT /api/v1/wallets/{id}/credit-limit`

Set how far the balance may fall below zero.

Only for the wallets of resellers right below you.

- **Access:** session
- **Body:** [SetCreditLimit](#setcreditlimit)
- **Answer:** `200` [Wallet](#wallet)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/wallets/{id}/entries`

Everything that changed the balance, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer; 1 to 200, 50 by default
  - `cursor`: uuid; `next_cursor` of the previous page
- **Answer:** `200` list of [WalletEntry](#walletentry)
- **Refusals:** `403`, `404`

### `POST /api/v1/wallets/{id}/top-ups`

Top a wallet up online.

Only for resellers right below the platform. The payment link is made in the
background: ask for the top-up until it has a `url`.

- **Access:** session
- **Query:**
  - `Idempotency-Key`: string; required
- **Body:** [TopUpWallet](#topupwallet)
- **Answer:** `202` [TopUp](#topup)
- **Refusals:** `403`, `404`, `409`, `422`

## Payments

### `GET /api/v1/payment-requests`

What buyers in your scope were asked to pay online, newest first.

The page for paying is made in the background: `url` is there once the
request is `open`.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [PaymentRequestStatus](#paymentrequeststatus)
- **Answer:** `200` list of [PaymentRequest](#paymentrequest)
- **Refusals:** `403`

### `GET /api/v1/payment-requests/{id}`

One request for money, and whether it was paid.

- **Access:** session or API key
- **Answer:** `200` [PaymentRequest](#paymentrequest)
- **Refusals:** `403`, `404`

### `GET /api/v1/payments`

Online payments of buyers in your scope, newest first.

Resellers do not see what a customer paid the platform directly.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `outcome`: [PaymentOutcome](#paymentoutcome)
  - `reseller`: uuid; Only what this reseller paid
  - `customer`: uuid; Only what this customer paid
  - `from`: date-time; RFC 3339, inclusive
  - `to`: date-time; RFC 3339, exclusive
- **Answer:** `200` list of [Payment](#payment)
- **Refusals:** `403`, `404`, `429`

### `GET /api/v1/payments/{id}`

One payment.

- **Access:** session or API key
- **Answer:** `200` [Payment](#payment)
- **Refusals:** `403`, `404`

### `POST /api/v1/payments/{id}/refund`

Pay back a top-up.

Only the platform can do this, and only with money that is still in the
wallet. The amount leaves the wallet at once. If the payment provider refuses,
it returns; the refund is then `refused`.

- **Access:** session
- **Query:**
  - `Idempotency-Key`: string; required
- **Body:** [RefundPayment](#refundpayment)
- **Answer:** `202` [Refund](#refund)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/webhooks/razorpay`

Notifications of Razorpay.

Not for clients: Razorpay signs each one with the secret of the webhook. It
is stored and answered at once.

- **Access:** without signing in
- **Query:**
  - `X-Razorpay-Signature`: string; required
- **Body:** object
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `413`

## Brands

### `GET /api/v1/brand`

The look of the portal at a host, for the pages before the sign-in.

An unknown host gets the look of the platform. Which resellers exist is not
said. The answer depends on nothing but the parameter, so it can be cached by
the address of the request.

- **Access:** without signing in
- **Query:**
  - `host`: string; Host name of the page, with its port if it has one
- **Answer:** `200` [PublicBrand](#publicbrand)
- **Refusals:** `422`, `429`

### `GET /api/v1/brand/logo/{hash}`

A logo. The address comes from `logo_url` of a brand.

- **Access:** without signing in
- **Answer:** `200` `image/png` or `image/jpeg` or `image/webp`
- **Refusals:** `404`, `429`

### `GET /api/v1/brands/{id}`

Brand and addresses of a reseller, or of the platform with `platform` as ID.

For one's own and those below.

- **Access:** session
- **Answer:** `200` [BrandSettings](#brandsettings)
- **Refusals:** `401`, `403`, `404`

### `PUT /api/v1/brands/{id}`

Set name, colour and address of a brand.

For one's own; the platform can change every brand. An address stays with the
reseller for good, also after a change to another one.

- **Access:** session
- **Body:** [BrandChange](#brandchange)
- **Answer:** `200` [BrandSettings](#brandsettings)
- **Refusals:** `401`, `403`, `404`, `422`, `429`, `503`

### `POST /api/v1/brands/{id}/block`

Switch the brand of a reseller off. Only for the platform.

Its customers see the brand of the level above at once, and its address no
longer works. A new name does not switch it on again.

- **Access:** session
- **Body:** [BrandBlockReason](#brandblockreason)
- **Answer:** `204` no content
- **Refusals:** `401`, `403`, `404`, `409`, `422`

### `DELETE /api/v1/brands/{id}/block`

Switch the brand of a reseller on again. Only for the platform.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `401`, `403`, `404`, `409`

### `PUT /api/v1/brands/{id}/logo`

Replace the logo. The body is the file itself.

PNG, JPEG or WebP, 200 KB and 1024 by 1024 pixels at most. The content type
must fit the content. Everything that is not needed to show the image is
removed.

- **Access:** session
- **Body:** `image/jpeg` or `image/png` or `image/webp`
- **Answer:** `200` [BrandSettings](#brandsettings)
- **Refusals:** `401`, `403`, `404`, `409`, `413`, `422`, `429`, `503`

### `DELETE /api/v1/brands/{id}/logo`

Remove the logo. The name is shown instead.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `401`, `403`, `404`, `429`, `503`

### `GET /api/v1/me/support-contact`

What the caller's own reseller, or the platform, shows to those it sells to.

- **Access:** session
- **Answer:** `200` [SupportContact](#supportcontact)
- **Refusals:** `401`, `403`

### `PUT /api/v1/me/support-contact`

Replace it. A field that is empty or missing is not shown any more.

- **Access:** session
- **Body:** [SupportContact](#supportcontact)
- **Answer:** `200` [SupportContact](#supportcontact)
- **Refusals:** `401`, `403`, `422`, `429`, `503`

### `GET /api/v1/subdomains`

Whether the caller's own reseller can take an address.

- **Access:** session
- **Query:**
  - `name`: string; The wanted part before the domain of the platform
- **Answer:** `200` [Availability](#availability)
- **Refusals:** `401`, `403`, `422`, `429`, `503`

## Support contacts

### `GET /api/v1/support-grants`

Support access that was opened, newest first: your own, or all for administrators of
the platform.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `customer`: uuid
- **Answer:** `200` list of [SupportGrant](#supportgrant)
- **Refusals:** `403`, `422`, `429`

### `POST /api/v1/support-grants`

Look at one customer for an hour, without changing anything.

Send the `id` as `X-Support-Grant` with each request about this customer. The answers
are then those that a person of the customer gets. It ends with your session, with a
new password, and when the customer is closed.

- **Access:** session
- **Body:** [OpenSupport](#opensupport)
- **Answer:** `201` [SupportGrant](#supportgrant)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/support-grants/{id}`

End support access before the hour is over: your own, or as an administrator of the
platform that of anybody.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `403`, `404`

### `GET /api/v1/support/customers`

The names of all customers, newest first, for support staff.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [TenantStatus](#tenantstatus)
  - `reseller`: uuid; Only those directly under this reseller
  - `search`: string; Part of the name, in any case
- **Answer:** `200` list of [SupportName](#supportname)
- **Refusals:** `403`, `422`, `429`

### `GET /api/v1/support/resellers`

The names of all resellers, newest first, for support staff.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [TenantStatus](#tenantstatus)
  - `reseller`: uuid; Only those directly under this reseller
  - `search`: string; Part of the name, in any case
- **Answer:** `200` list of [SupportName](#supportname)
- **Refusals:** `403`, `422`, `429`

## Audit log

### `GET /api/v1/audit-logs`

Search the audit log of your scope, newest first.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `action`: string; For example `user.blocked`
  - `category`: [AuditCategory](#auditcategory); `security` for everything about the safety of accounts, or `admin`
  - `actor`: uuid
  - `resource`: uuid
  - `reseller`: uuid; Only entries about this reseller itself, without those of its customers
  - `customer`: uuid; Only entries about this customer
  - `from`: date-time; RFC 3339, inclusive
  - `to`: date-time; RFC 3339, exclusive
- **Answer:** `200` list of [AuditEntry](#auditentry)
- **Refusals:** `401`, `403`, `404`, `422`, `429`

### `GET /api/v1/audit-logs/export`

The audit log of your scope as a CSV file of at most 100,000 lines.

- **Access:** session or API key
- **Query:**
  - `action`: string; For example `user.blocked`
  - `category`: [AuditCategory](#auditcategory)
  - `actor`: uuid
  - `resource`: uuid
  - `reseller`: uuid; Only entries about this reseller itself, without those of its customers
  - `customer`: uuid; Only entries about this customer
  - `from`: date-time; RFC 3339, inclusive
  - `to`: date-time; RFC 3339, exclusive
- **Answer:** `200` `text/csv`
- **Refusals:** `403`, `404`, `422`, `429`

## Abuse

### `GET /api/v1/abuse-cases`

Cases of abuse in your scope, newest first. Customers have no access.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `state`: [AbuseCaseState](#abusecasestate)
  - `kind`: [AbuseCaseKind](#abusecasekind)
  - `severity`: [AbuseSeverity](#abuseseverity)
  - `customer`: uuid
  - `reseller`: uuid; Its customers and those of all resellers below it
  - `mailbox`: uuid
- **Answer:** `200` list of [AbuseCase](#abusecase)
- **Refusals:** `403`, `404`

### `GET /api/v1/abuse-cases/{id}`

A case with its history and the figures of the mailbox.

- **Access:** session or API key
- **Answer:** `200` [AbuseCaseDetail](#abusecasedetail)
- **Refusals:** `403`, `404`

### `PATCH /api/v1/abuse-cases/{id}`

Add a note to a case, or decide who can end the block.

- **Access:** session
- **Body:** [ChangeAbuseCase](#changeabusecase)
- **Answer:** `200` [AbuseCaseDetail](#abusecasedetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/abuse-cases/{id}/close`

Close a case that needs nothing more.

What was counted until now opens no new one. The case of a blocked mailbox ends when
the mailbox is allowed to send again.

- **Access:** session
- **Body:** [CloseAbuseCase](#closeabusecase)
- **Answer:** `200` [AbuseCaseDetail](#abusecasedetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/blocklists`

What blocklists say about the addresses of the mail servers.

What is true now comes first, then what was. Always one page. Only for the platform.

- **Access:** session or API key
- **Answer:** `200` list of [BlocklistEntry](#blocklistentry)
- **Refusals:** `403`

### `POST /api/v1/customers/{id}/sending-block`

Stop everything that leaves a customer. Only for the platform.

None of its mailboxes can send, and its forwarding addresses do not pass mail on. Mail
still arrives, and people can sign in. It also happens automatically when several of
its mailboxes look stolen. The administrators of the customer and of its reseller get
an email.

- **Access:** session
- **Body:** [BlockCustomerSending](#blockcustomersending)
- **Answer:** `200` [AbuseCaseDetail](#abusecasedetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/customers/{id}/sending-block`

Allow a customer to send again and close the case. Only for the platform.

Mailboxes with a block of their own stay blocked.

- **Access:** session
- **Query:**
  - `reason`: string; For the history of the case, up to 2000 characters
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/mailboxes/{id}/sending-block`

Stop a mailbox from sending, because somebody else may be using it.

Mail still arrives and can be read. App passwords end, and waiting mail is cancelled.
The administrators of the customer and of its reseller get an email.

- **Access:** session
- **Body:** [BlockSending](#blocksending)
- **Answer:** `200` [AbuseCaseDetail](#abusecasedetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `DELETE /api/v1/mailboxes/{id}/sending-block`

Allow a mailbox to send again and close its case.

Only after it got a new password. If the platform has kept the decision for itself, or
at the third block within 30 days, only the platform can do it.

- **Access:** session
- **Query:**
  - `reason`: string; For the history of the case, up to 2000 characters
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`, `422`

## Mail servers

### `GET /api/v1/mail-names`

The entries that the platform needs in its own DNS zone, newest first.

With a key for Cloudflare the platform writes them itself. Without one, a
person has to make exactly these; the platform checks them regularly. `state`
is the result of the latest check.

- **Access:** session or API key
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `problems`: boolean; Only entries that are not right, or not looked up yet
  - `search`: string; Part of the name or of that of the domain, in any case
- **Answer:** `200` [MailNamesPage](#mailnamespage)
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/mail-nodes`

All mail servers and their state, by name. Always one page.

- **Access:** session or API key
- **Answer:** `200` list of [MailNode](#mailnode)
- **Refusals:** `403`

### `GET /api/v1/mail-nodes/{id}`

One mail server.

- **Access:** session or API key
- **Answer:** `200` [MailNode](#mailnode)
- **Refusals:** `403`, `404`

### `PATCH /api/v1/mail-nodes/{id}`

Describe a mail server, set its limits, or change what it is used for.

- **Access:** session
- **Body:** [ChangeMailNode](#changemailnode)
- **Answer:** `200` [MailNode](#mailnode)
- **Refusals:** `400`, `401`, `403`, `404`, `409`, `422`, `429`, `503`

### `DELETE /api/v1/mail-nodes/{id}`

Remove a mail server for good. Its history stays.

Only a server that is `draining` or `new`, without domains and unfinished moves,
and whose latest check is recent and found an empty mail queue. The name cannot
be used again.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `401`, `403`, `404`, `409`, `429`, `503`

### `GET /api/v1/mail-nodes/{id}/queue`

Messages waiting for delivery, without subject and content.

The messages whose next attempt comes first are returned, at most `limit`.
There is no cursor, because the queue changes all the time: use `address` to
narrow the result. `total` counts all matching messages. Each call is written
to the audit log.

- **Access:** session
- **Query:**
  - `limit`: integer; 1 to 200, 50 by default
  - `address`: string; Part of the address of the sender or of a recipient, in any case
- **Answer:** `200` [MailQueue](#mailqueue)
- **Refusals:** `403`, `404`, `409`, `422`, `503`

### `DELETE /api/v1/mail-nodes/{id}/queue/{message}`

Remove a waiting message for good. Its sender is not told.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`, `503`

### `POST /api/v1/mail-nodes/{id}/queue/{message}/retry`

Try to deliver a waiting message now.

- **Access:** session
- **Answer:** `204` no content
- **Refusals:** `403`, `404`, `409`, `503`

## Moves between mail servers

### `GET /api/v1/mail-moves`

Moves of domains between mail servers, newest first.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `status`: [MailMoveStatus](#mailmovestatus)
  - `node`: uuid; The old or the new mail server
  - `domain`: uuid
  - `search`: string; Part of the name of the domain, in any case
- **Answer:** `200` list of [MailMove](#mailmove)
- **Refusals:** `403`, `422`

### `POST /api/v1/mail-moves`

Plan the move of a domain to another mail server.

The administrators of the customer receive an email with the time. The move
worker has to run then. 409 says what is missing: the domain must be active,
the new server in use and with room, and the DNS of the customer must show the
permanent mail names.

- **Access:** session
- **Body:** [NewMailMove](#newmailmove)
- **Answer:** `201` [MailMoveDetail](#mailmovedetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `GET /api/v1/mail-moves/{id}`

One move with its progress and the result of the comparison.

- **Access:** session
- **Answer:** `200` [MailMoveDetail](#mailmovedetail)
- **Refusals:** `403`, `404`

### `PATCH /api/v1/mail-moves/{id}`

Another time for a move that has not closed the domain yet.

The administrators of the customer receive another email.

- **Access:** session
- **Body:** [ChangeMailMove](#changemailmove)
- **Answer:** `200` [MailMoveDetail](#mailmovedetail)
- **Refusals:** `403`, `404`, `409`, `422`

### `POST /api/v1/mail-moves/{id}/cancel`

Cancel a move.

Possible while its status is `planned`, `copying` or `closing`. The mailboxes
open again at once on the old server.

- **Access:** session
- **Answer:** `200` [MailMoveDetail](#mailmovedetail)
- **Refusals:** `403`, `404`, `409`

### `POST /api/v1/mail-nodes/{id}/drain`

Plan the move of all domains of a mail server that is draining.

Plans up to 200 domains; `more` says whether to repeat the request. Domains
that have a move already are left out. `left` lists those that cannot move, and
why.

- **Access:** session
- **Body:** [DrainMailNode](#drainmailnode)
- **Answer:** `200` [MailNodeDrained](#mailnodedrained)
- **Refusals:** `403`, `404`, `409`, `422`

## Monitoring

### `GET /api/v1/monitoring/figures`

The most important figures of the platform, for small charts.

Without monitoring, or while it does not answer, `available` is `false` and
everything else works as usual.

- **Access:** session
- **Query:**
  - `range`: `24h`, `7d`, `30d`; 24 hours if absent
- **Answer:** `200` [Figures](#figures)
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/service-alerts`

Alarms of the platform and its servers: open ones first, then the newest.

This is the history. People are told by email and Telegram, also while the
platform is down. Alarms are kept for a year.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `state`: `open`, `over`; `open` or `over`
  - `severity`: `urgent`, `important`
  - `name`: string; For example `MailServerDown`
- **Answer:** `200` list of [ServiceAlert](#servicealert)
- **Refusals:** `401`, `403`, `422`, `429`

## Backups

### `GET /api/v1/backup-jobs`

What the backup containers did, newest first.

- **Access:** session
- **Query:**
  - `limit`: integer
  - `cursor`: uuid
  - `server`: string; `platform`, `files` or the name of a mail server
  - `kind`: [BackupKind](#backupkind)
  - `result`: [BackupResult](#backupresult)
- **Answer:** `200` list of [BackupJob](#backupjob)
- **Refusals:** `401`, `403`, `422`, `429`

### `GET /api/v1/backups`

The backups of every database, and since when and until when each could be
restored. Always one page. A server that never had a backup is here as well.

- **Access:** session
- **Answer:** `200` list of [BackupServer](#backupserver)
- **Refusals:** `401`, `403`, `429`

## Health

### `GET /health/live`

The process runs.

- **Access:** without signing in
- **Answer:** `200` [HealthReport](#healthreport)

### `GET /health/ready`

The parts that the API needs answer, each with its state.

- **Access:** without signing in
- **Answer:** `200` [HealthReport](#healthreport)
- **Refusals:** `503`

## Types

### Absence

| Field | Type | Notes |
|---|---|---|
| `enabled` | boolean | Until its last day has passed or somebody has turned it off |
| `ends_at` | date-time or null | optional |
| `paused` | boolean | The mail server answers nobody now, because the mailbox is suspended or deleted or must not send. It goes on by itself when that ends |
| `starts_at` | date-time or null | optional |
| `state` | [AbsenceState](#absencestate) |  |
| `ended_at` | date-time or null | optional |
| `ended_by` | [AbsenceEnd](#absenceend) or null | optional |
| `filters_resting` | boolean | They do so now, and come back at the end |
| `pending` | boolean | The mail server does not have the latest change yet |
| `replace_filters` | boolean | Whether the owner's filters may rest while the reply is on |
| `set_at` | date-time |  |
| `subject` | string |  |
| `text` | string |  |

### AbsenceEnd

`date`, `owner`, `person`

### AbsenceOf

| Field | Type | Notes |
|---|---|---|
| `absence` | [Absence](#absence) or null | optional |

### AbsenceState

`waiting`, `on`, `ended`, `own_filters`, `failed`

### AbsenceSummary

In the list and the details of a mailbox.

| Field | Type | Notes |
|---|---|---|
| `enabled` | boolean | Until its last day has passed or somebody has turned it off |
| `ends_at` | date-time or null | optional |
| `paused` | boolean | The mail server answers nobody now, because the mailbox is suspended or deleted or must not send. It goes on by itself when that ends |
| `starts_at` | date-time or null | optional |
| `state` | [AbsenceState](#absencestate) |  |

### AbuseCase

Something looks wrong with a mailbox, or with a customer as a whole.

| Field | Type | Notes |
|---|---|---|
| `closed_at` | date-time or null | optional |
| `customer` | [AbuseCaseCustomer](#abusecasecustomer) |  |
| `id` | uuid |  |
| `kind` | [AbuseCaseKind](#abusecasekind) |  |
| `mailbox` | [AbuseCaseMailbox](#abusecasemailbox) or null | optional |
| `opened_at` | date-time |  |
| `platform_only` | boolean | Only the platform ends the block |
| `severity` | [AbuseSeverity](#abuseseverity) |  |
| `signs` | object of integer | Figures by the name of the sign: `hours_at_limit`, `hourly_limit`, `refused_recipients`, `refused_percent`, `networks_in_an_hour`, `recipients_in_a_day`, `recipients_elsewhere_in_a_day`, `complaints`. Empty if somebody blocked the mailbox without any. Of a customer as a whole: `stolen_mailboxes`, `mailboxes`, `within_hours` |
| `state` | [AbuseCaseState](#abusecasestate) |  |
| `updated_at` | date-time |  |

### AbuseCaseCustomer

| Field | Type | Notes |
|---|---|---|
| `id` | uuid |  |
| `name` | string |  |
| `reseller` | uuid or null | Absent: a customer of the platform itself; optional |
| `status` | string | As in the customer itself. If all of its mail is abuse, suspend it there with the reason `abuse` |
| `suspension_reason` | string or null | optional |

### AbuseCaseDetail

| Field | Type | Notes |
|---|---|---|
| `closed_at` | date-time or null | optional |
| `customer` | [AbuseCaseCustomer](#abusecasecustomer) |  |
| `id` | uuid |  |
| `kind` | [AbuseCaseKind](#abusecasekind) |  |
| `mailbox` | [AbuseCaseMailbox](#abusecasemailbox) or null | optional |
| `opened_at` | date-time |  |
| `platform_only` | boolean | Only the platform ends the block |
| `severity` | [AbuseSeverity](#abuseseverity) |  |
| `signs` | object of integer | Figures by the name of the sign: `hours_at_limit`, `hourly_limit`, `refused_recipients`, `refused_percent`, `networks_in_an_hour`, `recipients_in_a_day`, `recipients_elsewhere_in_a_day`, `complaints`. Empty if somebody blocked the mailbox without any. Of a customer as a whole: `stolen_mailboxes`, `mailboxes`, `within_hours` |
| `state` | [AbuseCaseState](#abusecasestate) |  |
| `updated_at` | date-time |  |
| `history` | list of [AbuseCaseEvent](#abusecaseevent) | Oldest first |
| `hours` | list of [SendingHour](#sendinghour) | Of the mailbox, for the last three days. Hours without anything are absent |
| `networks` | list of string | Networks (`/24` or `/48`) from which mail programs signed in within the last three days, the latest first. Sign-ins to the webmail are not known |

### AbuseCaseEvent

| Field | Type | Notes |
|---|---|---|
| `at` | date-time |  |
| `automatic` | boolean | Nobody did it: the platform decided by the figures |
| `by` | string or null | Absent if it is somebody outside your scope, such as the platform; optional |
| `id` | uuid |  |
| `kind` | string | `opened`, `sign`, `blocked`, `unblocked`, `note`, `platform_only`, `complaint` or `closed` |
| `signs` | object of integer or null | optional |
| `text` | string or null | optional |

### AbuseCaseKind

`sending`, `complaint`

### AbuseCaseMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `deleted` | boolean | It was destroyed. The case can be closed; a new mailbox with the same address begins blocked |
| `id` | uuid |  |
| `password_changed` | boolean | It has a new password since then. Without one the block cannot be ended |
| `sending_blocked_at` | date-time or null | Absent if it may send; optional |

### AbuseCaseState

`open`, `blocked`, `closed`

### AbuseSeverity

`low`, `medium`, `high`

### AddDomain

| Field | Type | Notes |
|---|---|---|
| `customer` | uuid or null | Your own customer if absent; optional |
| `name` | string | International names in either form |

### AddSender

| Field | Type | Notes |
|---|---|---|
| `kind` | [RuleSenderKind](#rulesenderkind) |  |
| `sender` | string | A complete address, or a domain with or without `@`. At most 500 of each kind |

### AddTaxSettings

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `gstin` | string or null | optional |
| `legal_name` | string |  |
| `rate_bp` | integer | Hundredths of a percent: 1800 is 18 %. Must be 0 without a GSTIN |
| `receipt_vouchers` | boolean | Whether a reseller gets a receipt voucher for each online top-up |
| `sac` | string | Service code on invoices, 4 to 8 digits |
| `state_code` | string | GST code of the state, for example `27` |
| `valid_from` | date | First day in India on which they apply; today or later |

### AddressHolder

The mailbox that has the address now.

| Field | Type | Notes |
|---|---|---|
| `address` | string | Its own. Another one if the address is only an alias of it |
| `display_name` | string or null | optional |
| `kind` | [MailboxKind](#mailboxkind) |  |
| `mailbox` | uuid |  |

### AdjustWallet

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer | In paise |
| `description` | string or null | optional |
| `direction` | [Direction](#direction) |  |
| `kind` | [AdjustmentKind](#adjustmentkind) | `payment` if money arrived, `correction` if not |
| `reference` | string | For example the number of a bank transfer. Each one can be entered once as payment, once as credit and once as debit |
| `reverses` | uuid or null | ID of the entry of a payment that was entered here and did not last, for example because the bank took it back. Only with a correction that is a debit, and once for each payment. If the payment has a receipt voucher, a refund voucher is written for the part that no invoice has used; optional |

### AdjustmentKind

`payment`, `correction`

### AlertSeverity

`urgent`, `important`

### Alias

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `domain` | uuid |  |
| `id` | uuid | Changes when the aliases of the mailbox are set anew |
| `mailbox` | uuid |  |
| `mailbox_address` | string |  |

### Amount

Mailboxes and storage.

| Field | Type | Notes |
|---|---|---|
| `mailboxes` | integer |  |
| `storage_bytes` | integer |  |

### ApiKey

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `ends_soon` | boolean | It works and ends within 30 days. Its owner got an email |
| `expires_at` | date-time |  |
| `id` | uuid |  |
| `last_used_at` | date-time or null | Accurate to a minute; optional |
| `name` | string |  |
| `networks` | list of string | Empty: usable from everywhere |
| `permissions` | list of [Permission](#permission) | The key can do what is listed here and what its user may do at the time |
| `prefix` | string | Start of the key, to recognise it |
| `revoked_at` | date-time or null | optional |
| `user_id` | uuid | Whom the key acts for |

### AppPassword

Opens the mailbox besides its password. The secret is not known here.

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean | Made for a phone with ActiveSync ("Exchange"). Others do not work there; optional |
| `created_at` | date-time or null | optional |
| `description` | string | As the owner of the mailbox wrote it. May be empty |
| `expires_at` | date-time or null | Absent if it does not expire; optional |
| `id` | string | To remove this one; optional |
| `kind` | [AppPasswordKind](#apppasswordkind) |  |

### AppPasswordKind

`app_password`, `api_key`

### AppPasswords

| Field | Type | Notes |
|---|---|---|
| `checked_at` | date-time or null | When the mail server had these. Absent before the first check; optional |
| `checking` | boolean | A newer check is on its way. Ask again in a few seconds |
| `items` | list of [AppPassword](#apppassword) |  |
| `revoking` | boolean | All of these are about to be revoked |
| `two_step` | boolean or null | Signing in with the password also needs a code from an app. App passwords work without the code. Absent before the first check; optional |

### AskMicrosoft

| Field | Type | Notes |
|---|---|---|
| `customer` | uuid or null | Customers leave this out; optional |

### AuditCategory

`security`, `admin`

### AuditEntry

| Field | Type | Notes |
|---|---|---|
| `action` | string |  |
| `actor_email` | string or null | Absent, like `ip` and `request_id`, when the actor is outside the reader's scope; optional |
| `actor_name` | string or null | Like `actor_email`. "Support" for support access of somebody outside; optional |
| `actor_user_id` | uuid or null | Absent for the system and for callers who were not signed in; optional |
| `category` | string |  |
| `created_at` | date-time |  |
| `customer_id` | uuid or null | optional |
| `detail` | object |  |
| `id` | uuid |  |
| `ip` | string or null | optional |
| `request_id` | string or null | optional |
| `reseller_id` | uuid or null | optional |
| `resource_id` | uuid |  |
| `resource_type` | string |  |

### Availability

| Field | Type | Notes |
|---|---|---|
| `free` | boolean |  |
| `reason` | string or null | Why not; optional |
| `url` | string or null | The address it would be; optional |

### BackupJob

| Field | Type | Notes |
|---|---|---|
| `error` | string or null | Why it failed, in one word; optional |
| `finished_at` | date-time |  |
| `id` | uuid |  |
| `kind` | [BackupKind](#backupkind) |  |
| `newest_restorable` | date-time or null | optional |
| `oldest_restorable` | date-time or null | optional |
| `result` | [BackupResult](#backupresult) |  |
| `server` | string |  |
| `started_at` | date-time |  |
| `stored_bytes` | integer or null | What the storage held for this server afterwards. Of `files`, the size of the copy; optional |

### BackupKind

`full`, `differential`, `log_check`, `test_restore`, `files`

### BackupResult

`ok`, `failed`

### BackupServer

The database of the platform or of one mail server, and what could be restored of it.

| Field | Type | Notes |
|---|---|---|
| `last_backup_at` | date-time or null | optional |
| `last_jobs` | list of [LastJob](#lastjob) | The latest of each kind that has run |
| `log_archived_until` | date-time or null | Everything up to here is in the storage. Never set for `files`; optional |
| `log_files_waiting` | integer or null | optional |
| `newest_restorable` | date-time or null | optional |
| `next_backup_at` | date-time or null | optional |
| `oldest_restorable` | date-time or null | optional |
| `recovery_needed` | boolean | The database went back in time, and `after-restore` has not finished. Until then nothing in the platform can be changed |
| `reported_at` | date-time or null | The last sign of life of its backup container. Empty: there has never been one, so there is no backup; optional |
| `server` | string | `platform`, the name of a mail server, or `files` for settings, certificates and the data of the webmail |
| `storage_bytes` | integer or null | Size of the storage that all servers share, if it is limited; optional |
| `stored_bytes` | integer or null | optional |

### BeginMfaSetup

| Field | Type | Notes |
|---|---|---|
| `code` | string or null | Needed to replace an existing second factor; optional |
| `email_code` | string or null | From the email of `/me/mfa/setup/email-code`. Needed for the first setup; optional |
| `password` | password or null | Not needed right after a sign-in that requires the setup. Needed in a session that was open before; optional |

### BeginTwoStep

| Field | Type | Notes |
|---|---|---|
| `code` | string or null | From the present app of the owner, if there is one and no link was used; optional |
| `new_password` | password or null | Needed after a recovery code, and only then; optional |
| `password` | password | The present one, once more |

### BillingState

`exempt`, `paid`, `unpaid`, `none`

### BlockCustomerSending

| Field | Type | Notes |
|---|---|---|
| `reason` | string | For the history of the case, 1 to 2000 characters. The customer does not see it |

### BlockSending

| Field | Type | Notes |
|---|---|---|
| `platform_only` | boolean | Only the platform can end the block. Only the platform can ask for that; optional |
| `reason` | string | For the history of the case, 1 to 2000 characters. The customer does not see it |

### BlockedAttachments

| Field | Type | Notes |
|---|---|---|
| `blocked` | list of string | Endings such as `exe`, 1 to 100. Nobody in the company gets or sends such files |

### BlocklistEntry

An answer that is true now, or was until `ended_at`.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `checked_at` | date-time | The last answer that said so |
| `codes` | list of string | The answers of a list that has the address. They say why; see the page of the list |
| `ended_at` | date-time or null | optional |
| `id` | uuid |  |
| `list` | string |  |
| `node` | string | Name of the mail server |
| `since` | date-time |  |
| `state` | [BlocklistState](#blockliststate) |  |

### BlocklistState

What a list says about an address of a mail server.

`clean`, `listed`, `unknown`

### BrandBlock

| Field | Type | Notes |
|---|---|---|
| `blocked_at` | date-time |  |
| `reason` | string |  |

### BrandBlockReason

| Field | Type | Notes |
|---|---|---|
| `reason` | string | The reseller sees it. Up to 500 characters |

### BrandChange

| Field | Type | Notes |
|---|---|---|
| `color` | string | `#rrggbb`. Black or white text must be readable on it |
| `name` | string | 2 to 40 characters. Also the name of the sender of emails to customers |
| `subdomain` | string or null | The part before the domain of the platform. `null`: customers use the address of the platform. Not for the platform itself; optional |

### BrandColors

| Field | Type | Notes |
|---|---|---|
| `color` | string | As chosen |
| `dark` | [BrandTone](#brandtone) | Made lighter if needed: 3:1 against the page, windows and grey areas of the dark theme |
| `light` | [BrandTone](#brandtone) | The same colour, made darker if needed: 3:1 against the page and grey areas |
| `text_color` | string | Text on `color` |

### BrandSettings

What a reseller, or the platform, has set.

| Field | Type | Notes |
|---|---|---|
| `applies` | [Look](#look) | What customers see now: the own brand, else that of the level above |
| `blocked` | [BrandBlock](#brandblock) or null | optional |
| `max_subdomains` | integer |  |
| `own` | [Look](#look) or null | optional |
| `reseller_id` | uuid or null | `null` for the platform; optional |
| `subdomains` | list of [Subdomain](#subdomain) | All addresses that were ever chosen |

### BrandTone

A colour with the text that can be read on it.

| Field | Type | Notes |
|---|---|---|
| `color` | string | `#rrggbb` |
| `text` | string | `#rrggbb`, nearly black or white. Contrast at least 4.5:1 |

### CameFrom

The mailbox of the person whose address a shared mailbox got.

| Field | Type | Notes |
|---|---|---|
| `address` | string | What it was |
| `at` | date-time | When it was handed over |
| `display_name` | string or null | optional |
| `mailbox` | uuid |  |

### CatchAll

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `mailbox` | uuid |  |
| `works` | boolean | False while the mailbox is suspended or deleted: then unknown names are refused |

### Change

| Field | Type | Notes |
|---|---|---|
| `extra_mailboxes` | integer | Beyond the ones that the plan includes; optional |
| `interval` | [Interval](#interval) |  |
| `plan` | uuid |  |
| `amount_minor` | integer | As the preview showed it. The change is refused if it has changed |

### ChangeAbuseCase

| Field | Type | Notes |
|---|---|---|
| `note` | string or null | Added to the history, 1 to 2000 characters. Whoever sees the case sees it; optional |
| `platform_only` | boolean or null | Whether only the platform can end the block. Only the platform decides that; optional |

### ChangeContact

| Field | Type | Notes |
|---|---|---|
| `contact_email` | string or null | Empty text removes it; optional |
| `contact_phone` | string or null | Empty text removes it; optional |

### ChangeCopies

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `incoming` | boolean | optional |
| `outgoing` | boolean | optional |
| `staff_told` | boolean | You have told the person. We send an email as well, which nobody can switch off; optional |
| `to` | list of uuid | Up to three active mailboxes of the same company. Empty: nobody gets copies any more |

### ChangeCountryWarnings

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `warnings` | boolean |  |

### ChangeEmail

| Field | Type | Notes |
|---|---|---|
| `current_password` | password |  |
| `email` | string |  |

### ChangeForwarder

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `destinations` | list of string | Replaces all destinations |

### ChangeImport

| Field | Type | Notes |
|---|---|---|
| `server` | [OldMailServer](#oldmailserver) | One of the provider's servers, or another one if `enter_server` is true there |

### ChangeListSettings

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `destinations` | list of string or null | Replaces all addresses elsewhere; optional |
| `everyone` | boolean or null | While it is on, the chosen members are kept, and they come back with `false`; optional |
| `internal_only` | boolean or null | optional |
| `members` | list of uuid or null | Replaces all chosen members. Not while `everyone` is on or switched on; optional |

### ChangeMailMove

| Field | Type | Notes |
|---|---|---|
| `close_at` | date-time |  |
| `short_notice` | boolean | The customer agreed to less than 24 hours of notice; optional |

### ChangeMailNode

Absent fields stay as they are, `null` empties one.

| Field | Type | Notes |
|---|---|---|
| `ipv4` | string or null | In production only a public address; optional |
| `ipv6` | string or null | optional |
| `max_domains` | integer or null | at least 0; optional |
| `max_mailboxes` | integer or null | at least 0; optional |
| `region` | string or null | 1 to 100 characters; optional |
| `status` | [MailNodeStatus](#mailnodestatus) or null | optional |
| `storage_bytes` | integer or null | at least 1; optional |

### ChangeMailRules

| Field | Type | Notes |
|---|---|---|
| `attachments` | [BlockedAttachments](#blockedattachments) or null |  |
| `footer` | [MailFooter](#mailfooter) or null |  |
| `names` | [ProtectedNames](#protectednames) or null |  |
| `spam` | [SpamStrictness](#spamstrictness) |  |

### ChangeMailbox

| Field | Type | Notes |
|---|---|---|
| `allowed` | [ChangeMailboxUses](#changemailboxuses) or null | optional |
| `confirm` | [Confirm](#confirm) or null | optional |
| `display_name` | string or null | Empty to remove it; optional |
| `inside_only` | boolean or null | It writes only to people of the company, and gets mail only from them. 409 while strangers can reach it through a list or a forwarding address; optional |
| `networks_exempt` | boolean or null | It can be opened from everywhere, whatever networks the company allows; optional |
| `quota_bytes` | integer or null | Not below what the mailbox already holds; optional |
| `two_step_exempt` | boolean or null | Its owner does not need two-step sign-in, whatever the company asks for: a scanner, for example, that only knows a password. Off again, the owner has the whole time once more; optional |

### ChangeMailboxUses

Absent fields stay as they are; of a new mailbox, all but `pop3` are on.

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean or null | Phones that synchronize by ActiveSync; optional |
| `dav` | boolean or null | Calendar and contacts for phones and other programs; optional |
| `imap` | boolean or null | Reading with mail programs; optional |
| `manage_sieve` | boolean or null | Editing filters from mail programs; optional |
| `pop3` | boolean or null | Downloading with mail programs; optional |
| `sending` | boolean or null | From mail programs and from webmail; optional |

### ChangeMembers

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `members` | list of uuid | Replaces all of them. A shared mailbox may have none: then nobody can open it, and it still gets mail |

### ChangeOfManyMailboxes

| Field | Type | Notes |
|---|---|---|
| `allowed` | [ChangeMailboxUses](#changemailboxuses) or null | optional |
| `quota_bytes` | integer or null | Not below what a mailbox already holds; optional |

### ChangeOldMailbox

| Field | Type | Notes |
|---|---|---|
| `password` | password or null | optional |
| `source_user` | string or null | optional |

### ChangePassword

| Field | Type | Notes |
|---|---|---|
| `current_password` | password |  |
| `password` | password |  |

### ChangePhoneRules

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean | Can be turned on only while the platform offers it, and off at any time |
| `confirm` | [Confirm](#confirm) or null | optional |

### ChangePlan

| Field | Type | Notes |
|---|---|---|
| `description` | string or null | Empty to remove it; optional |
| `name` | string or null | optional |
| `status` | [PlanStatus](#planstatus) or null | optional |

### ChangeSignInRules

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `networks` | list of string | Addresses or networks such as `203.0.113.0/24`, at most 20. Mailboxes can be opened only from there, also with app passwords. Empty: from everywhere |
| `two_step_days` | integer or null | Ask owners for two-step sign-in, and give each 3 to 30 days for it. Absent or `null`: do not ask. Then every mailbox that waits opens again; optional |

### ChangeTenant

| Field | Type | Notes |
|---|---|---|
| `contact_email` | string or null | Empty text removes it; optional |
| `contact_phone` | string or null | Empty text removes it; optional |
| `external_id` | string or null | Your own number for it, only for the platform. `null` removes it; optional |
| `name` | string or null | optional |

### Choice

| Field | Type | Notes |
|---|---|---|
| `extra_mailboxes` | integer | Beyond the ones that the plan includes; optional |
| `interval` | [Interval](#interval) |  |
| `plan` | uuid |  |

### ChooseMailNode

| Field | Type | Notes |
|---|---|---|
| `mail_node` | uuid or null | A mail server, or `null` to leave the choice to the platform. Must be present |

### ChosenPassword

| Field | Type | Notes |
|---|---|---|
| `keep_recovery` | boolean | Use the address that got the invitation for a forgotten password; optional |
| `password` | password |  |
| `token` | string | From the link, behind `#token=`, or from `/mailbox-password/code` |

### CloseAbuseCase

| Field | Type | Notes |
|---|---|---|
| `note` | string or null | What you found out, 1 to 2000 characters; optional |

### CloudflareApply

| Field | Type | Notes |
|---|---|---|
| `fingerprint` | string | From the preview. Nothing happens if the records have changed since |
| `replace` | list of [RecordPurpose](#recordpurpose) | Conflicts to resolve by replacing the existing records. All others stay as they are; optional |
| `token` | password | As for the preview |

### CloudflareChange

| Field | Type | Notes |
|---|---|---|
| `action` | [CloudflareChangeAction](#cloudflarechangeaction) |  |
| `existing` | list of string | The records there now that concern this purpose, ready to be shown |
| `name` | string |  |
| `purpose` | [RecordPurpose](#recordpurpose) |  |
| `type` | [RecordType](#recordtype) |  |
| `value` | string | What will be there after the change. For SPF this can be the customer's record with ours added |

### CloudflareChangeAction

`keep`, `add`, `conflict`, `manual`

### CloudflarePlan

What a write would do. It holds until `fingerprint` changes.

| Field | Type | Notes |
|---|---|---|
| `changes` | list of [CloudflareChange](#cloudflarechange) | In the order of the expected records |
| `fingerprint` | string |  |
| `zone` | string |  |

### CloudflarePreview

| Field | Type | Notes |
|---|---|---|
| `token` | password | API token with Zone Read and DNS Edit for this domain only. It is used for this request and never stored |

### Code

| Field | Type | Notes |
|---|---|---|
| `code` | string | Six digits from the app, or a recovery code |

### CodeAccepted

| Field | Type | Notes |
|---|---|---|
| `token` | string | For `/mailbox-password/open` and `/mailbox-password/set`, within 15 minutes |

### Confirm

Who is signed in proves it again.

| Field | Type | Notes |
|---|---|---|
| `code` | string or null | Six digits from your app, or a recovery code. Needed if you have two-step sign-in; optional |
| `password` | password | Your own password |

### ConfirmEmail

| Field | Type | Notes |
|---|---|---|
| `token` | string | From the link in the email |

### ConfirmTwoStep

| Field | Type | Notes |
|---|---|---|
| `code` | string | From the app that was just set up |

### Connection

| Field | Type | Notes |
|---|---|---|
| `phones` | [PhoneSettings](#phonesettings) | What a phone needs besides, or instead. What is absent is switched off, or not offered |
| `servers` | list of [MailServer](#mailserver) | Whether each of them is allowed says `allowed` of the mailbox. Of several with the same protocol the first is the better one. The host is the permanent name of the domain if there is one, else its mail server |
| `username` | string | The user name for all of them |
| `webmail_url` | string | With the brand that the customer sees |

### CopiedTo

For the owner.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `incoming` | boolean |  |
| `outgoing` | boolean |  |

### CountrySource

The licence of the list (CC BY 4.0) asks for this, as a link, wherever a country is shown.

| Field | Type | Notes |
|---|---|---|
| `date` | date | The day of the list |
| `text` | string |  |
| `url` | string |  |

### CountryWarnings

| Field | Type | Notes |
|---|---|---|
| `country_source` | [CountrySource](#countrysource) or null | optional |
| `warnings` | boolean | Owners of mailboxes, administrators and people with an account get an email when somebody signs in from a country that is new for them |

### CreateApiKey

| Field | Type | Notes |
|---|---|---|
| `code` | string or null | Needed if you use two-step sign-in; optional |
| `expires_at` | date-time | At most one year from now |
| `name` | string |  |
| `networks` | list of string | At most 20 addresses or networks, such as `192.0.2.7` or `2001:db8::/32`. Usable from everywhere if empty; optional |
| `password` | password | Your own password |
| `permissions` | list of [Permission](#permission) | Not possible: users, API keys, the mail queue, and changing prices, wallets or subscriptions |

### CreateAppPassword

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean | For a phone with ActiveSync ("Exchange"): only such an app password works there. It also works for mail, calendar and contacts, but not for filters. 409 if the mailbox may not use ActiveSync; optional |
| `code` | string or null | From the app of the owner, with two-step sign-in; optional |
| `days` | integer or null | 1 to 3650. Absent: it does not expire; at least 0; optional |
| `description` | string | 1 to 60 letters, for example the phone it is for |
| `password` | password | The present one, once more |

### CreateCustomer

| Field | Type | Notes |
|---|---|---|
| `contact_email` | string or null | optional |
| `contact_phone` | string or null | optional |
| `external_id` | string or null | Your own number for it, only for the platform: 1 to 100 letters, digits and signs. A second request with the same one makes no second customer: `409`, and `fields.external_id` is the ID of the first; optional |
| `name` | string |  |
| `reseller` | uuid or null | Your own tenant if absent; optional |

### CreateForwarder

| Field | Type | Notes |
|---|---|---|
| `address` | string | Complete address in an active domain. It has no mailbox of its own |
| `confirm` | [Confirm](#confirm) or null | optional |
| `destinations` | list of string | One to five complete addresses, here or elsewhere. None may be a forwarding address of the same customer |

### CreateImport

| Field | Type | Notes |
|---|---|---|
| `csv` | string or null | The first row names the columns: `address`, `password` and, if needed, `user`; optional |
| `mailboxes` | list of [OldMailbox](#oldmailbox) or null | optional |
| `domain` | uuid |  |
| `include_junk` | boolean | optional |
| `include_trash` | boolean | optional |
| `microsoft_tenant` | uuid or null | ID in `GET /microsoft-tenants`. Absent: the only one there is; optional |
| `pop3_read` | boolean or null | POP3 does not say what was read. True if absent: everything counts as read; optional |
| `provider` | string | As in `GET /import-providers` |
| `recent_mail` | [MailImportRecentMail](#mailimportrecentmail) | optional |
| `server` | [OldMailServer](#oldmailserver) or null | optional |

### CreateList

| Field | Type | Notes |
|---|---|---|
| `address` | string | Complete address in an active domain. It has no mailbox of its own |
| `confirm` | [Confirm](#confirm) or null | optional |
| `destinations` | list of string | Up to five complete addresses elsewhere. None may be a list or a forwarding address of the same customer; optional |
| `everyone` | boolean | Every mailbox of a person in the domain is a member, also those made later; optional |
| `internal_only` | boolean or null | Only people of this customer may write to it. If absent: on with `everyone`, else off; optional |
| `members` | list of uuid | Up to 500 mailboxes of the same domain. Not together with `everyone`; optional |

### CreateMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string | Complete address. The domain must be active |
| `aliases` | list of string | Further names in the same domain, as many as the subscription allows; optional |
| `allowed` | [ChangeMailboxUses](#changemailboxuses) or null | optional |
| `display_name` | string or null | optional |
| `invite` | [InviteOwner](#inviteowner) or null | optional |
| `kind` | [MailboxKind](#mailboxkind) | A `shared` mailbox belongs to nobody: its members open it with their own sign-in; optional |
| `members` | list of uuid | Who can open the shared mailbox: at most 20 mailboxes of people in the same domain; optional |
| `password` | password or null | Stored only as a hash. A person needs one or `invite`; a shared mailbox has none; optional |
| `quota_bytes` | integer or null | At most what the subscription allows; 1 GiB or that if absent; optional |

### CreatePlan

| Field | Type | Notes |
|---|---|---|
| `aliases` | integer | Per mailbox |
| `api_access` | boolean |  |
| `domains` | integer |  |
| `forwarders` | integer | Forwarding addresses per domain |
| `mailboxes` | integer |  |
| `shared_mailboxes` | integer | Shared mailboxes that come with it. Each further one counts as a mailbox; optional |
| `storage_bytes` | integer | Per mailbox |
| `description` | string or null | optional |
| `name` | string |  |

### CreateReseller

| Field | Type | Notes |
|---|---|---|
| `contact_email` | string or null | optional |
| `contact_phone` | string or null | optional |
| `external_id` | string or null | Your own number for it, only for the platform: 1 to 100 letters, digits and signs. A second request with the same one makes no second reseller: `409`, and `fields.external_id` is the ID of the first; optional |
| `kind` | [ResellerKind](#resellerkind) |  |
| `name` | string |  |
| `parent` | uuid or null | Master reseller above. A master's own users may leave it out; optional |

### CreatedApiKey

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `ends_soon` | boolean | It works and ends within 30 days. Its owner got an email |
| `expires_at` | date-time |  |
| `id` | uuid |  |
| `last_used_at` | date-time or null | Accurate to a minute; optional |
| `name` | string |  |
| `networks` | list of string | Empty: usable from everywhere |
| `permissions` | list of [Permission](#permission) | The key can do what is listed here and what its user may do at the time |
| `prefix` | string | Start of the key, to recognise it |
| `revoked_at` | date-time or null | optional |
| `user_id` | uuid | Whom the key acts for |
| `key` | string | Shown only now. Send it as `Authorization: Bearer rm_live_...` |

### CreatedAppPassword

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `id` | string |  |
| `password` | string | Shown only now. Programs use it with the address of the mailbox |
| `state` | [MailboxSecurity](#mailboxsecurity) |  |

### Credentials

| Field | Type | Notes |
|---|---|---|
| `email` | string |  |
| `password` | password |  |

### Customer

| Field | Type | Notes |
|---|---|---|
| `billing_blocked_at` | date-time or null | Since then it is blocked because something is not paid: nobody can use the mailboxes, and mail that arrives is kept. Absent if you may not see bills; optional |
| `contact_email` | string or null | optional |
| `contact_phone` | string or null | optional |
| `created_at` | date-time |  |
| `erase_requested_at` | date-time or null | Since then nothing about it can be changed, and its personal data is being erased; optional |
| `erased_at` | date-time or null | Name, contact, users and everything else that is personal is gone. Invoices stay; optional |
| `external_id` | string or null | Number of another portal. Only the platform sees it; optional |
| `id` | uuid |  |
| `name` | string |  |
| `plan_name` | string or null | Of the plan that another portal gave, or of the subscription that has not ended, as your seller calls it. Absent, like its state, if there is none or you may not see bills; optional |
| `reseller` | uuid or null | Reseller or master reseller; absent for a direct customer of the platform; optional |
| `reseller_name` | string or null | optional |
| `sending_blocked_at` | date-time or null | None of its mailboxes can send and it forwards nothing, because several of its mailboxes look stolen. Only the platform ends it; optional |
| `status` | [TenantStatus](#tenantstatus) |  |
| `subscription_state` | [SubscriptionState](#subscriptionstate) or null | optional |
| `suspension_reason` | [SuspensionReason](#suspensionreason) or null | optional |

### CustomerCounts

| Field | Type | Notes |
|---|---|---|
| `active` | integer |  |
| `closed` | integer |  |
| `new_this_month` | integer | Created in this month, as in India, and not closed again |
| `suspended` | integer |  |

### Dashboard

| Field | Type | Notes |
|---|---|---|
| `customers` | [CustomerCounts](#customercounts) or null | optional |
| `domains` | [DomainCounts](#domaincounts) or null | optional |
| `kind` | [TenantKind](#tenantkind) |  |
| `mailboxes` | [MailboxCounts](#mailboxcounts) or null | optional |
| `payments_this_month` | [PaymentsReceived](#paymentsreceived) or null | optional |
| `plan` | [OwnPlan](#ownplan) or null | optional |
| `resellers` | [ResellerCounts](#resellercounts) or null | optional |
| `subscription` | [OwnSubscription](#ownsubscription) or null | optional |
| `subscriptions` | [SubscriptionCounts](#subscriptioncounts) or null | optional |
| `usage` | [Usage](#usage) or null | optional |
| `wallet` | [WalletSummary](#walletsummary) or null | optional |
| `mail_moves` | [MailMoveCounts](#mailmovecounts) or null | optional |
| `mail_names` | [MailNameCounts](#mailnamecounts) or null | optional |
| `mail_nodes` | [MailNodeCounts](#mailnodecounts) or null | optional |

### Delivery

| Field | Type | Notes |
|---|---|---|
| `at` | date-time | When it happened |
| `attempts` | integer |  |
| `customer` | uuid or null | optional |
| `finished_at` | date-time or null | optional |
| `id` | uuid | The receiver gets this ID as well. It stays when the message is sent again |
| `kind` | string |  |
| `last_attempt_at` | date-time or null | optional |
| `next_attempt_at` | date-time or null | Only while it waits; optional |
| `problem` | string or null | `status`, `redirect`, `timeout`, `unreachable`, `certificate`, `unknown_name`, `private_address`, `own_address`, `secret`, `receiver_removed` or `restored`; optional |
| `reseller` | uuid or null | optional |
| `resource` | [Resource](#resource) |  |
| `state` | string | `waiting`, `delivered` or `given_up` |
| `status` | integer or null | Of the last HTTP answer. Its text is not kept; optional |

### DeliveryState

`waiting`, `delivered`, `given_up`

### DeliveryStatus

`waiting`, `delayed`, `delivered`, `failed`

### Direction

`credit`, `debit`

### DmarcDay

What other mail providers report about mail with a domain as its sender.

| Field | Type | Notes |
|---|---|---|
| `day` | date |  |
| `others` | integer | From elsewhere: other services of the customer, or forgeries |
| `others_failed` | integer |  |
| `ours` | integer | Messages from our mail servers, and how many of them failed the check |
| `ours_failed` | integer |  |

### Document

Complete in itself: seller, buyer and tax as they were.

| Field | Type | Notes |
|---|---|---|
| `buyer` | [Party](#party) |  |
| `cgst_minor` | integer |  |
| `corrects` | uuid or null | The invoice of a credit note, or the receipt voucher of a refund voucher; optional |
| `corrects_date` | date or null | Day on which that document was issued; optional |
| `corrects_number` | string or null | optional |
| `created_at` | date-time |  |
| `currency` | string |  |
| `customer` | uuid or null | Buyer, if it is a customer directly under the platform; optional |
| `id` | uuid |  |
| `igst_minor` | integer |  |
| `issued_on` | date |  |
| `kind` | [DocumentKind](#documentkind) |  |
| `month` | date or null | First day of the month that an invoice is about; optional |
| `net_minor` | integer |  |
| `number` | string |  |
| `payment` | uuid or null | Payment that belongs to a voucher or to the invoice of a customer; optional |
| `pdf_ready` | boolean | Whether the PDF file can be downloaded. It is written in the background, usually within seconds |
| `place_of_supply` | string | GST code of the state that gets the tax |
| `place_of_supply_name` | string |  |
| `reason` | string or null | optional |
| `reseller` | uuid or null | Buyer, if it is a reseller; optional |
| `seller` | [Party](#party) |  |
| `sgst_minor` | integer |  |
| `total_minor` | integer |  |

### DocumentDetail

| Field | Type | Notes |
|---|---|---|
| `buyer` | [Party](#party) |  |
| `cgst_minor` | integer |  |
| `corrects` | uuid or null | The invoice of a credit note, or the receipt voucher of a refund voucher; optional |
| `corrects_date` | date or null | Day on which that document was issued; optional |
| `corrects_number` | string or null | optional |
| `created_at` | date-time |  |
| `currency` | string |  |
| `customer` | uuid or null | Buyer, if it is a customer directly under the platform; optional |
| `id` | uuid |  |
| `igst_minor` | integer |  |
| `issued_on` | date |  |
| `kind` | [DocumentKind](#documentkind) |  |
| `month` | date or null | First day of the month that an invoice is about; optional |
| `net_minor` | integer |  |
| `number` | string |  |
| `payment` | uuid or null | Payment that belongs to a voucher or to the invoice of a customer; optional |
| `pdf_ready` | boolean | Whether the PDF file can be downloaded. It is written in the background, usually within seconds |
| `place_of_supply` | string | GST code of the state that gets the tax |
| `place_of_supply_name` | string |  |
| `reason` | string or null | optional |
| `reseller` | uuid or null | Buyer, if it is a reseller; optional |
| `seller` | [Party](#party) |  |
| `sgst_minor` | integer |  |
| `total_minor` | integer |  |
| `advances` | list of [UsedAdvance](#usedadvance) |  |
| `items` | list of [DocumentItem](#documentitem) |  |

### DocumentItem

| Field | Type | Notes |
|---|---|---|
| `cgst_minor` | integer |  |
| `charge` | uuid or null | optional |
| `description` | string |  |
| `igst_minor` | integer |  |
| `net_minor` | integer |  |
| `period_end` | date or null | The first day that is not included; optional |
| `period_start` | date or null | optional |
| `position` | integer | In a credit note, the same as in its invoice |
| `sac` | string |  |
| `sgst_minor` | integer |  |
| `tax_rate_bp` | integer |  |

### DocumentKind

`invoice`, `credit_note`, `receipt_voucher`, `refund_voucher`

### Domain

| Field | Type | Notes |
|---|---|---|
| `being_prepared` | boolean | Ownership is proven, and the platform still has to find a place for the domain. Its owner has nothing to do |
| `catch_all` | [CatchAll](#catchall) or null | optional |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `dns_ok` | boolean or null | Whether all records for mail were right at the last check. Absent until there are any; optional |
| `expires_at` | date-time or null | When a claim without proof ends; optional |
| `id` | uuid |  |
| `last_error` | string or null | Why the last step on the mail server failed; it is repeated. Only for the platform; optional |
| `mail_arrives` | [MailArrives](#mailarrives) or null | optional |
| `mail_node` | uuid or null | Only for the platform; optional |
| `mailboxes` | integer | How many mailboxes it has, also deleted ones that still have their mail |
| `main_domain` | [DomainLink](#domainlink) or null | optional |
| `moving` | boolean | Closed for up to an hour while it is moved to another server. Nobody can sign in, and all changes except suspending answer 409 |
| `name` | string | International names in punycode |
| `name_taken` | boolean | Ownership is proven, but the name is already in use by another customer of the platform. Its operator has to decide |
| `sending_since` | date-time or null | Since when its mailboxes may send: SPF and DKIM were right once; optional |
| `status` | [DomainStatus](#domainstatus) |  |
| `suspension_reason` | [SuspensionReason](#suspensionreason) or null | optional |
| `unknown_mailboxes` | integer or null | How many mailboxes only the mail server knows. Only for the platform; optional |
| `verified_at` | date-time or null | optional |
| `wanted_mail_node` | uuid or null | The mail server that an administrator chose before there was one. Only for the platform; optional |

### DomainCounts

Each domain counts once, except for `problems` and `being_prepared`.

| Field | Type | Notes |
|---|---|---|
| `active` | integer |  |
| `being_prepared` | integer | Those of the pending ones that are proven and wait for a mail server with room. They are repeated until there is one |
| `deleting` | integer |  |
| `pending` | integer |  |
| `problems` | integer | Those of the active ones whose DNS records are not all right, which is `dns_ok: false` in the list |
| `suspended` | integer |  |
| `verified` | integer |  |

### DomainDetail

| Field | Type | Notes |
|---|---|---|
| `being_prepared` | boolean | Ownership is proven, and the platform still has to find a place for the domain. Its owner has nothing to do |
| `catch_all` | [CatchAll](#catchall) or null | optional |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `dns_ok` | boolean or null | Whether all records for mail were right at the last check. Absent until there are any; optional |
| `expires_at` | date-time or null | When a claim without proof ends; optional |
| `id` | uuid |  |
| `last_error` | string or null | Why the last step on the mail server failed; it is repeated. Only for the platform; optional |
| `mail_arrives` | [MailArrives](#mailarrives) or null | optional |
| `mail_node` | uuid or null | Only for the platform; optional |
| `mailboxes` | integer | How many mailboxes it has, also deleted ones that still have their mail |
| `main_domain` | [DomainLink](#domainlink) or null | optional |
| `moving` | boolean | Closed for up to an hour while it is moved to another server. Nobody can sign in, and all changes except suspending answer 409 |
| `name` | string | International names in punycode |
| `name_taken` | boolean | Ownership is proven, but the name is already in use by another customer of the platform. Its operator has to decide |
| `sending_since` | date-time or null | Since when its mailboxes may send: SPF and DKIM were right once; optional |
| `status` | [DomainStatus](#domainstatus) |  |
| `suspension_reason` | [SuspensionReason](#suspensionreason) or null | optional |
| `unknown_mailboxes` | integer or null | How many mailboxes only the mail server knows. Only for the platform; optional |
| `verified_at` | date-time or null | optional |
| `wanted_mail_node` | uuid or null | The mail server that an administrator chose before there was one. Only for the platform; optional |
| `copying_import` | uuid or null | An import that is still being set up or copies old mail into this domain. Until it waits for the MX record, that record should not be changed; optional |
| `recommended` | list of [RecommendedRecord](#recommendedrecord) | Records that help mail programs to find their servers. Nothing depends on them |
| `records` | list of [DomainRecord](#domainrecord) | What the owner has to publish: first the proof of ownership, then the records for mail |
| `second_domains` | list of [DomainLink](#domainlink) | Domains in which every address of this one exists as well |

### DomainHit

| Field | Type | Notes |
|---|---|---|
| `customer` | uuid |  |
| `customer_name` | string |  |
| `id` | uuid |  |
| `name` | string |  |

### DomainLink

| Field | Type | Notes |
|---|---|---|
| `id` | uuid |  |
| `name` | string |  |

### DomainRecord

| Field | Type | Notes |
|---|---|---|
| `checked_at` | date-time or null | optional |
| `failing_since` | date-time or null | Since when DNS cannot be asked; `state` is older than that; optional |
| `found` | list of string | What is published instead |
| `name` | string |  |
| `purpose` | [RecordPurpose](#recordpurpose) |  |
| `state` | [RecordState](#recordstate) or null | optional |
| `suggestion` | string or null | To publish instead of `value`, because it keeps what is there already; optional |
| `type` | [RecordType](#recordtype) |  |
| `value` | string |  |

### DomainStatus

`pending`, `verified`, `active`, `suspended`, `deleting`

### DrainMailNode

| Field | Type | Notes |
|---|---|---|
| `close_at` | date-time | When the first domains move. The others follow a day later each |
| `mail_nodes` | list of uuid | Mail servers that take the domains, wherever there is room |
| `per_day` | integer | How many domains move on one day; at least 0 |
| `short_notice` | boolean | The customers agreed to less than 24 hours of notice; optional |

### Effect

When something that was ordered begins.

`now`, `payment`, `renewal`

### Ended

| Field | Type | Notes |
|---|---|---|
| `ended` | integer | Number of sessions that were ended; at least 0 |

### EndedOwn

| Field | Type | Notes |
|---|---|---|
| `ended` | integer | Number of sessions that were ended; at least 0 |
| `sign_in` | [SignIn](#signin) or null | optional |

### EraseCustomer

| Field | Type | Notes |
|---|---|---|
| `name` | string | Its name exactly as shown, to be sure |
| `reason` | string | For the audit log, 10 to 500 characters. It stays, so it names nobody |

### ErrorCode

Stable, machine-readable error codes. Clients may match on these.

`VALIDATION_FAILED`, `UNAUTHENTICATED`, `NETWORK_NOT_ALLOWED`, `INVALID_CREDENTIALS`, `INVALID_CODE`, `INVALID_LINK`, `MFA_REQUIRED`, `CONFIRMATION_NEEDED`, `FORBIDDEN`, `NOT_FOUND`, `METHOD_NOT_ALLOWED`, `CONFLICT`, `ADDRESS_TAKEN`, `LIMIT_REACHED`, `DOES_NOT_FIT`, `UNPAID`, `NO_PLAN`, `BILLING_ELSEWHERE`, `RATE_LIMITED`, `SERVICE_UNAVAILABLE`, `INTERNAL`

### FalseNameAction

`warn`, `junk`

### Figure

| Field | Type | Notes |
|---|---|---|
| `lines` | list of [FigureLine](#figureline) or null | Absent: this one could not be read. Empty: nothing was measured; optional |
| `name` | string | For example `mail_queue` |
| `unit` | [FigureUnit](#figureunit) |  |

### FigureLine

| Field | Type | Notes |
|---|---|---|
| `name` | string or null | The mail server, host or database. Absent if there is only one line; optional |
| `values` | list of number or null | `null` where nothing was measured |

### FigureRange

`24h`, `7d`, `30d`

### FigureUnit

`messages`, `messages_per_hour`, `attempts_per_hour`, `percent`, `requests_per_minute`

### Figures

Values for small charts, each with the same times.

| Field | Type | Notes |
|---|---|---|
| `available` | boolean | `false`: there is no Prometheus, or it does not answer. `figures` is then empty |
| `figures` | list of [Figure](#figure) | Always the same ones in the same order |
| `from` | date-time | Time of the first value of every line |
| `range` | [FigureRange](#figurerange) |  |
| `step_seconds` | integer | Between two values |

### FirstAdministrator

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `display_name` | string or null | What stands before the `@` if absent; optional |
| `email` | string |  |

### ForgotPassword

| Field | Type | Notes |
|---|---|---|
| `email` | string |  |

### Forwarder

An address without a mailbox. Mail to it goes to all destinations.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `automatic` | boolean | `postmaster@` or `abuse@`, made by us. Leads to the oldest mailbox of the domain until the destinations are changed, and cannot be deleted |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `customer_sending_blocked_at` | date-time or null | It passes nothing on, because several mailboxes of the customer look stolen. Only the platform ends it; optional |
| `destinations` | list of string | Of a list, only those that are not its members |
| `domain` | uuid |  |
| `id` | uuid |  |
| `kind` | [ForwarderKind](#forwarderkind) |  |
| `last_error` | string or null | Why the last step on the mail server failed; it is repeated. Only for the platform; optional |
| `left_out` | list of string | Destinations that get nothing, because the mail server does not pass mail on to them |
| `moving` | boolean | Its domain is closed for up to an hour while it is moved to another server. All changes answer 409 |
| `pending` | boolean | The mail server does not have the latest change yet |
| `status` | [ForwarderStatus](#forwarderstatus) |  |

### ForwarderKind

`forwarder`, `list`

### ForwarderStatus

`active`, `deleting`

### GivenBy

`platform`, `reseller`

### GivenPlan

The plan that a customer was given.

| Field | Type | Notes |
|---|---|---|
| `blocked` | boolean | Not paid: nobody can send, and nothing can be added. Mail still arrives |
| `from` | [GivenBy](#givenby) |  |
| `mailboxes` | integer | All of them, not in addition to those of the plan |
| `plan` | [NamedPlan](#namedplan) |  |
| `reseller` | uuid or null | Whose total it is a share of; optional |
| `since` | date-time |  |
| `storage_bytes` | integer or null | Of the whole company. Absent: only each mailbox has a limit, that of the plan; optional |
| `use` | [InUse](#inuse) |  |

### GrantableRole

| Field | Type | Notes |
|---|---|---|
| `permissions` | list of [Permission](#permission) | What you can give to a person with this role on top of it |
| `role` | [Role](#role) |  |

### GroupMember

A mailbox that belongs to a shared mailbox or a list.

| Field | Type | Notes |
|---|---|---|
| `active` | boolean | Not while it is suspended or deleted. Back by itself when it is restored |
| `address` | string |  |
| `display_name` | string or null | optional |
| `id` | uuid |  |
| `status` | [MailboxStatus](#mailboxstatus) |  |

### HandOverMailbox

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `display_name` | string or null | Name of the shared mailbox. Absent: that of the person. Empty: none; optional |
| `members` | list of uuid | 1 to 20 people of the same domain, who open the shared mailbox |
| `old_mail` | boolean | Whether they get a copy of the old mail, without junk and trash |
| `reason` | string or null | 5 to 500 characters, needed with `old_mail`. It stays in the audit log; optional |

### HandedOver

| Field | Type | Notes |
|---|---|---|
| `address` | string | That it has now |
| `at` | date-time |  |
| `copied` | integer or null | Messages. Absent before they are counted; optional |
| `old_mail` | [OldMailState](#oldmailstate) |  |
| `old_mail_problem` | [OldMailProblem](#oldmailproblem) or null | optional |
| `to` | uuid | The shared mailbox |
| `total` | integer or null | Without junk and trash, which stay behind; optional |
| `unreadable` | integer or null | So many of them are encrypted for the person. Colleagues cannot read their copies; optional |

### HealthReport

| Field | Type | Notes |
|---|---|---|
| `components` | object of [HealthStatus](#healthstatus) | optional |
| `status` | [HealthStatus](#healthstatus) |  |

### HealthStatus

`up`, `down`

### Import

How far an import is.

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `done` | integer | Of these, how many the mail server has |
| `id` | uuid |  |
| `total` | integer |  |

### ImportMailboxes

| Field | Type | Notes |
|---|---|---|
| `csv` | string | CSV with a header row. Columns: `address`, and if needed `name`, `password`, `quota_mb` and `aliases` (separated by spaces). At most 200 rows, all of one customer |

### ImportProvider

| Field | Type | Notes |
|---|---|---|
| `available` | boolean | False: the platform has not set it up |
| `daily_bytes` | integer or null | The provider hands out no more than this on one day, for each mailbox; at least 0; optional |
| `enter_server` | boolean | People enter the host themselves |
| `help_url` | string or null | optional |
| `id` | string |  |
| `name` | string |  |
| `note` | string or null | optional |
| `servers` | list of [ImportServer](#importserver) | The recommended one first |
| `sign_in` | [OldMailSignIn](#oldmailsignin) |  |
| `steps` | list of string | What has to be done at the provider first |

### ImportResult

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `done` | integer | Of these, how many the mail server has |
| `id` | uuid |  |
| `total` | integer |  |
| `mailboxes` | list of [ImportedMailbox](#importedmailbox) | In the order of the rows. Empty if this repeats an earlier request |

### ImportServer

| Field | Type | Notes |
|---|---|---|
| `host` | string or null | Null if people enter it; optional |
| `label` | string | For whom it is, or what it can do |
| `port` | integer | at least 0 |
| `protocol` | [OldMailProtocol](#oldmailprotocol) |  |

### ImportedMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `id` | uuid |  |
| `invited` | boolean | The owner got an email to choose the password |
| `password` | string or null | Generated, because the row had none. Shown only in this answer; optional |

### InUse

What counts towards the limits.

| Field | Type | Notes |
|---|---|---|
| `domains` | integer |  |
| `mailboxes` | integer | With shared ones beyond those that the plan includes, and deleted ones until they are destroyed |
| `storage_bytes` | integer | What all mailboxes may hold together, not what is in them |

### Interval

`month`, `year`

### InviteAgain

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `email` | string or null | An address that the owner can read already, not one of this mailbox; optional |
| `link` | boolean | `true`: the answer has the link, once, and you pass it on. The owner is told; optional |
| `lock` | boolean | `true`: the present password and all app passwords stop working at once. Otherwise when the owner has chosen a new one; optional |

### InviteOwner

Where the link for the owner goes: exactly one of the two.

| Field | Type | Notes |
|---|---|---|
| `email` | string or null | An address that the owner can read already, not one of this mailbox; optional |
| `link` | boolean | `true`: the answer has the link, once, and you pass it on. The owner is told; optional |

### InviteUser

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `display_name` | string |  |
| `email` | string |  |
| `role` | [Role](#role) |  |
| `tenant` | [TenantRef](#tenantref) or null | optional |

### InvitedMailbox

| Field | Type | Notes |
|---|---|---|
| `absence` | [AbsenceSummary](#absencesummary) or null | optional |
| `access` | [MailboxAccess](#mailboxaccess) |  |
| `address` | string | If `address_released`, what it was |
| `address_released` | boolean | The address and all aliases belong to nobody or to somebody else now |
| `address_releasing` | boolean | They are being given away, and nobody else can have them yet. That usually takes 15 to 30 minutes, and some hours while mail for one of them still waits: it goes back to its senders first |
| `address_taken` | boolean | If `address_released`: nobody new can have the address, because a mailbox, a list or a forwarding address has it, or it is just being freed again |
| `address_with` | [AddressHolder](#addressholder) or null | optional |
| `aliases` | list of string | Further addresses that deliver to this mailbox and can send from it |
| `allowed` | [MailboxUses](#mailboxuses) |  |
| `awaiting_password` | boolean | The owner has not chosen a password yet, and nobody knows the present one |
| `came_from` | [CameFrom](#camefrom) or null | optional |
| `checked_at` | date-time or null | optional |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `customer_sending_blocked_at` | date-time or null | None of the customer's mailboxes can send, because several look stolen. Only the platform ends it; optional |
| `display_name` | string or null | optional |
| `domain` | uuid |  |
| `domain_suspended` | boolean | Mail for the whole domain is stopped |
| `handed_over` | [HandedOver](#handedover) or null | optional |
| `id` | uuid |  |
| `import` | uuid or null | optional |
| `inside_only` | boolean | Writes only to people of the company, and gets mail only from them |
| `invitation` | [MailboxInvitation](#mailboxinvitation) or null | optional |
| `kind` | [MailboxKind](#mailboxkind) |  |
| `last_error` | string or null | Why the last step on the mail server failed; it is repeated. Only for the platform; optional |
| `last_sign_in_at` | date-time or null | By any way, to about an hour. Only in the list with `unused_since`, and absent there if nobody has signed in since the mail log began; optional |
| `members` | integer or null | How many people were chosen to open the shared mailbox. Absent for that of a person; optional |
| `missing_since` | date-time or null | Since when the mail server no longer has it. It is not created anew. Only for the platform; optional |
| `moving` | boolean | The domain is closed for up to an hour while it is moved to another server. Nobody can sign in, and all changes except suspending answer 409 |
| `networks_exempt` | boolean | Can be opened from everywhere, whatever networks the company allows |
| `password_lost_at` | date-time or null | Its mail server was restored to a time before the last new password. As the old one may be stolen, nobody can sign in until a new one is set. Mail still arrives; optional |
| `pending` | boolean | The mail server does not have the latest change yet |
| `purge_at` | date-time or null | When a deleted mailbox is destroyed; optional |
| `quota_bytes` | integer |  |
| `recovery` | [MailboxRecovery](#mailboxrecovery) or null | optional |
| `sending_block` | [SendingBlock](#sendingblock) or null | optional |
| `status` | [MailboxStatus](#mailboxstatus) |  |
| `suspension_reason` | [SuspensionReason](#suspensionreason) or null | optional |
| `two_step` | [TwoStepState](#twostepstate) or null | optional |
| `two_step_due_at` | date-time or null | The company asks for it, and until then the owner has time. Absent: nobody asks; optional |
| `two_step_exempt` | boolean | An administrator decided that this one does not need it |
| `two_step_locked` | boolean | That time is over: the password alone opens nothing until the owner has set it up. Mail arrives, and app passwords that were there before go on |
| `used_bytes` | integer or null | At the last check. Absent before the first; optional |
| `invitation_link` | string or null | Only if you asked for the link, and only in this answer. Whoever has it chooses the password; optional |

### IssueCreditNote

| Field | Type | Notes |
|---|---|---|
| `invoice` | uuid |  |
| `item` | integer | Position of the item in the invoice |
| `net_minor` | integer | In paise, without tax. The tax follows from the item. All credit notes together cannot exceed the item |
| `reason` | string | Printed on the credit note |

### LastJob

| Field | Type | Notes |
|---|---|---|
| `error` | string or null | Why it failed, in one word; optional |
| `finished_at` | date-time |  |
| `kind` | [BackupKind](#backupkind) |  |
| `result` | [BackupResult](#backupresult) |  |

### LastProblem

| Field | Type | Notes |
|---|---|---|
| `at` | date-time |  |
| `problem` | string |  |
| `status` | integer or null | Of the HTTP answer, if there was one; optional |

### LinkToken

A link from an email or from an administrator.

| Field | Type | Notes |
|---|---|---|
| `token` | string | From the link, behind `#token=` |

### LinkedMailbox

| Field | Type | Notes |
|---|---|---|
| `absence` | [AbsenceSummary](#absencesummary) or null | optional |
| `access` | [MailboxAccess](#mailboxaccess) |  |
| `address` | string | If `address_released`, what it was |
| `address_released` | boolean | The address and all aliases belong to nobody or to somebody else now |
| `address_releasing` | boolean | They are being given away, and nobody else can have them yet. That usually takes 15 to 30 minutes, and some hours while mail for one of them still waits: it goes back to its senders first |
| `address_taken` | boolean | If `address_released`: nobody new can have the address, because a mailbox, a list or a forwarding address has it, or it is just being freed again |
| `address_with` | [AddressHolder](#addressholder) or null | optional |
| `aliases` | list of string | Further addresses that deliver to this mailbox and can send from it |
| `allowed` | [MailboxUses](#mailboxuses) |  |
| `awaiting_password` | boolean | The owner has not chosen a password yet, and nobody knows the present one |
| `came_from` | [CameFrom](#camefrom) or null | optional |
| `checked_at` | date-time or null | optional |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `customer_sending_blocked_at` | date-time or null | None of the customer's mailboxes can send, because several look stolen. Only the platform ends it; optional |
| `display_name` | string or null | optional |
| `domain` | uuid |  |
| `domain_suspended` | boolean | Mail for the whole domain is stopped |
| `handed_over` | [HandedOver](#handedover) or null | optional |
| `id` | uuid |  |
| `import` | uuid or null | optional |
| `inside_only` | boolean | Writes only to people of the company, and gets mail only from them |
| `invitation` | [MailboxInvitation](#mailboxinvitation) or null | optional |
| `kind` | [MailboxKind](#mailboxkind) |  |
| `last_error` | string or null | Why the last step on the mail server failed; it is repeated. Only for the platform; optional |
| `last_sign_in_at` | date-time or null | By any way, to about an hour. Only in the list with `unused_since`, and absent there if nobody has signed in since the mail log began; optional |
| `members` | integer or null | How many people were chosen to open the shared mailbox. Absent for that of a person; optional |
| `missing_since` | date-time or null | Since when the mail server no longer has it. It is not created anew. Only for the platform; optional |
| `moving` | boolean | The domain is closed for up to an hour while it is moved to another server. Nobody can sign in, and all changes except suspending answer 409 |
| `networks_exempt` | boolean | Can be opened from everywhere, whatever networks the company allows |
| `password_lost_at` | date-time or null | Its mail server was restored to a time before the last new password. As the old one may be stolen, nobody can sign in until a new one is set. Mail still arrives; optional |
| `pending` | boolean | The mail server does not have the latest change yet |
| `purge_at` | date-time or null | When a deleted mailbox is destroyed; optional |
| `quota_bytes` | integer |  |
| `recovery` | [MailboxRecovery](#mailboxrecovery) or null | optional |
| `sending_block` | [SendingBlock](#sendingblock) or null | optional |
| `status` | [MailboxStatus](#mailboxstatus) |  |
| `suspension_reason` | [SuspensionReason](#suspensionreason) or null | optional |
| `two_step` | [TwoStepState](#twostepstate) or null | optional |
| `two_step_due_at` | date-time or null | The company asks for it, and until then the owner has time. Absent: nobody asks; optional |
| `two_step_exempt` | boolean | An administrator decided that this one does not need it |
| `two_step_locked` | boolean | That time is over: the password alone opens nothing until the owner has set it up. Mail arrives, and app passwords that were there before go on |
| `used_bytes` | integer or null | At the last check. Absent before the first; optional |
| `security_link` | string or null | Only if you asked for the link, and only in this answer; optional |

### LoginRecord

| Field | Type | Notes |
|---|---|---|
| `country` | string or null | Two letters. Absent if it is not known; optional |
| `created_at` | date-time |  |
| `id` | uuid |  |
| `ip` | string |  |
| `outcome` | string |  |
| `user_agent` | string |  |

### Look

A brand as the portals show it.

| Field | Type | Notes |
|---|---|---|
| `colors` | [BrandColors](#brandcolors) |  |
| `logo_url` | string or null | Path of the logo at the API. It changes with the logo; optional |
| `name` | string |  |

### MailAnswer

What a foreign server said.

| Field | Type | Notes |
|---|---|---|
| `code` | integer or null | optional |
| `text` | string or null | Written by strangers. At most 200 characters; show it only as text; optional |

### MailArrives

`here`, `elsewhere`, `split`

### MailCopies

| Field | Type | Notes |
|---|---|---|
| `incoming` | boolean |  |
| `may_change` | boolean | Only an administrator of the company itself may |
| `outgoing` | boolean |  |
| `since` | date-time or null | optional |
| `state` | [RulesState](#rulesstate) |  |
| `to` | list of [Supervisor](#supervisor) | Empty: nobody gets copies |

### MailDirection

`sent`, `received`, `passed_on`

### MailEncryption

`tls`, `starttls`

### MailFooter

| Field | Type | Notes |
|---|---|---|
| `everywhere` | boolean | Also under mail inside the company. Otherwise only under what leaves it; optional |
| `text` | string | Plain text of 1 to 1,000 characters. Line breaks stay |

### MailImport

| Field | Type | Notes |
|---|---|---|
| `counts` | [MailImportCounts](#mailimportcounts) |  |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `domain` | uuid |  |
| `domain_name` | string |  |
| `ended_at` | date-time or null | optional |
| `ends_at` | date-time or null | It ends then by itself. Known once the MX record was seen. Absent when that time is over and the first round of a large mailbox still goes on; optional |
| `host` | string |  |
| `id` | uuid |  |
| `include_junk` | boolean |  |
| `include_trash` | boolean |  |
| `microsoft_tenant` | uuid or null | ID of the company at Microsoft in `GET /microsoft-tenants`; optional |
| `platform_stopped` | boolean | The platform paused all imports. They go on by themselves |
| `pop3_read` | boolean | Mail that comes by POP3 counts as read |
| `port` | integer |  |
| `protocol` | string | `imap` or `pop3` |
| `provider` | string | As in `GET /import-providers` |
| `recent_mail` | [MailImportRecentMail](#mailimportrecentmail) | Mail of the last days waits for the MX record (`after_switch`) or comes at once (`now`) |
| `started_at` | date-time or null | optional |
| `state` | [MailImportState](#mailimportstate) |  |
| `switched_at` | date-time or null | When our MX record was seen; optional |

### MailImportCounts

Of all mailboxes of an import together.

| Field | Type | Notes |
|---|---|---|
| `checking` | integer |  |
| `copied_bytes` | integer |  |
| `copied_messages` | integer |  |
| `ended` | integer |  |
| `failed_messages` | integer |  |
| `found_bytes` | integer |  |
| `found_messages` | integer |  |
| `held_messages` | integer |  |
| `known_messages` | integer |  |
| `mailboxes` | integer |  |
| `problems` | integer | Those with a `problem`. If they have ended, they are not complete |
| `ready` | integer |  |
| `running` | integer |  |
| `stopped` | integer |  |

### MailImportDetail

| Field | Type | Notes |
|---|---|---|
| `counts` | [MailImportCounts](#mailimportcounts) |  |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `domain` | uuid |  |
| `domain_name` | string |  |
| `ended_at` | date-time or null | optional |
| `ends_at` | date-time or null | It ends then by itself. Known once the MX record was seen. Absent when that time is over and the first round of a large mailbox still goes on; optional |
| `host` | string |  |
| `id` | uuid |  |
| `include_junk` | boolean |  |
| `include_trash` | boolean |  |
| `microsoft_tenant` | uuid or null | ID of the company at Microsoft in `GET /microsoft-tenants`; optional |
| `platform_stopped` | boolean | The platform paused all imports. They go on by themselves |
| `pop3_read` | boolean | Mail that comes by POP3 counts as read |
| `port` | integer |  |
| `protocol` | string | `imap` or `pop3` |
| `provider` | string | As in `GET /import-providers` |
| `recent_mail` | [MailImportRecentMail](#mailimportrecentmail) | Mail of the last days waits for the MX record (`after_switch`) or comes at once (`now`) |
| `started_at` | date-time or null | optional |
| `state` | [MailImportState](#mailimportstate) |  |
| `switched_at` | date-time or null | When our MX record was seen; optional |
| `mailboxes` | list of [MailImportMailbox](#mailimportmailbox) | By address |

### MailImportFailure

A message that did not come along. Without its subject: only its owner should read that.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `bytes` | integer |  |
| `date` | date-time or null | optional |
| `folder` | list of string | Where it is in the old mailbox |
| `id` | uuid |  |
| `kind` | [MailImportFailureKind](#mailimportfailurekind) |  |
| `mailbox` | uuid | ID of the mailbox |

### MailImportFailureKind

`too_big`, `refused`, `unreadable`

### MailImportMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `certificate_names` | list of string | Of `certificate`: the names that the old server showed instead |
| `checked_at` | date-time or null | When the sign-in worked first. Absent: never yet; optional |
| `copied_bytes` | integer |  |
| `copied_messages` | integer |  |
| `ended_at` | date-time or null | optional |
| `failed_messages` | integer |  |
| `fits` | boolean or null | What was found has room in the mailbox. Absent before the check; optional |
| `found_bytes` | integer or null | optional |
| `found_messages` | integer or null | optional |
| `has_password` | boolean | We still have the password. Never true for Microsoft 365, which needs none |
| `held_messages` | integer | Too young: wait for the MX record |
| `id` | uuid |  |
| `known_messages` | integer | Were here already |
| `last_round_at` | date-time or null | optional |
| `mailbox` | uuid |  |
| `password_until` | date-time or null | Then we delete it. One that is entered in the last 7 days before begins a new time; optional |
| `problem` | string or null | What is in the way, in one word; optional |
| `source_user` | string | The name at the old provider |
| `state` | [MailImportMailboxState](#mailimportmailboxstate) |  |
| `unread_folders` | list of list of string | Folders that the last round could not read, as paths. Their mail is missing here |

### MailImportMailboxState

`checking`, `ready`, `running`, `ended`, `stopped`

### MailImportRecentMail

What happens with mail that arrived in the last days.

`after_switch`, `now`

### MailImportStartWith

Which mailboxes a start is for.

`ready`, `all`

### MailImportState

`checking`, `running`, `waiting_for_mx`, `finishing`, `ended`, `stopped`

### MailImportSwitch

The switch of the platform for all imports.

| Field | Type | Notes |
|---|---|---|
| `reason` | string or null | optional |
| `stopped` | boolean |  |
| `stopped_at` | date-time or null | optional |
| `worker_runs` | boolean |  |
| `worker_seen_at` | date-time or null | The last sign of life of the import worker. Without a recent one nothing is imported; optional |

### MailLogGap

A time without reports of the mail server. Mail was delivered, but may be missing here.

| Field | Type | Notes |
|---|---|---|
| `from` | date-time |  |
| `to` | date-time |  |

### MailLogMessage

One message for one recipient.

| Field | Type | Notes |
|---|---|---|
| `answer` | [MailAnswer](#mailanswer) or null | optional |
| `at` | date-time | When the mail server took it |
| `automatic` | boolean | Sent by a forwarding rule of the mailbox |
| `changed_at` | date-time |  |
| `direction` | [MailDirection](#maildirection) |  |
| `from` | string or null | Absent for automatic notices, for example that mail could not be delivered; optional |
| `id` | uuid |  |
| `list` | string or null | Only for `passed_on`: your list or forwarding address; optional |
| `mailbox` | uuid or null | Absent for `passed_on`; optional |
| `next_try` | date-time or null | optional |
| `other_server` | boolean or null | Whether it went to a server of somebody else. Absent before that is known; optional |
| `reason` | `other`, `try_later`, `unreachable`, `no_server`, `no_such_address`, `mailbox_full`, `too_large`, `not_wanted`, `insecure`, `folder`, `duplicate`, `sending_stopped`, `rule_blocked_sender`, `rule_attachment`, `rule_inside_only` or null | optional |
| `size` | integer or null | optional |
| `state` | `waiting`, `delayed`, `sorted`, `delivered`, `junk`, `to_list`, `refused`, `expired`, `cancelled`, `unknown` |  |
| `to` | string | As it was written, also an alias, a list or a forwarding address |

### MailLogMessages

| Field | Type | Notes |
|---|---|---|
| `gaps` | list of [MailLogGap](#mailloggap) | Always show them |
| `kept_days` | integer | For how many days the log is kept; at least 0 |
| `since` | date-time or null | Nothing is known before. Absent if nothing was ever reported; optional |
| `entries` | list of [MailLogMessage](#maillogmessage) |  |

### MailLogPage

| Field | Type | Notes |
|---|---|---|
| `data` | [MailLogMessages](#maillogmessages) |  |
| `page` | [PageInfo](#pageinfo) |  |

### MailMove

| Field | Type | Notes |
|---|---|---|
| `cancel_reason` | string or null | `person`, `not_ready` (the copy was not ready in time), `took_too_long` (closed for more than an hour), `domain_deleted`, or why something in the domain cannot move: see `problem` of the items; optional |
| `clean_at` | date-time or null | When the copy on the old server is deleted. On a cancelled move: the copy on the new server has not been deleted yet; optional |
| `close_at` | date-time | When the mailboxes are closed, as the customer was told |
| `closed_at` | date-time or null | optional |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `dns_by_hand` | boolean | The platform does not write its own DNS entries: right after the domain has opened, a person has to change the address of its permanent name |
| `domain` | uuid |  |
| `domain_name` | string |  |
| `ended_at` | date-time or null | optional |
| `failures` | integer | Failures in a row, and the kind of the latest one |
| `id` | uuid |  |
| `last_error` | string or null | optional |
| `messages_copied` | integer |  |
| `messages_found` | integer | Messages found on the old server, and how many of them are copied |
| `next_run_at` | date-time | When the move worker works on it next |
| `opened_at` | date-time or null | optional |
| `second_domains` | list of string | Names of its second domains, which move with it |
| `short_notice` | boolean | The customer agreed to less than a day of notice |
| `source` | [MailMoveNode](#mailmovenode) |  |
| `status` | [MailMoveStatus](#mailmovestatus) |  |
| `step` | [MailMoveStep](#mailmovestep) or null | optional |
| `target` | [MailMoveNode](#mailmovenode) |  |
| `waits_for_worker` | boolean | There is work, but the move worker does not run. Somebody has to start it |

### MailMoveComparison

The two servers compared, in numbers. They agree if the last three are 0.

| Field | Type | Notes |
|---|---|---|
| `different` | integer | On both, but not the same; at least 0 |
| `extra` | integer | Only on the new server; at least 0 |
| `folders` | integer | at least 0 |
| `messages` | integer | at least 0 |
| `missing` | integer | Only on the old server; at least 0 |
| `others` | integer | Filters, signatures, calendars, contacts, files and the like; at least 0 |

### MailMoveCounts

How many moves there are, for the first page of the portal.

| Field | Type | Notes |
|---|---|---|
| `planned` | integer | Nothing happened yet |
| `running` | integer | Being copied, compared or redirected |
| `waiting_for_worker` | integer | Moves with `waits_for_worker`, whatever their status is |

### MailMoveDetail

| Field | Type | Notes |
|---|---|---|
| `cancel_reason` | string or null | `person`, `not_ready` (the copy was not ready in time), `took_too_long` (closed for more than an hour), `domain_deleted`, or why something in the domain cannot move: see `problem` of the items; optional |
| `clean_at` | date-time or null | When the copy on the old server is deleted. On a cancelled move: the copy on the new server has not been deleted yet; optional |
| `close_at` | date-time | When the mailboxes are closed, as the customer was told |
| `closed_at` | date-time or null | optional |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `dns_by_hand` | boolean | The platform does not write its own DNS entries: right after the domain has opened, a person has to change the address of its permanent name |
| `domain` | uuid |  |
| `domain_name` | string |  |
| `ended_at` | date-time or null | optional |
| `failures` | integer | Failures in a row, and the kind of the latest one |
| `id` | uuid |  |
| `last_error` | string or null | optional |
| `messages_copied` | integer |  |
| `messages_found` | integer | Messages found on the old server, and how many of them are copied |
| `next_run_at` | date-time | When the move worker works on it next |
| `opened_at` | date-time or null | optional |
| `second_domains` | list of string | Names of its second domains, which move with it |
| `short_notice` | boolean | The customer agreed to less than a day of notice |
| `source` | [MailMoveNode](#mailmovenode) |  |
| `status` | [MailMoveStatus](#mailmovestatus) |  |
| `step` | [MailMoveStep](#mailmovestep) or null | optional |
| `target` | [MailMoveNode](#mailmovenode) |  |
| `waits_for_worker` | boolean | There is work, but the move worker does not run. Somebody has to start it |
| `comparison` | [MailMoveComparison](#mailmovecomparison) or null | optional |
| `domains` | list of [MailMoveDomain](#mailmovedomain) | The main domain first |
| `items` | list of [MailMoveItem](#mailmoveitem) | Mailboxes, forwarding addresses and lists of all these domains, by address |

### MailMoveDomain

One of the domains that move together.

| Field | Type | Notes |
|---|---|---|
| `cancel_reason` | string or null | `no_second_domain`, `domain_deleted`, or as for the whole move; optional |
| `clean_at` | date-time or null | optional |
| `failures` | integer |  |
| `id` | uuid |  |
| `last_error` | string or null | optional |
| `main` | boolean | The others are second domains of this one |
| `name` | string |  |
| `status` | [MailMoveStatus](#mailmovestatus) | The same for all until they have opened. After that the old copy of each is deleted by itself. `cancelled` alone: it left the main domain during the copy |

### MailMoveItem

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `compared` | boolean | The comparison after the redirection agreed; nothing is copied any more |
| `comparison` | [MailMoveComparison](#mailmovecomparison) or null | optional |
| `copied_at` | date-time or null | End of the last complete copy; optional |
| `id` | uuid |  |
| `kind` | [MailMoveItemKind](#mailmoveitemkind) |  |
| `messages_copied` | integer |  |
| `messages_found` | integer |  |
| `problem` | string or null | Why this mailbox cannot move: `encrypted_mailbox` (the key cannot be read), `folders_too_deep` (more than 10 levels), `unknown_kind_of_mailbox` or `refused_message` (the new server does not accept one); optional |
| `problem_message` | string or null | Of `refused_message`: its ID on the old server. The owner has to delete it; optional |

### MailMoveItemKind

`mailbox`, `shared_mailbox`, `forwarder`, `list`

### MailMoveNode

A mail server in a move.

| Field | Type | Notes |
|---|---|---|
| `id` | uuid |  |
| `name` | string |  |

### MailMoveStatus

- `planned`: nothing happened yet
- `copying`: copied again and again while people work, until `close_at`
- `closing`: nobody can sign in; the last copy is made and compared
- `redirecting`: the old server passes on what arrives; no way back from here
- `opened`: people work on the new server; the old copy is kept, closed
- `finished`: the old copy is deleted
- `cancelled`: everything is as before

`planned`, `copying`, `closing`, `redirecting`, `opened`, `finished`, `cancelled`

### MailMoveStep

What a move does while it is `redirecting`.

`redirect`, `compare`

### MailName

| Field | Type | Notes |
|---|---|---|
| `changed_at` | date-time |  |
| `checked_at` | date-time or null | optional |
| `domain` | uuid or null | Absent for the list of all mail servers; optional |
| `domain_name` | string or null | optional |
| `error` | string or null | `in_the_way`: another entry at this name has to go first. `refused`: by Cloudflare; optional |
| `failing_since` | date-time or null | Since when DNS cannot be asked; `state` is older than that; optional |
| `found` | list of string | What is there instead |
| `id` | uuid |  |
| `mail_node` | uuid or null | optional |
| `name` | string |  |
| `state` | [RecordState](#recordstate) or null | optional |
| `type` | [MailNameType](#mailnametype) |  |
| `value` | string or null | Absent: the entry is being removed; optional |

### MailNameCounts

Entries of the platform in its own DNS zone.

| Field | Type | Notes |
|---|---|---|
| `problems` | integer | Not right, or not checked yet |

### MailNameType

`A`, `AAAA`, `TXT`

### MailNames

The entries in the DNS zone of the platform.

| Field | Type | Notes |
|---|---|---|
| `automatic` | boolean | The platform writes the entries at Cloudflare. If not, a person has to make exactly those in the list, and change them when a domain moves |
| `compared_at` | date-time or null | When the whole zone was last compared; optional |
| `entries` | list of [MailName](#mailname) |  |
| `last_error` | string or null | Why the last request to Cloudflare failed. It is repeated, and mail is not affected; optional |
| `last_run_at` | date-time or null | When the worker last worked out what must exist. It does so every few seconds; optional |
| `last_success_at` | date-time or null | When Cloudflare last did what we asked for; optional |
| `nodes_without_address` | list of string | Mail servers in use without a public address. Their domains get no permanent name |
| `problems` | integer | How many of them are not right, or not looked up yet |
| `total` | integer | How many entries there are |
| `unknown_entries` | integer | Entries with our comment at Cloudflare that the platform does not know. It leaves them alone |
| `zone` | string or null | Below it every domain has a permanent name. Absent: customers publish the name of the mail server, and domains cannot move; optional |

### MailNamesPage

The state is the same on every page.

| Field | Type | Notes |
|---|---|---|
| `data` | [MailNames](#mailnames) |  |
| `page` | [PageInfo](#pageinfo) |  |

### MailNode

| Field | Type | Notes |
|---|---|---|
| `domains` | integer |  |
| `down_since` | date-time or null | First of the failed checks in a row, only while the state is `down`. At most 30 days back, because older checks are deleted; optional |
| `has_room` | boolean | Whether one more domain fits into the limits |
| `hostname` | string |  |
| `id` | uuid |  |
| `ipv4` | string or null | Public addresses, for our own DNS entries; optional |
| `ipv6` | string or null | optional |
| `last_check` | [MailNodeCheck](#mailnodecheck) or null | optional |
| `mailboxes` | integer | Also deleted ones that still have their mail |
| `max_domains` | integer or null | Limits for taking new domains. Absent: no limit. New mailboxes in domains that are there already are not refused; optional |
| `max_mailboxes` | integer or null | optional |
| `name` | string |  |
| `queue_available` | boolean | Whether the API has a key for the mail queue of this server |
| `region` | string or null | Where it stands, for people; optional |
| `shows_secrets` | boolean or null | `true`: two checks in a row saw the password hash of our own account, so every key that may read accounts reads all hashes. Critical: a move was cut off, and starting the move worker once ends it. Absent: not known, for example because our key lacks the right to look; optional |
| `state` | [MailNodeState](#mailnodestate) |  |
| `status` | [MailNodeStatus](#mailnodestatus) |  |
| `storage_bytes` | integer or null | What its owner promises to it, not measured; optional |
| `used_bytes` | integer | Sum of what its mailboxes used when they were last looked at |

### MailNodeCheck

| Field | Type | Notes |
|---|---|---|
| `checked_at` | date-time |  |
| `error` | [MailNodeFailure](#mailnodefailure) or null | optional |
| `queue_length` | integer or null | Messages waiting for delivery; optional |
| `reachable` | boolean | The server answered and accepted our key. If not, `error` says why and the other fields are absent |
| `response_ms` | integer or null | optional |

### MailNodeCounts

`up`, `down` and `unknown` only count servers that work for customers, so also
`draining` ones.

| Field | Type | Notes |
|---|---|---|
| `down` | integer | at least 0 |
| `maintenance` | integer | Whatever their state is: somebody is working on them; at least 0 |
| `new` | integer | Wait for a person to put them to use; at least 0 |
| `shows_secrets` | integer | Show password hashes, whatever their status is: critical, see `shows_secrets` of `/mail-nodes`; at least 0 |
| `unknown` | integer | Not checked lately; at least 0 |
| `up` | integer | at least 0 |

### MailNodeDrainLeft

| Field | Type | Notes |
|---|---|---|
| `domain` | uuid |  |
| `name` | string |  |
| `reason` | string |  |

### MailNodeDrained

| Field | Type | Notes |
|---|---|---|
| `left` | list of [MailNodeDrainLeft](#mailnodedrainleft) | Domains that cannot move for now |
| `more` | boolean | There are more domains: send the request again |
| `planned` | integer | How many domains this request planned; at least 0 |

### MailNodeFailure

Why a check or a request failed.

`unauthorized`, `forbidden`, `not_found`, `conflict`, `invalid_input`, `in_use`, `busy`, `unavailable`, `protocol`

### MailNodeState

`up`, `down`, `unknown`

### MailNodeStatus

What an administrator uses a mail server for. A removed one is not shown.

`new`, `active`, `maintenance`, `draining`

### MailProtocol

`imap`, `pop3`, `smtp`

### MailQueue

| Field | Type | Notes |
|---|---|---|
| `complete` | boolean | False if the queue was too long to search as a whole. There may then be further matches; the domain in `address` narrows the search |
| `messages` | list of [QueuedMessage](#queuedmessage) |  |
| `total` | integer | Number of all matching messages; at least 0 |

### MailRules

The rules of a company for its mail.

| Field | Type | Notes |
|---|---|---|
| `attachments` | [BlockedAttachments](#blockedattachments) or null | optional |
| `changed_at` | date-time or null | optional |
| `copied` | integer | Mailboxes whose mail is copied to somebody |
| `footer` | [MailFooter](#mailfooter) or null | optional |
| `inside_only` | integer | Mailboxes that write only to the inside, and get mail only from there |
| `may_change` | boolean | Only the company itself sets rules. Whoever is above it can switch parts off |
| `names` | [ProtectedNames](#protectednames) or null | optional |
| `senders` | [RuleSenders](#rulesenders) | How many there are. Everything else about them is at `/mail-rules/senders` |
| `spam` | [SpamStrictness](#spamstrictness) |  |
| `state` | [RulesState](#rulesstate) |  |
| `suggested_attachments` | list of string | Endings that are worth blocking |

### MailServer

One entry in the settings of a mail program.

| Field | Type | Notes |
|---|---|---|
| `encryption` | [MailEncryption](#mailencryption) |  |
| `host` | string |  |
| `port` | integer | at least 0 |
| `protocol` | [MailProtocol](#mailprotocol) |  |

### Mailbox

| Field | Type | Notes |
|---|---|---|
| `absence` | [AbsenceSummary](#absencesummary) or null | optional |
| `access` | [MailboxAccess](#mailboxaccess) |  |
| `address` | string | If `address_released`, what it was |
| `address_released` | boolean | The address and all aliases belong to nobody or to somebody else now |
| `address_releasing` | boolean | They are being given away, and nobody else can have them yet. That usually takes 15 to 30 minutes, and some hours while mail for one of them still waits: it goes back to its senders first |
| `address_taken` | boolean | If `address_released`: nobody new can have the address, because a mailbox, a list or a forwarding address has it, or it is just being freed again |
| `address_with` | [AddressHolder](#addressholder) or null | optional |
| `aliases` | list of string | Further addresses that deliver to this mailbox and can send from it |
| `allowed` | [MailboxUses](#mailboxuses) |  |
| `awaiting_password` | boolean | The owner has not chosen a password yet, and nobody knows the present one |
| `came_from` | [CameFrom](#camefrom) or null | optional |
| `checked_at` | date-time or null | optional |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `customer_sending_blocked_at` | date-time or null | None of the customer's mailboxes can send, because several look stolen. Only the platform ends it; optional |
| `display_name` | string or null | optional |
| `domain` | uuid |  |
| `domain_suspended` | boolean | Mail for the whole domain is stopped |
| `handed_over` | [HandedOver](#handedover) or null | optional |
| `id` | uuid |  |
| `import` | uuid or null | optional |
| `inside_only` | boolean | Writes only to people of the company, and gets mail only from them |
| `invitation` | [MailboxInvitation](#mailboxinvitation) or null | optional |
| `kind` | [MailboxKind](#mailboxkind) |  |
| `last_error` | string or null | Why the last step on the mail server failed; it is repeated. Only for the platform; optional |
| `last_sign_in_at` | date-time or null | By any way, to about an hour. Only in the list with `unused_since`, and absent there if nobody has signed in since the mail log began; optional |
| `members` | integer or null | How many people were chosen to open the shared mailbox. Absent for that of a person; optional |
| `missing_since` | date-time or null | Since when the mail server no longer has it. It is not created anew. Only for the platform; optional |
| `moving` | boolean | The domain is closed for up to an hour while it is moved to another server. Nobody can sign in, and all changes except suspending answer 409 |
| `networks_exempt` | boolean | Can be opened from everywhere, whatever networks the company allows |
| `password_lost_at` | date-time or null | Its mail server was restored to a time before the last new password. As the old one may be stolen, nobody can sign in until a new one is set. Mail still arrives; optional |
| `pending` | boolean | The mail server does not have the latest change yet |
| `purge_at` | date-time or null | When a deleted mailbox is destroyed; optional |
| `quota_bytes` | integer |  |
| `recovery` | [MailboxRecovery](#mailboxrecovery) or null | optional |
| `sending_block` | [SendingBlock](#sendingblock) or null | optional |
| `status` | [MailboxStatus](#mailboxstatus) |  |
| `suspension_reason` | [SuspensionReason](#suspensionreason) or null | optional |
| `two_step` | [TwoStepState](#twostepstate) or null | optional |
| `two_step_due_at` | date-time or null | The company asks for it, and until then the owner has time. Absent: nobody asks; optional |
| `two_step_exempt` | boolean | An administrator decided that this one does not need it |
| `two_step_locked` | boolean | That time is over: the password alone opens nothing until the owner has set it up. Mail arrives, and app passwords that were there before go on |
| `used_bytes` | integer or null | At the last check. Absent before the first; optional |

### MailboxAccess

What a mailbox may do, from its own suspension, the state of its customer and
the DNS records of its domain. A suspended domain stops everything besides.

`full`, `no_sending`, `blocked`, `refused`

### MailboxCode

| Field | Type | Notes |
|---|---|---|
| `address` | string | Of the mailbox |
| `code` | string | Eight digits. Spaces and dashes do not matter |

### MailboxCounts

Each mailbox counts once.

| Field | Type | Notes |
|---|---|---|
| `active` | integer |  |
| `deleting` | integer | Deleted by a user, and still restorable for some days |
| `provisioning` | integer |  |
| `suspended` | integer |  |

### MailboxHit

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `id` | uuid |  |

### MailboxInvitation

Of a mailbox whose owner is to choose the password.

| Field | Type | Notes |
|---|---|---|
| `expired` | boolean |  |
| `expires_at` | date-time |  |
| `sent_to` | string or null | Absent if the link was shown to an administrator and not sent; optional |

### MailboxKind

`person`, `shared`

### MailboxLastSignIn

| Field | Type | Notes |
|---|---|---|
| `at` | date-time | Exact to about five minutes, and to about an hour for the webmail |
| `way` | `webmail`, `imap`, `pop3`, `sending`, `other` |  |

### MailboxRecovery

| Field | Type | Notes |
|---|---|---|
| `email_hint` | string | Its first letter and domain |
| `usable_from` | date-time | In the future after a change, so that the owner can undo one that somebody else made |

### MailboxRecoveryCodes

| Field | Type | Notes |
|---|---|---|
| `recovery_codes` | list of string | Each opens the page once if the phone is gone. Shown only now |
| `state` | [MailboxSecurity](#mailboxsecurity) |  |

### MailboxRow

| Field | Type | Notes |
|---|---|---|
| `address` | string or null | `null` if there is no such mailbox in your scope, or it was not tried; optional |
| `error` | [MailboxRowError](#mailboxrowerror) or null | optional |
| `mailbox` | uuid |  |
| `ok` | boolean |  |

### MailboxRowError

| Field | Type | Notes |
|---|---|---|
| `code` | [ErrorCode](#errorcode) |  |
| `message` | string | For people |

### MailboxSecurity

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `app_passwords` | list of [AppPassword](#apppassword) |  |
| `app_passwords_allowed` | boolean | `false`: two-step sign-in has to be set up first |
| `asked` | boolean | The company asks for two-step sign-in |
| `copied_to` | list of [CopiedTo](#copiedto) | Who gets copies of what arrives here and is sent, set up by the company. To be shown always, if it is not empty |
| `display_name` | string or null | optional |
| `due_at` | date-time or null | optional |
| `ends_at` | date-time |  |
| `locked` | boolean | That time is over: the password alone opens nothing until it is set up |
| `mail_server` | string or null | What a mail program needs as the name of the server, with an app password; optional |
| `may_use` | [MayUse](#mayuse) |  |
| `networks_limited` | boolean | The mailbox can be opened only from the networks of the company |
| `pending` | boolean | The mail server does not have the last change yet |
| `phones` | [PhoneSettings](#phonesettings) | What a phone needs, with an app password of its own |
| `product` | string | The name of the brand |
| `proof` | [ProofNeeded](#proofneeded) |  |
| `recovering` | boolean | Came with a recovery code: a new set-up and a new password are all that is possible |
| `recovery_codes_left` | integer |  |
| `recovery_hint` | string or null | Of the private address that works now; optional |
| `two_step` | boolean |  |
| `webmail_url` | string |  |

### MailboxSignIn

| Field | Type | Notes |
|---|---|---|
| `address` | string or null | Absent if it is not known, and for further ones after the first of a day; optional |
| `app_password` | string or null | The ID of the app password that was used; optional |
| `count` | integer |  |
| `country` | string or null | Two letters. Absent if it is not known; optional |
| `day` | date |  |
| `first_at` | date-time |  |
| `last_at` | date-time |  |
| `result` | `ok`, `wrong_password`, `code_missing`, `suspended`, `wrong_network` |  |
| `way` | `webmail`, `imap`, `pop3`, `sending`, `other` |  |

### MailboxSignInRules

What a company asks of the owners of its mailboxes, and how far they are.

| Field | Type | Notes |
|---|---|---|
| `exempt` | integer |  |
| `locked` | integer | The time is over, and the mailbox waits for its owner |
| `missing` | integer |  |
| `networks` | list of string | The only networks from which the mailboxes can be opened. Empty: from everywhere |
| `networks_exempt` | integer |  |
| `people` | integer | Mailboxes of people: the sum of the next four |
| `set_up` | integer |  |
| `two_step_days` | integer or null | Days that each owner has to set up two-step sign-in. Absent: it is not asked for; optional |

### MailboxSignIns

| Field | Type | Notes |
|---|---|---|
| `gaps` | list of [MailLogGap](#mailloggap) | Always show them |
| `kept_days` | integer | For how many days the log is kept; at least 0 |
| `since` | date-time or null | Nothing is known before. Absent if nothing was ever reported; optional |
| `countries` | list of [SeenCountry](#seencountry) | From which countries somebody has signed in, the last one first. Kept for a year after that, longer than the log |
| `country_source` | [CountrySource](#countrysource) or null | optional |
| `last` | list of [MailboxLastSignIn](#mailboxlastsignin) | One for each way. Kept longer than the log |
| `sign_ins` | list of [MailboxSignIn](#mailboxsignin) | Newest first, at most 500 |

### MailboxStatus

`provisioning`, `active`, `suspended`, `deleting`, `purging`

### MailboxUses

What the mailbox may be used for, as whoever manages it has chosen. `access`
applies as well: whatever one of the two forbids is forbidden.

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean | Phones that synchronize by ActiveSync. Works only while the platform offers it and the company allows it as well |
| `dav` | boolean | Calendar and contacts for phones and other programs. Webmail does not need it |
| `imap` | boolean | Reading with mail programs. Webmail does not need it |
| `manage_sieve` | boolean | Editing filters from mail programs. Webmail does not need it |
| `pop3` | boolean | Downloading with mail programs, which usually deletes the mail here |
| `sending` | boolean | From mail programs and from webmail |

### MailingList

An address without a mailbox. Mail to it goes to all members.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `customer_sending_blocked_at` | date-time or null | It passes nothing on, because several mailboxes of the customer look stolen. Only the platform ends it; optional |
| `destinations` | list of string | Members elsewhere |
| `domain` | uuid |  |
| `everyone` | boolean | All people of the domain are members, also those who come later |
| `id` | uuid |  |
| `internal_only` | boolean | Only people of the customer can write to it. The mail server checks that they are signed in |
| `last_error` | string or null | Why the last step on the mail server failed; it is repeated. Only for the platform; optional |
| `left_out` | list of string | Destinations that get nothing, because the mail server does not pass mail on to them |
| `members` | integer | Those who were chosen, or with `everyone` all who can get mail now |
| `moving` | boolean | Its domain is closed for up to an hour while it is moved to another server. All changes answer 409 |
| `pending` | boolean | The mail server does not have the latest change yet |
| `status` | [ForwarderStatus](#forwarderstatus) |  |

### MailingListMembers

| Field | Type | Notes |
|---|---|---|
| `everyone` | boolean |  |
| `members` | list of [GroupMember](#groupmember) | By address. With `everyone`, those who can get mail now, at most `most` of them |
| `most` | integer | So many can be chosen; at least 0 |

### ManyMailboxes

| Field | Type | Notes |
|---|---|---|
| `action` | [ManyMailboxesAction](#manymailboxesaction) |  |
| `change` | [ChangeOfManyMailboxes](#changeofmanymailboxes) or null | optional |
| `mailboxes` | list of uuid | 1 to 100, each once |
| `reason` | [SuspensionReason](#suspensionreason) or null | optional |

### ManyMailboxesAction

`suspend`, `restore`, `delete`, `change`, `remind`

### ManyMailboxesDone

| Field | Type | Notes |
|---|---|---|
| `results` | list of [MailboxRow](#mailboxrow) | One for each mailbox, in the order of the request |

### MayUse

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean | All three switches: of the platform, the company and the mailbox |
| `dav` | boolean |  |
| `imap` | boolean |  |
| `pop3` | boolean |  |
| `sending` | boolean |  |

### Me

| Field | Type | Notes |
|---|---|---|
| `api_keys` | integer | How many of your API keys work. They all end when your password changes |
| `billing_elsewhere` | boolean | Another portal sells and bills: there are no orders, prices, wallets or renewals here |
| `direct` | boolean or null | Whether the tenant buys from the platform and not from a reseller. Absent for the platform; optional |
| `display_name` | string |  |
| `email` | string |  |
| `id` | uuid |  |
| `mfa_enabled` | boolean |  |
| `mfa_required` | boolean | Whether the role, a personal permission or the company requires two-step sign-in |
| `permissions` | list of [Permission](#permission) |  |
| `role` | [Role](#role) |  |
| `selling_portal_url` | string or null | Where you buy then, if the operator said so. Absent for whoever buys from a reseller; optional |
| `stage` | [SignInStage](#signinstage) |  |
| `tenant` | [TenantRef](#tenantref) |  |
| `tenant_name` | string or null | Absent for the platform; optional |
| `two_step_required_from` | date-time or null | The company will require two-step sign-in from this time on. Absent before it asks and after the time has come; optional |

### Membership

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `id` | uuid |  |

### Memberships

What stops working for others when the mailbox goes.

| Field | Type | Notes |
|---|---|---|
| `catch_all` | string or null | Name of the domain whose mail to unknown names it gets; optional |
| `lists` | list of [Membership](#membership) | Lists for which it was chosen. Those for everyone are not here |
| `shared` | list of [Membership](#membership) | Shared mailboxes that it can open |

### MfaConfirmed

| Field | Type | Notes |
|---|---|---|
| `recovery_codes` | list of string | Shown once. Each works one time |
| `sign_in` | [SignIn](#signin) or null | optional |

### MfaSetup

| Field | Type | Notes |
|---|---|---|
| `otpauth_url` | string | Content of the QR code |
| `secret` | string | For typing into the app by hand |

### MicrosoftCommands

| Field | Type | Notes |
|---|---|---|
| `commands` | string |  |
| `note` | string or null | optional |

### MicrosoftConsentLink

| Field | Type | Notes |
|---|---|---|
| `expires_at` | date-time |  |
| `url` | string | An administrator of the company signs in there. Works once |

### MicrosoftTenant

A company whose administrator accepted the app of the platform at Microsoft.

| Field | Type | Notes |
|---|---|---|
| `consented_at` | date-time |  |
| `customer` | uuid |  |
| `id` | uuid |  |
| `tenant` | uuid | Its number at Microsoft |

### MoveCustomer

| Field | Type | Notes |
|---|---|---|
| `reseller` | uuid or null | New reseller, or `null` for the platform. Must be present, so that a forgotten field does not move anything |

### MyBrand

For somebody who is signed in.

| Field | Type | Notes |
|---|---|---|
| `colors` | [BrandColors](#brandcolors) |  |
| `logo_url` | string or null | Path of the logo at the API. It changes with the logo; optional |
| `name` | string |  |
| `portal_url` | string | The portal where this account belongs |
| `webmail_url` | string | Webmail under this brand |

### NameAddress

| Field | Type | Notes |
|---|---|---|
| `email` | string | At another provider: none of a domain on this platform |
| `token` | string | From the link that came into the mailbox |

### NamedPlan

| Field | Type | Notes |
|---|---|---|
| `id` | uuid |  |
| `name` | string |  |

### NetworksPreview

| Field | Type | Notes |
|---|---|---|
| `country_source` | [CountrySource](#countrysource) or null | optional |
| `covers_you` | boolean |  |
| `days` | integer | So many days the mail log was looked at: 30, or fewer if it is not kept for so long; at least 0 |
| `mailboxes_limited` | integer | Mailboxes that the list would hold for |
| `mailboxes_outside` | integer | How many of them were opened from outside the list in these days, or were to be opened with the right password |
| `networks` | list of string | As they would be stored |
| `sign_ins` | list of [OutsideSignIn](#outsidesignin) or null | Newest first, at most 200: one for each mailbox, way and network. Absent without the right to see the mail log; optional |
| `total` | integer or null | How many there are. Absent as well; optional |
| `your_address` | string | From where you are asking |

### NewMailMove

| Field | Type | Notes |
|---|---|---|
| `close_at` | date-time | RFC 3339. From then on nobody can use the mailboxes for up to an hour. At least 24 hours from now |
| `domain` | uuid |  |
| `mail_node` | uuid | Where it goes |
| `short_notice` | boolean | The customer agreed to less than 24 hours of notice; optional |

### NewMailboxAddress

| Field | Type | Notes |
|---|---|---|
| `address` | string | In the domain of the mailbox |

### NewMailboxPassword

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `keep_recovery` | boolean | The private address for a forgotten password goes on helping, if it is older than 30 days. Without it the address is removed: whoever had the mailbox until now could get a code there and be in again; optional |
| `password` | password |  |
| `remove_two_step` | boolean | Also turns off the two-step sign-in of the mailbox, for someone who has lost the phone. Without it, signing in still needs the code; optional |

### NewOwnPassword

| Field | Type | Notes |
|---|---|---|
| `code` | string or null | From the app of the owner, with two-step sign-in; optional |
| `new_password` | password |  |
| `password` | password | The present one |

### NewPassword

| Field | Type | Notes |
|---|---|---|
| `password` | password |  |
| `token` | string | From the link in the email |

### NewSecurityLink

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `email` | string or null | An address that the owner can read already, not one of this mailbox; optional |
| `link` | boolean | `true`: the answer has the link, once, and you pass it on; optional |

### NextPeriod

| Field | Type | Notes |
|---|---|---|
| `extra_mailboxes` | integer |  |
| `interval` | [Interval](#interval) |  |
| `plan` | uuid |  |
| `plan_name` | string |  |

### Offer

What your own seller asks from you, without tax.

| Field | Type | Notes |
|---|---|---|
| `base_minor` | integer |  |
| `extra_mailbox_minor` | integer or null | For each mailbox beyond the included ones. Absent if there are none for sale; optional |
| `interval` | [Interval](#interval) |  |

### OldMailProblem

`encrypted`, `full`, `shared_deleted`, `messages_refused`, `other`

### OldMailProtocol

`imap` or `pop3`.

`imap`, `pop3`

### OldMailServer

| Field | Type | Notes |
|---|---|---|
| `host` | string |  |
| `port` | integer | 993 or 143 for IMAP, 995 or 110 for POP3. The connection is always encrypted; at least 0 |
| `protocol` | [OldMailProtocol](#oldmailprotocol) |  |

### OldMailSignIn

What people need at the old provider.

`password`, `app_password`, `microsoft`

### OldMailState

`none`, `waiting`, `copying`, `done`, `failed`

### OldMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string | Where the mail goes: a mailbox that is here already |
| `password` | password or null | Kept encrypted, and only until the import ends. Leave it out for Microsoft 365; optional |
| `source_user` | string or null | The name at the old provider. Absent: the address; optional |

### OldMailboxes

Either `mailboxes` or `csv`, at most 200 at once.

| Field | Type | Notes |
|---|---|---|
| `csv` | string or null | The first row names the columns: `address`, `password` and, if needed, `user`; optional |
| `mailboxes` | list of [OldMailbox](#oldmailbox) or null | optional |

### OnlyConfirm

The body of a route that had none before. Other keys are ignored, as the whole body was.

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |

### OpenMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string or null | Of the mailbox. Not with `token`; optional |
| `code` | string or null | From the app of the owner; optional |
| `password` | password |  |
| `recovery_code` | string or null | Instead of the code, once each. Then only a new set-up is possible; optional |
| `token` | string or null | From a link, behind `#token=`. It is used up; optional |

### OpenPayment

Something to pay online.

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer |  |
| `expires_at` | date-time |  |
| `id` | uuid |  |
| `url` | string or null | Absent for a few seconds, until the payment provider has answered; optional |

### OpenSupport

| Field | Type | Notes |
|---|---|---|
| `customer_id` | uuid |  |
| `reason` | string | 10 to 500 characters. The customer and its resellers can read it |

### Order

| Field | Type | Notes |
|---|---|---|
| `extra_mailboxes` | integer | Beyond the ones that the plan includes; optional |
| `interval` | [Interval](#interval) |  |
| `plan` | uuid |  |
| `amount_minor` | integer | As the preview showed it. The order is refused if it has changed |
| `customer` | uuid or null | Your own customer if absent; optional |

### OutsideSignIn

Somebody who signed in from outside the list, or tried to with the right password.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `also_at` | string or null | From where in the list the same mailbox was opened, if that was with the other kind of address. Most often both are the same office, which has one for IPv4 and one for IPv6; optional |
| `country` | string or null | Two letters. Absent if it is not known; optional |
| `last_address` | string |  |
| `last_at` | date-time |  |
| `mailbox` | uuid |  |
| `network` | string | The network around the address: mobile phones change the rest all the time |
| `refused` | boolean | The last time the networks that are allowed now refused it already |
| `way` | `webmail`, `imap`, `pop3`, `sending`, `other` |  |

### OwnPlan

A plan without a price or an end here: another portal sold it, or the reseller gave it out of
its total.

| Field | Type | Notes |
|---|---|---|
| `blocked` | boolean | Not paid: nobody can send, and nothing can be added. Mail still arrives |
| `from` | string | `platform` or `reseller` |
| `plan_name` | string |  |

### OwnSessions

| Field | Type | Notes |
|---|---|---|
| `country_source` | [CountrySource](#countrysource) or null | optional |
| `data` | list of [SessionInfo](#sessioninfo) |  |

### OwnSignIns

| Field | Type | Notes |
|---|---|---|
| `country_source` | [CountrySource](#countrysource) or null | optional |
| `data` | list of [LoginRecord](#loginrecord) |  |
| `page` | [PageInfo](#pageinfo) |  |

### OwnSubscription

| Field | Type | Notes |
|---|---|---|
| `cancel_at_period_end` | boolean | It ends then instead of being renewed |
| `id` | uuid |  |
| `period_end` | date or null | The first day after the paid period, on which it is renewed or ends. Absent before the first payment; optional |
| `plan_name` | string |  |
| `status` | [SubscriptionState](#subscriptionstate) |  |

### OwnTenant

| Field | Type | Notes |
|---|---|---|
| `billing_blocked` | boolean or null | Only for customers: mail is blocked because something is unpaid; optional |
| `billing_state` | [BillingState](#billingstate) or null | optional |
| `contact_email` | string or null | optional |
| `contact_phone` | string or null | optional |
| `direct` | boolean | Buys from the platform and not from a reseller |
| `id` | uuid |  |
| `kind` | [TenantKind](#tenantkind) | `master`, `reseller` or `customer` |
| `name` | string |  |

### OwnerProof

| Field | Type | Notes |
|---|---|---|
| `code` | string or null | From the present app of the owner, with two-step sign-in; optional |
| `password` | password | The present one, once more |

### PageInfo

| Field | Type | Notes |
|---|---|---|
| `next_cursor` | uuid or null | Pass as `cursor` to get the next page. Absent on the last one; optional |

### Party

Name, address and tax number of a seller or a buyer.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `gstin` | string or null | Only of those who are registered for GST; optional |
| `legal_name` | string |  |
| `state_code` | string | GST code of the state, for example `27`. Decides which tax applies |

### PasswordAndCode

| Field | Type | Notes |
|---|---|---|
| `code` | string |  |
| `password` | password |  |

### PasswordChanged

| Field | Type | Notes |
|---|---|---|
| `access_token` | string | Send as `Authorization: Bearer ...`. Keep it in memory only |
| `expires_in` | integer | Seconds; at least 0 |
| `stage` | [SignInStage](#signinstage) |  |
| `api_keys_ended` | integer | Programs that used them need new ones; at least 0 |

### PasswordHelp

| Field | Type | Notes |
|---|---|---|
| `enabled` | boolean | Owners of mailboxes can replace a forgotten password with a code to their private address |

### PasswordLink

What the page behind a link shows.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `expires_at` | date-time |  |
| `product` | string | The name of the brand |
| `purpose` | string | `invite` or `reset` |
| `sent_to_hint` | string or null | The address that got the invitation, if it can help with a forgotten password later; optional |
| `webmail_url` | string |  |

### PasswordReset

| Field | Type | Notes |
|---|---|---|
| `api_keys_ended` | integer | Programs that used them need new ones; at least 0 |

### Payment

Money that arrived online.

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer | In paise, or the smallest unit of `currency` |
| `created_at` | date-time |  |
| `currency` | string |  |
| `customer` | uuid or null | optional |
| `description` | string or null | optional |
| `id` | uuid |  |
| `outcome` | [PaymentOutcome](#paymentoutcome) |  |
| `payer_name` | string or null | optional |
| `provider_payment_id` | string | At Razorpay, to ask about it there |
| `purpose` | [PaymentPurpose](#paymentpurpose) or null | optional |
| `refunds` | list of [Refund](#refund) | Newest first |
| `request` | uuid or null | optional |
| `reseller` | uuid or null | Whoever paid: a reseller or a customer. Neither if that is not known; optional |

### PaymentOutcome

`applied`, `unapplied`, `unmatched`

### PaymentPurpose

`top_up`, `start`, `renewal`, `change`

### PaymentRequest

An amount that can be paid online.

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer | In paise, with tax |
| `created_at` | date-time |  |
| `currency` | string |  |
| `customer` | uuid or null | optional |
| `description` | string |  |
| `expires_at` | date-time |  |
| `id` | uuid |  |
| `paid_at` | date-time or null | optional |
| `payer_name` | string or null | optional |
| `purpose` | [PaymentPurpose](#paymentpurpose) |  |
| `reseller` | uuid or null | optional |
| `status` | [PaymentRequestStatus](#paymentrequeststatus) |  |
| `subscription` | uuid or null | optional |
| `url` | string or null | Page of the payment provider, while the request is `open`; optional |

### PaymentRequestStatus

`creating`, `open`, `paid`, `cancelling`, `cancelled`, `expired`, `failed`

### PaymentsReceived

What arrived online in this month, as in India, and was used for what it was
meant for. Refunds are not taken off.

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer |  |
| `count` | integer |  |

### Permission

`users:read`, `users:manage`, `users:support`, `audit:read`, `resellers:read`, `resellers:manage`, `customers:read`, `customers:manage`, `domains:read`, `domains:manage`, `mailboxes:read`, `mailboxes:manage`, `mail-nodes:read`, `mail-nodes:manage`, `mail-queue:manage`, `monitoring:read`, `billing:read`, `billing:manage`, `plans:manage`, `wallets:manage`, `api-keys:manage`, `branding:manage`, `abuse:read`, `abuse:manage`, `support:access`, `backups:read`, `mail-log:read`, `plans:assign`

### Phone

One that has signed in to a mailbox by ActiveSync.

| Field | Type | Notes |
|---|---|---|
| `device_id` | string | The beginning and the end of the number that it shows in its settings |
| `first_seen_at` | date-time or null | optional |
| `id` | string | To remove this one |
| `last_seen_at` | date-time or null | optional |
| `name` | string | What it says about itself, for example `iPhone`. May be empty |
| `removing` | boolean | About to go |

### PhoneActiveSync

| Field | Type | Notes |
|---|---|---|
| `domain` | string | Always empty. Many phones have a field for it |
| `server` | string |  |
| `username` | string |  |

### PhoneDav

For CalDAV or CardDAV.

| Field | Type | Notes |
|---|---|---|
| `server` | string | For programs that ask for the name of a server |
| `url` | string | For programs that ask for an address |
| `username` | string |  |

### PhoneMail

| Field | Type | Notes |
|---|---|---|
| `imap` | [PhoneMailServer](#phonemailserver) or null | optional |
| `smtp` | [PhoneMailServer](#phonemailserver) or null | optional |

### PhoneMailServer

| Field | Type | Notes |
|---|---|---|
| `port` | integer | Encrypted from the first byte (SSL/TLS); at least 0 |
| `server` | string |  |

### PhoneProfile

| Field | Type | Notes |
|---|---|---|
| `expires_at` | date-time |  |
| `url` | string | Show it as a QR code. It works for ten minutes; a new one ends the one before |

### PhoneRules

Whether the phones of a company may use ActiveSync.

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean | The switch of the company |
| `allowed` | integer | Those whose own switch is on |
| `offered` | boolean | That of the platform, which only its operator turns on. Without it nothing below works |
| `people` | integer | Mailboxes of people |
| `server` | string or null | What people enter on the phone. Absent while it is not offered; optional |

### PhoneSettings

What a phone needs. What is absent is switched off.

| Field | Type | Notes |
|---|---|---|
| `active_sync` | [PhoneActiveSync](#phoneactivesync) or null | optional |
| `calendars` | [PhoneDav](#phonedav) or null | optional |
| `contacts` | [PhoneDav](#phonedav) or null | optional |
| `mail` | [PhoneMail](#phonemail) |  |
| `username` | string |  |

### Phones

| Field | Type | Notes |
|---|---|---|
| `active_sync` | boolean | Whether phones can sign in to this mailbox now: all three switches are on |
| `checked_at` | date-time or null | When the mail server had these. Absent before the first check; optional |
| `checking` | boolean | A newer check is on its way. Ask again in a few seconds |
| `items` | list of [Phone](#phone) |  |

### Plan

| Field | Type | Notes |
|---|---|---|
| `aliases` | integer | Per mailbox |
| `api_access` | boolean |  |
| `domains` | integer |  |
| `forwarders` | integer | Forwarding addresses per domain |
| `mailboxes` | integer |  |
| `shared_mailboxes` | integer | Shared mailboxes that come with it. Each further one counts as a mailbox; optional |
| `storage_bytes` | integer | Per mailbox |
| `created_at` | date-time |  |
| `description` | string or null | Absent if your seller gave the plan another name; optional |
| `id` | uuid |  |
| `name` | string | As your seller calls it |
| `offers` | list of [Offer](#offer) | Empty for the platform. A seller's own prices are under `/prices` |
| `status` | [PlanStatus](#planstatus) |  |

### PlanPrice

What you ask from your buyers, without tax.

| Field | Type | Notes |
|---|---|---|
| `base_minor` | integer |  |
| `buyer_name` | string or null | Of that reseller or customer; optional |
| `created_at` | date-time |  |
| `customer` | uuid or null | Only for this customer. Without either, the price is for everybody directly below you who has none of its own; optional |
| `extra_mailbox_minor` | integer or null | optional |
| `id` | uuid |  |
| `interval` | [Interval](#interval) |  |
| `plan` | uuid |  |
| `plan_display_name` | string | The name that your buyers see: your own, or the one you know it by |
| `plan_name` | string or null | Your own name for the plan, if you gave it one; optional |
| `reseller` | uuid or null | Only for this reseller; optional |

### PlanStatus

`active`, `retired`

### PlanToGive

| Field | Type | Notes |
|---|---|---|
| `extra_mailboxes` | integer | Beyond those of the plan, 0 to 10000. None if absent; optional |
| `plan` | uuid |  |
| `storage_bytes` | integer or null | What all mailboxes may hold together. Absent: only each mailbox has a limit, that of the plan; optional |

### PortalRules

| Field | Type | Notes |
|---|---|---|
| `covers_you` | boolean | Whether your address is in one of the networks, or there are none |
| `networks` | list of string | People and API keys of the company work only from these. Empty: from everywhere |
| `people` | integer | How many people of the company can sign in |
| `two_step` | [TwoStep](#twostep) |  |
| `without_two_step` | integer | So many of them have not set up two-step sign-in |
| `your_address` | string | Where you are now |

### PreviewNetworks

| Field | Type | Notes |
|---|---|---|
| `networks` | list of string | At most 20 addresses or networks. Empty: from everywhere |

### PreviewOrder

| Field | Type | Notes |
|---|---|---|
| `extra_mailboxes` | integer | Beyond the ones that the plan includes; optional |
| `interval` | [Interval](#interval) |  |
| `plan` | uuid |  |
| `customer` | uuid or null | Your own customer if absent; optional |

### ProofNeeded

What the owner has to show besides the password before two-step sign-in is set up.

`none`, `code`, `private`, `mailbox`, `administrator`

### ProtectedName

| Field | Type | Notes |
|---|---|---|
| `allowed` | list of string | 1 to 5 complete addresses that may use it, also private ones |
| `name` | string | Of a person, at least two words |

### ProtectedNames

| Field | Type | Notes |
|---|---|---|
| `action` | [FalseNameAction](#falsenameaction) |  |
| `people` | list of [ProtectedName](#protectedname) | 1 to 20 |

### PublicBrand

For a page that nobody is signed in to.

| Field | Type | Notes |
|---|---|---|
| `colors` | [BrandColors](#brandcolors) |  |
| `logo_url` | string or null | Path of the logo at the API. It changes with the logo; optional |
| `name` | string |  |
| `is_brand` | boolean | Whether the host belongs to a brand. If not, this is the platform's look |
| `portal_url` | string or null | Where the portal of this brand is now. Go there if it is another address. `null` if the host is unknown; optional |

### QueuedMessage

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `id` | string |  |
| `next_attempt_at` | date-time or null | optional |
| `recipients` | list of [QueuedRecipient](#queuedrecipient) |  |
| `sender` | string | `<>` for bounces and other automatic messages |
| `size` | integer | Bytes; at least 0 |

### QueuedRecipient

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `attempts` | integer | at least 0 |
| `last_error` | string or null | Answer of the other server, or the reason why none was reached; optional |
| `status` | [DeliveryStatus](#deliverystatus) |  |

### Quote

What an order or a change costs you: a reseller what its own seller takes, a
direct customer the whole price, and the platform what it gets.

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer | To be paid now, with tax. Repeat it when you order |
| `cgst_minor` | integer |  |
| `effect` | [Effect](#effect) |  |
| `igst_minor` | integer |  |
| `net_minor` | integer |  |
| `owed_days` | integer | Contained in the amount: days that were used after the last period |
| `period_end` | date |  |
| `period_start` | date | What is paid now covers these days; the last is not included |
| `renewal_minor` | integer or null | Of a whole period at the prices of today, with tax. Absent if it could not be renewed; optional |
| `sgst_minor` | integer |  |
| `tax_rate_bp` | integer |  |
| `too_much` | string or null | Why this is not possible as long as the customer uses so much; optional |

### Receiver

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `events` | list of string |  |
| `former_secret_until` | date-time or null | Until then messages are signed with the former secret as well; optional |
| `given_up` | integer | Nobody took them for three days. Of the last 30 days |
| `last_delivered_at` | date-time or null | optional |
| `last_problem` | [LastProblem](#lastproblem) or null | optional |
| `url` | string |  |
| `waiting` | integer |  |

### RecommendedRecord

| Field | Type | Notes |
|---|---|---|
| `checked_at` | date-time or null | optional |
| `found` | list of string | What is published instead |
| `name` | string |  |
| `state` | [RecordState](#recordstate) or null | optional |
| `type` | [RecordType](#recordtype) |  |
| `value` | string | Priority, weight, port and server |

### RecordPurpose

Why a customer has to publish a record.

`ownership`, `mx`, `spf`, `dkim`, `dmarc`

### RecordState

`missing`, `incorrect`, `propagating`, `verified`, `provider_failure`

### RecordType

`TXT`, `MX`, `SRV`

### RecoveryCodes

| Field | Type | Notes |
|---|---|---|
| `recovery_codes` | list of string | Shown once. Each works one time |

### RecoveryLink

What the page behind a link of an address shows.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `email_hint` | string or null | The one that works now, the new one, or the one that would come back; optional |
| `expires_at` | date-time |  |
| `product` | string |  |
| `purpose` | string | `address`: name one. `confirm`: the new one. `undo`: bring back the one from before |

### Refund

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer |  |
| `created_at` | date-time |  |
| `finished_at` | date-time or null | optional |
| `id` | uuid |  |
| `payment` | uuid |  |
| `reason` | [RefundReason](#refundreason) |  |
| `status` | [RefundStatus](#refundstatus) |  |

### RefundPayment

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer or null | In paise. All that is left of the payment and of the balance if absent; optional |
| `note` | string or null | Shown to nobody outside the platform; optional |

### RefundReason

`request`, `unapplied`, `external`

### RefundStatus

`requested`, `pending`, `done`, `refused`

### RenameOwn

| Field | Type | Notes |
|---|---|---|
| `display_name` | string |  |

### RenameUser

| Field | Type | Notes |
|---|---|---|
| `display_name` | string |  |

### Reseller

| Field | Type | Notes |
|---|---|---|
| `balance_minor` | integer or null | What is in its wallet. Absent if you may not see bills, or if it is not directly below you; optional |
| `billing_blocked_at` | date-time or null | Since then it can give away nothing more of its total, because something is not paid. Its customers go on. Absent if you may not see bills; optional |
| `contact_email` | string or null | optional |
| `contact_phone` | string or null | optional |
| `created_at` | date-time |  |
| `customers` | integer | Customers directly under it that are not closed |
| `external_id` | string or null | Number of another portal. Only the platform sees it; optional |
| `id` | uuid |  |
| `kind` | [ResellerKind](#resellerkind) |  |
| `name` | string |  |
| `parent` | uuid or null | Master reseller above. Absent if there is none in your scope; optional |
| `parent_name` | string or null | optional |
| `status` | [TenantStatus](#tenantstatus) |  |
| `suspension_reason` | [SuspensionReason](#suspensionreason) or null | optional |

### ResellerCounts

| Field | Type | Notes |
|---|---|---|
| `active` | integer |  |
| `closed` | integer |  |
| `suspended` | integer |  |

### ResellerKind

`master`, `reseller`

### ResellerTotal

What a reseller may divide.

| Field | Type | Notes |
|---|---|---|
| `blocked` | boolean | Not paid: nothing more can be given away. What was given goes on |
| `given` | [Amount](#amount) | What its customers and the resellers right below it got, whether they use it or not |
| `mailboxes` | integer |  |
| `plan` | [NamedPlan](#namedplan) | Of every share: the largest mailbox, domains, aliases and so on |
| `since` | date-time |  |
| `storage_bytes` | integer |  |

### Resource

| Field | Type | Notes |
|---|---|---|
| `id` | uuid |  |
| `kind` | string |  |

### RestoreMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string or null | Another address in the same domain, if somebody else has the old one by now; optional |

### Role

`SUPER_ADMIN`, `SUPPORT_AGENT`, `MASTER_RESELLER`, `RESELLER_ADMIN`, `RESELLER_STAFF`, `CUSTOMER_ADMIN`, `CUSTOMER_STAFF`

### RulePart

A part that can be switched off.

`footer`, `attachments`, `names`, `spam`, `senders`, `copies`

### RuleSender

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `id` | uuid |  |
| `kind` | [RuleSenderKind](#rulesenderkind) |  |
| `sender` | string | An address, or `@` and a domain. Its subdomains are not meant |

### RuleSenderKind

`blocked`, `allowed`

### RuleSenders

| Field | Type | Notes |
|---|---|---|
| `allowed` | integer |  |
| `blocked` | integer |  |

### RulesState

`active`, `pending`, `waiting`

### SearchHits

At most 5 of each kind: first those that begin with the text, then the
newest. A list is empty as well if you may not read its kind.

| Field | Type | Notes |
|---|---|---|
| `customers` | list of [TenantHit](#tenanthit) |  |
| `domains` | list of [DomainHit](#domainhit) |  |
| `mailboxes` | list of [MailboxHit](#mailboxhit) |  |
| `resellers` | list of [TenantHit](#tenanthit) | Without your own |

### SecurityLink

What the page behind a link shows before the password is asked for.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `expires_at` | date-time |  |
| `product` | string |  |

### SeenCountry

| Field | Type | Notes |
|---|---|---|
| `country` | string | Two letters |
| `first_at` | date-time |  |
| `last_at` | date-time | Up to an hour late |

### SellingWebhook

| Field | Type | Notes |
|---|---|---|
| `events` | list of string | All kinds of messages that exist |
| `receiver` | [Receiver](#receiver) or null | optional |

### Sending

What a mailbox sent. Counted from the reports of the mail server, a few seconds late.

| Field | Type | Notes |
|---|---|---|
| `days` | list of [SendingDay](#sendingday) | The last 30 days, oldest first. Days without anything are absent |
| `hours` | list of [SendingHour](#sendinghour) | The last 24 hours, oldest first. Hours without anything are absent |

### SendingBlock

| Field | Type | Notes |
|---|---|---|
| `message` | string | What happened and what to do, for whoever manages the mailbox |
| `password_changed` | boolean | It has a new password since then. Without one the block cannot be ended. Always true for a shared mailbox, which has none |
| `since` | date-time |  |

### SendingDay

| Field | Type | Notes |
|---|---|---|
| `failed_sign_ins` | integer |  |
| `limit_reached` | boolean | The mail server said that a limit is reached. Not known for the webmail |
| `messages` | integer |  |
| `recipients` | integer |  |
| `recipients_elsewhere` | integer | Of these, outside the platform |
| `refused` | integer | The receiving servers refused them for good |
| `sign_ins` | integer |  |
| `unknown` | integer | Addresses in domains of the platform that do not exist. Not known for the webmail |
| `day` | date | In UTC |

### SendingHour

What a mailbox did in an hour.

| Field | Type | Notes |
|---|---|---|
| `failed_sign_ins` | integer |  |
| `limit_reached` | boolean | The mail server said that a limit is reached. Not known for the webmail |
| `messages` | integer |  |
| `recipients` | integer |  |
| `recipients_elsewhere` | integer | Of these, outside the platform |
| `refused` | integer | The receiving servers refused them for good |
| `sign_ins` | integer |  |
| `unknown` | integer | Addresses in domains of the platform that do not exist. Not known for the webmail |
| `start` | date-time |  |

### SentTo

| Field | Type | Notes |
|---|---|---|
| `hint` | string or null | Of the private address; optional |
| `to` | [ProofNeeded](#proofneeded) | `private` or `mailbox` |

### ServiceAlert

| Field | Type | Notes |
|---|---|---|
| `action` | string | What to do first |
| `end_unknown` | boolean | Nobody reported the end. `resolved_at` is then the last time that it was on |
| `id` | uuid |  |
| `labels` | object of string | What it is about, for example `{"node": "node01"}` |
| `name` | string | For example `MailServerDown` |
| `resolved_at` | date-time or null | Absent while it is open; optional |
| `severity` | [AlertSeverity](#alertseverity) |  |
| `started_at` | date-time |  |
| `summary` | string | What is wrong, in one sentence |

### SessionInfo

| Field | Type | Notes |
|---|---|---|
| `country` | string or null | Two letters. Absent if it is not known; optional |
| `created_at` | date-time |  |
| `current` | boolean | The session that made this request |
| `id` | uuid |  |
| `ip` | string |  |
| `last_seen_at` | date-time |  |
| `user_agent` | string |  |

### SetAbsence

| Field | Type | Notes |
|---|---|---|
| `ends_at` | date-time or null | If absent, until somebody ends it; optional |
| `replace_filters` | boolean | The mail server runs either the owner's filters or the reply. If true, the filters rest meanwhile and come back at the end; otherwise the reply waits as `own_filters`; optional |
| `starts_at` | date-time or null | At once if absent; optional |
| `subject` | string | Up to 200 characters and 511 bytes |
| `text` | string | Plain text of up to 2,047 bytes |

### SetAliases

| Field | Type | Notes |
|---|---|---|
| `aliases` | list of string | Names in the domain of the mailbox, complete or without the part after @ |
| `confirm` | [Confirm](#confirm) or null | optional |

### SetCatchAll

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `mailbox` | uuid | An active mailbox of this domain |

### SetCreditLimit

| Field | Type | Notes |
|---|---|---|
| `credit_limit_minor` | integer | In paise. 0 for none |

### SetImportSwitch

| Field | Type | Notes |
|---|---|---|
| `reason` | string or null | Needed to pause. Only the platform sees it; optional |
| `stopped` | boolean |  |

### SetMainDomain

| Field | Type | Notes |
|---|---|---|
| `main` | uuid | An active domain of the same customer |

### SetPermissions

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `permissions` | list of [Permission](#permission) | Everything this person gets on top of the role. An empty list removes all |

### SetPortalRules

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `networks` | list of string | At most 20 networks or addresses, with yours unless you are above the company. Empty: from everywhere |
| `two_step` | [TwoStep](#twostep) |  |

### SetPrice

| Field | Type | Notes |
|---|---|---|
| `base_minor` | integer | For the whole period, in paise and without tax |
| `customer` | uuid or null | Only for this customer directly below you. Without either, for all buyers; optional |
| `extra_mailbox_minor` | integer or null | For each mailbox beyond the included ones. Absent: none for sale; optional |
| `interval` | [Interval](#interval) |  |
| `plan` | uuid |  |
| `plan_name` | string or null | Your own name for the plan; optional |
| `reseller` | uuid or null | Only for this reseller directly below you; optional |

### SetRole

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `role` | [Role](#role) |  |

### SetShare

| Field | Type | Notes |
|---|---|---|
| `mailboxes` | integer | All of them, not in addition to those of the plan |
| `storage_bytes` | integer | Of all mailboxes together |

### SetTotal

| Field | Type | Notes |
|---|---|---|
| `mailboxes` | integer | For all customers and resellers below together |
| `plan` | uuid or null | Says what else each customer gets: the largest mailbox, domains, aliases and so on. Only a master can leave it out; then it is the plan of its own total; optional |
| `storage_bytes` | integer |  |

### SetWebhook

| Field | Type | Notes |
|---|---|---|
| `confirm` | [Confirm](#confirm) or null | optional |
| `events` | list of string or null | Absent: all kinds, see `events` of the answer of `GET`; optional |
| `url` | string | With https and a name, no numbers. It must lead to a public address |

### Share

A part of a total.

| Field | Type | Notes |
|---|---|---|
| `id` | uuid | Of the customer or reseller |
| `kind` | [ShareKind](#sharekind) |  |
| `mailboxes` | integer |  |
| `name` | string |  |
| `storage_bytes` | integer |  |
| `use` | [Amount](#amount) | The least that it can have: what counts towards the limits of a customer, or what a reseller has given away itself |

### ShareKind

`customer`, `reseller`

### SharedMailboxMembers

| Field | Type | Notes |
|---|---|---|
| `members` | list of [GroupMember](#groupmember) | By address |
| `most` | integer | So many are possible; at least 0 |

### Side

`sale`, `purchase`

### SignIn

| Field | Type | Notes |
|---|---|---|
| `access_token` | string | Send as `Authorization: Bearer ...`. Keep it in memory only |
| `expires_in` | integer | Seconds; at least 0 |
| `stage` | [SignInStage](#signinstage) |  |

### SignInStage

`mfa_pending`, `mfa_setup`, `active`

### SpamStrictness

`gentle`, `normal`, `strict`

### StartImport

| Field | Type | Notes |
|---|---|---|
| `mailboxes` | [MailImportStartWith](#mailimportstartwith) | optional |

### Statement

| Field | Type | Notes |
|---|---|---|
| `cgst_minor` | integer |  |
| `created_at` | date-time |  |
| `customer` | uuid or null | Whose subscription it is about. Absent if the caller cannot see this customer any more; optional |
| `description` | string |  |
| `id` | uuid |  |
| `igst_minor` | integer |  |
| `invoice` | uuid or null | Of the platform; other sellers write their own; optional |
| `kind` | string | `start`, `renewal`, `change` or `grace` |
| `net_minor` | integer |  |
| `period_end` | date | The first day that is not included |
| `period_start` | date |  |
| `reseller` | uuid or null | Buyer, if it is a reseller; optional |
| `sgst_minor` | integer |  |
| `side` | [Side](#side) |  |
| `tax_rate_bp` | integer |  |
| `total_minor` | integer |  |

### Subdomain

| Field | Type | Notes |
|---|---|---|
| `current` | boolean | The one in use. The others lead to the same brand |
| `name` | string |  |
| `url` | string |  |

### Subscription

| Field | Type | Notes |
|---|---|---|
| `cancel_at_period_end` | boolean |  |
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `ended_at` | date-time or null | optional |
| `extra_mailboxes` | integer |  |
| `id` | uuid |  |
| `interval` | [Interval](#interval) |  |
| `next` | [NextPeriod](#nextperiod) or null | optional |
| `payment` | [OpenPayment](#openpayment) or null | optional |
| `period_end` | date or null | optional |
| `period_start` | date or null | The last day is not included; optional |
| `plan` | [SubscriptionPlan](#subscriptionplan) |  |
| `price` | [SubscriptionPrice](#subscriptionprice) or null | optional |
| `sale_price` | [SubscriptionPrice](#subscriptionprice) or null | optional |
| `status` | [SubscriptionStatus](#subscriptionstatus) |  |

### SubscriptionCounts

Plans that were given by another portal or by a reseller count as well, as active or blocked.

| Field | Type | Notes |
|---|---|---|
| `active` | integer |  |
| `blocked` | integer | Not paid for too long |
| `grace` | integer | Not paid, but everything still works |
| `pending` | integer |  |
| `renewals_in_7_days` | integer | Active ones whose period ends within the next 7 days and that go on |

### SubscriptionPlan

| Field | Type | Notes |
|---|---|---|
| `aliases` | integer | Per mailbox |
| `api_access` | boolean |  |
| `domains` | integer |  |
| `forwarders` | integer | Forwarding addresses per domain |
| `mailboxes` | integer |  |
| `shared_mailboxes` | integer | Shared mailboxes that come with it. Each further one counts as a mailbox; optional |
| `storage_bytes` | integer | Per mailbox |
| `id` | uuid |  |
| `name` | string | As your seller calls it |

### SubscriptionPrice

A price without tax.

| Field | Type | Notes |
|---|---|---|
| `base_minor` | integer |  |
| `extra_mailbox_minor` | integer or null | optional |

### SubscriptionState

Of a subscription that has not ended. A plan from another portal is active or blocked.

`pending`, `active`, `grace`, `blocked`

### SubscriptionStatus

`pending`, `active`, `grace`, `blocked`, `ended`

### Supervisor

Who gets the copies.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `display_name` | string or null | optional |
| `id` | uuid |  |
| `working` | boolean | `false`: that mailbox is suspended or deleted, so it gets no copies just now |

### SupportContact

What a seller enters. Whatever is empty or missing is not shown.

| Field | Type | Notes |
|---|---|---|
| `email` | string or null | optional |
| `help_url` | string or null | A web address with `https`; optional |
| `opening_hours` | string or null | Free text, up to 200 characters; optional |
| `phone` | string or null | optional |

### SupportGrant

One customer, opened for support.

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `customer` | uuid |  |
| `customer_name` | string |  |
| `ended_at` | date-time or null | When it was ended earlier; optional |
| `expires_at` | date-time |  |
| `id` | uuid | Send it as `X-Support-Grant` with every request about this customer |
| `open` | boolean | Still works, for the session that opened it |
| `reason` | string |  |
| `user` | uuid |  |
| `user_name` | string or null | Absent for your own, because support staff see no other users; optional |

### SupportName

A reseller or customer, and nothing but its name.

| Field | Type | Notes |
|---|---|---|
| `id` | uuid |  |
| `name` | string |  |
| `reseller` | uuid or null | The reseller above. Absent below the platform; optional |
| `reseller_name` | string or null | optional |
| `status` | [TenantStatus](#tenantstatus) |  |

### SupportSeller

Whom somebody can ask.

| Field | Type | Notes |
|---|---|---|
| `contact` | [SupportContact](#supportcontact) or null | optional |
| `name` | string | Brand of the seller, or the name of the reseller without one |

### Suspend

| Field | Type | Notes |
|---|---|---|
| `reason` | [SuspensionReason](#suspensionreason) |  |

### SuspensionReason

`billing`, `abuse`, `admin`

### SwitchOff

| Field | Type | Notes |
|---|---|---|
| `part` | [RulePart](#rulepart) |  |

### TakeHandoverBack

| Field | Type | Notes |
|---|---|---|
| `address` | string or null | For the person, in the same domain. Only if somebody else has the old one by now, because the shared mailbox was destroyed or gave it away; optional |
| `address_for_shared` | string | What the shared mailbox is called from now on, in the same domain |
| `confirm` | [Confirm](#confirm) or null | optional |

### TaxSettings

Never changed: a correction is a new entry, for the same day or a later one.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `current` | boolean | Whether they apply today |
| `gstin` | string or null | Without one, no tax is charged; optional |
| `id` | uuid |  |
| `legal_name` | string |  |
| `rate_bp` | integer | Hundredths of a percent: 1800 is 18 % |
| `receipt_vouchers` | boolean | Whether a reseller gets a receipt voucher for each online top-up |
| `sac` | string | Service code on invoices |
| `state_code` | string | GST code of the state, for example `27` |
| `valid_from` | date | First day in India on which they apply |

### TenantHit

| Field | Type | Notes |
|---|---|---|
| `id` | uuid |  |
| `name` | string |  |

### TenantKind

`platform`, `master`, `reseller`, `customer`

### TenantRef

Names a tenant. In a request it says where to act; whether the caller may
act there is decided by their scope.

| Field | Type | Notes |
|---|---|---|
| `id` | uuid or null | Reseller or customer ID; absent for the platform; optional |
| `kind` | [TenantKind](#tenantkind) |  |

### TenantStatus

`active`, `suspended`, `closed`

### TenantUsage

| Field | Type | Notes |
|---|---|---|
| `id` | uuid or null | Reseller or customer. Absent for the customers directly under the platform; optional |
| `name` | string or null | optional |
| `reseller` | uuid or null | The reseller above, if it is in your scope; optional |
| `reseller_name` | string or null | optional |
| `usage` | list of [UsagePoint](#usagepoint) | Oldest first. Periods without a record are missing |

### TopUp

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer |  |
| `created_at` | date-time |  |
| `currency` | string |  |
| `expires_at` | date-time |  |
| `id` | uuid |  |
| `paid_at` | date-time or null | optional |
| `reseller` | uuid |  |
| `status` | string | `creating`, `open`, `paid`, `cancelling`, `cancelled`, `expired` or `failed` |
| `url` | string or null | Where to pay, while the status is `open`; optional |

### TopUpWallet

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer | In paise, tax included |

### TwoStep

`optional` or object with `required_from` (date-time)

### TwoStepFilter

Mailboxes of people, by their two-step sign-in.

`on`, `missing`, `locked`, `exempt`

### TwoStepState

Whether the owner of a mailbox has set up two-step sign-in.

`on`, `off`, `unknown`

### TwoStepToSetUp

| Field | Type | Notes |
|---|---|---|
| `expires_at` | date-time |  |
| `secret` | string | For typing into the app by hand |
| `url` | string | `otpauth://` address for the QR code |

### UnknownAddress

Mail to a name that nobody has.

| Field | Type | Notes |
|---|---|---|
| `address` | string |  |
| `last_at` | date-time |  |
| `servers` | integer | From how many servers |
| `tries` | integer |  |

### UnknownAddresses

| Field | Type | Notes |
|---|---|---|
| `gaps` | list of [MailLogGap](#mailloggap) | Always show them |
| `kept_days` | integer | For how many days the log is kept; at least 0 |
| `since` | date-time or null | Nothing is known before. Absent if nothing was ever reported; optional |
| `addresses` | list of [UnknownAddress](#unknownaddress) | Most tries first, at most 200 |

### Usage

What a customer has and may have.

| Field | Type | Notes |
|---|---|---|
| `aliases` | integer |  |
| `aliases_included` | integer | In all mailboxes together. The limit applies to each one |
| `aliases_per_mailbox` | integer |  |
| `forwarders` | integer | Lists are among them |
| `forwarders_included` | integer | In all domains together. The limit applies to each one |
| `forwarders_per_domain` | integer |  |
| `mailboxes` | integer | All that count towards the limit, so also deleted ones that can be restored, and shared ones beyond those that the plan includes |
| `mailboxes_included` | integer |  |
| `shared_mailboxes` | integer | Also deleted ones that can be restored |
| `shared_mailboxes_included` | integer | Each further one counts as a mailbox |
| `storage_allotted_bytes` | integer | Sum of what the mailboxes may use |
| `storage_checked_at` | date-time or null | Oldest check among the mailboxes: the used storage is at least as new; optional |
| `storage_included_bytes` | integer or null | The most that they may have together. Absent: only each mailbox has a limit; optional |
| `storage_used_bytes` | integer |  |

### UsagePoint

| Field | Type | Notes |
|---|---|---|
| `day` | date | The day that the figures are from: of a month the last one that was recorded |
| `domains` | integer |  |
| `mailboxes` | integer | As the limit of the plan counts them: without the shared ones that it includes |
| `messages_sent` | integer or null | In the whole period, counted when a day is over. Absent if nobody counted; optional |
| `period` | date | The day, or the first day of the month |
| `storage_booked_bytes` | integer | Sum of what the mailboxes may use |
| `storage_used_bytes` | integer |  |

### UsedAdvance

Part of an advance that an invoice uses up.

| Field | Type | Notes |
|---|---|---|
| `amount_minor` | integer | With tax |
| `issued_on` | date | Of the voucher |
| `number` | string |  |
| `voucher` | uuid |  |

### User

| Field | Type | Notes |
|---|---|---|
| `created_at` | date-time |  |
| `display_name` | string |  |
| `email` | string |  |
| `id` | uuid |  |
| `last_sign_in_at` | date-time or null | The last complete sign-in to a portal. Absent if there was none; optional |
| `mfa_enabled` | boolean |  |
| `permissions` | list of [Permission](#permission) | Added for this person, on top of what the role includes |
| `role` | [Role](#role) |  |
| `status` | [UserStatus](#userstatus) |  |
| `tenant` | [TenantRef](#tenantref) |  |
| `tenant_name` | string or null | Absent for the platform; optional |

### UserPermissions

| Field | Type | Notes |
|---|---|---|
| `grantable` | list of [Permission](#permission) | All that you can choose from when you replace them |
| `granted` | list of [Permission](#permission) | What this person has on top of the role |

### UserStatus

`invited`, `active`, `blocked`

### Wallet

| Field | Type | Notes |
|---|---|---|
| `balance_minor` | integer | In paise. Below zero if credit is used |
| `credit_limit_minor` | integer | How far the balance may fall below zero |
| `currency` | string |  |
| `reseller` | uuid |  |
| `reseller_name` | string |  |
| `updated_at` | date-time |  |

### WalletEntry

| Field | Type | Notes |
|---|---|---|
| `balance_after_minor` | integer |  |
| `created_at` | date-time |  |
| `credit_minor` | integer | Either this or the debit is 0 |
| `debit_minor` | integer |  |
| `description` | string |  |
| `id` | uuid |  |
| `kind` | string | `top_up`, `manual_payment`, `manual_credit`, `manual_debit`, `charge`, `refund`, `refund_returned`, `dispute` or `dispute_returned` |
| `reference` | string | The charge, the payment, or what a person entered |
| `reversed_by` | uuid or null | The correction that took this payment back; optional |
| `reverses` | uuid or null | The payment that this correction takes back; optional |
| `sequence` | integer | Counts the entries of this wallet |

### WalletSummary

| Field | Type | Notes |
|---|---|---|
| `balance_minor` | integer |  |
| `credit_limit_minor` | integer |  |
| `currency` | string |  |

### WebhookSecret

| Field | Type | Notes |
|---|---|---|
| `former_secret_until` | date-time | Until then messages have a signature with the former secret as well |
| `secret` | string | Shown only now |

### WebhookSet

| Field | Type | Notes |
|---|---|---|
| `receiver` | [Receiver](#receiver) |  |
| `secret` | string or null | Only the first time, and never again. The other portal checks with it that a message is from us; optional |

### WhichMailbox

| Field | Type | Notes |
|---|---|---|
| `address` | string | Of the mailbox |
