# 19. Connecting a portal that sells

Another portal, yours, takes the orders and the money. This platform does the mail. Your portal tells it by HTTPS who may have what; this platform tells yours by HTTPS what happened here. This page is enough to build that. It needs no knowledge of the platform.

[scripts/selling-example.py](../scripts/selling-example.py) does the steps of this page, in Python and without any library. Begin with a look at it. Every route with all its fields is in [API.md](../API.md).

## Words

| Word | Meaning |
|---|---|
| Customer | A company with domains and mailboxes |
| Reseller | Has customers of its own. A **master** reseller can have resellers below it |
| Plan | What a customer may have: number of mailboxes, size of each, domains, forwarding addresses. Made here, by a person. It has no price for you |
| Plan of a customer | One plan, more mailboxes if you want, and the storage of the whole company |
| Total | What a reseller may give to its customers: mailboxes and storage |
| Share | What a reseller gives to one customer out of its total. The reseller does that here, in the reseller portal |
| `external_id` | The number of the customer or reseller in your system. It saves you from making one twice |

**This platform never asks for money, never blocks for a date, and knows no price** while another portal sells. If a customer has not paid, you say so.

## Once, by a person

1. **Turn it on.** In `.env` of the platform: `BILLING_ELSEWHERE=on` and `SELLING_PORTAL_URL=https://shop.example`, then `scripts/deploy.sh apply`. From then on nobody can order or pay here. Our portals lead customers to your address instead.
2. **Make the plans** in the administrator's portal. What a plan includes never changes. For another offer make another plan, and retire the old one: who has it keeps it. Write the ID of each plan into your system.
3. **Make an API key** in your account there, as a super administrator with two-step sign-in. Use an account only for this, because the key does what its person may do, and **ends when that person changes the password**.
   - Permissions: `plans:assign`, `billing:read` (to read the list of plans), `customers:read`, `customers:manage`, `resellers:read`, `resellers:manage`. For the [comparison each night](#each-night) also `usage:read`, `domains:read`, `mailboxes:read` if you want to show these.
   - Networks: the address of your server. Without them no key can have `plans:assign`.
   - It ends after a year at most. [Before it ends](#a-new-key) its person gets an email.
4. **Enter the address for messages**, see [below](#messages-from-us). Keep the secret that is shown: it is shown once.

Your server keeps three secrets: the API key, the secret of the messages, and nothing else of ours. Never put them into a web page or an app.

## How to ask

Everything is below `https://ADMIN-PORTAL/api/v1`. Send the key with each request, and JSON:

```bash
API=https://admin.mail.example/api/v1
KEY=rm_live_...
curl -sS "$API/plans" -H "Authorization: Bearer $KEY"
```

```json
{"data": [{"id": "0198c5a2-...", "name": "Basic", "mailboxes": 10, "storage_bytes": 5368709120}], "page": {"next_cursor": null}}
```

- The answer is in `data`. Lists have `page.next_cursor`: if it is not `null`, ask again with `?cursor=` and this value.
- Bytes are bytes: 1 GB is 1073741824. Times are in UTC.
- Ignore fields that you do not know. New ones can come at any time.
- At most 300 requests in a minute with one key, and in an hour 200 new customers or resellers and 100 invitations. Then `429` with the header `Retry-After`: wait so many seconds.
- Use a time limit of 30 seconds, and check our certificate.

### When no answer comes

You do not know then whether we have done it. **Send the same request again.** Each of this page can be repeated as often as you like:

| Request | Twice |
|---|---|
| `PUT` | The second time changes nothing |
| `DELETE` | The second time says the same: it is gone |
| `POST /customers`, `POST /resellers` | With `external_id`: the second time `409`, and `fields.external_id` is **our ID** of the one that is there |
| `POST .../first-administrator` | With the same address: the person gets a second email, and only the link in the newest one works |

Put each request into a list in your own database before you send it, and take it out when the answer is there. Wait longer after each failure: 1, 2, 4 minutes, then every 15. Repeat after no answer, `429`, and every `5xx`. Never repeat another `4xx` without a change: a person has to look at it.

### When we refuse

```json
{"error": {"code": "DOES_NOT_FIT", "message": "The customer uses more than this plan has.",
           "fields": {"mailboxes": "Mailboxes in use: 12, allowed: 10."}}}
```

Decide by `code`. `message` and `fields` are sentences for people, and can change.

| Status, `code` | What it means, and what to do |
|---|---|
| `401 UNAUTHENTICATED` | The key has ended, was revoked, or the request comes from another network. [New key](#a-new-key) |
| `403 FORBIDDEN` | The key lacks a permission |
| `404 NOT_FOUND` | There is no such customer, or it has no plan |
| `409 CONFLICT` | Something is in the way, `message` says what. With `fields.external_id`: this number has somebody already |
| `409 DOES_NOT_FIT` | More is in use than this plan allows. **Nothing was changed.** `fields` says what has to become less. Show it to the customer before you sell the smaller plan |
| `409 LIMIT_REACHED` | The total above has not so much left |
| `409 UNPAID` | The total is blocked, so nothing can begin or grow |
| `409 NO_PLAN` | There is no plan or total yet |
| `409 BILLING_ELSEWHERE` | You asked for an order or payment of this platform. That is off |
| `422 VALIDATION_FAILED` | A field is wrong, see `fields` |
| `429 RATE_LIMITED` | Wait, see `Retry-After` |
| `503`, `500` | Our fault. Again later |

## A customer

### It buys

Three requests, in this order. Each can be repeated, so after a failure begin again with the first.

```bash
curl -sS -X POST "$API/customers" -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"name": "Acme Ltd", "external_id": "K-1001", "contact_email": "office@acme.example"}'
```

`201` with `data.id`, which all other requests need. For a customer of a reseller add `"reseller": "ID"`. If the number is taken you get the customer that has it:

```json
{"error": {"code": "CONFLICT", "message": "...", "fields": {"external_id": "0198c5b0-7d1e-7c3a-9f6e-2b1f6a1d0c55"}}}
```

`external_id` has 1 to 100 letters, digits and signs, without spaces. Only the platform sees it. `GET /customers?external_id=K-1001` finds it at any time.

```bash
curl -sS -X PUT "$API/customers/$ID/plan" -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"plan": "PLAN", "extra_mailboxes": 2, "storage_bytes": 53687091200}'
```

`extra_mailboxes`: besides those of the plan. `storage_bytes`: of all mailboxes together; without it only the size of each mailbox has a limit. Both can be left out.

```json
{"data": {"plan": {"id": "...", "name": "Basic"}, "mailboxes": 12, "storage_bytes": 53687091200,
  "from": "platform", "reseller": null, "since": "2027-01-02T10:00:00Z", "blocked": false,
  "use": {"mailboxes": 0, "storage_bytes": 0, "domains": 0}}}
```

```bash
curl -sS -X POST "$API/customers/$ID/first-administrator" -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"email": "anna@acme.example", "display_name": "Anna"}'
```

The person gets an email from us with a link, chooses a password, adds the domain and makes the mailboxes, all in our portal. Another address takes the place of the first as long as nobody has accepted. Afterwards `409`: then the customer invites further people itself.

### It changes

The same `PUT .../plan` with the new numbers. It counts at once, up and down. If more is in use, `409 DOES_NOT_FIT`, and everything stays as it was. Send the plan always complete: what you leave out is not kept, it becomes 0 or no limit.

### It does not pay

```bash
curl -sS -X PUT "$API/customers/$ID/billing-block" -H "Authorization: Bearer $KEY"     # blocked
curl -sS -X DELETE "$API/customers/$ID/billing-block" -H "Authorization: Bearer $KEY"  # paid again
```

Nobody of the customer can then read or send mail. **Mail still arrives and nothing is deleted**, so after the payment all of it is there. A block for abuse is another thing: it stays when the customer pays, and only the platform ends it. Warn the customer yourself before you block. This platform writes nothing about money.

A change of the plan does not end the block. Only `DELETE .../billing-block` does.

### It leaves

`DELETE $API/customers/$ID/plan` ends the plan and blocks as above. The mail stays, and a new `PUT .../plan` opens everything again. This is the right way as long as the customer may come back.

`POST $API/customers/$ID/close` ends the customer. Nobody of it can sign in or send any more, and its plan is gone. Its mail stays. Reopening it is for a person in the administrator's portal, and so is erasing its data.

## A reseller

```bash
curl -sS -X POST "$API/resellers" -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"kind": "reseller", "name": "North Mail", "external_id": "R-7"}'
curl -sS -X PUT "$API/resellers/$ID/total" -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"plan": "PLAN", "mailboxes": 500, "storage_bytes": 2199023255552}'
curl -sS -X POST "$API/resellers/$ID/first-administrator" -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' \
  -d '{"email": "nora@north.example"}'
```

`kind` is `reseller` or `master`. The plan of the total is the plan of each of its customers: size of a mailbox, domains and so on. The reseller then makes its customers in our portal and gives each a share. You need not do anything for that, but you can: `PUT /customers/ID/share` with `mailboxes` and `storage_bytes`.

`GET $API/resellers/$ID/total`:

```json
{"data": {"plan": {"id": "...", "name": "Business"}, "mailboxes": 500, "storage_bytes": 2199023255552,
  "given": {"mailboxes": 320, "storage_bytes": 1099511627776}, "blocked": false, "since": "2027-01-02T10:00:00Z"}}
```

**`given` counts, not what is in use.** Less than `given` is refused with `409 DOES_NOT_FIT`. `GET .../resellers/ID/shares` lists who has it.

`PUT` and `DELETE $API/resellers/$ID/billing-block` as for a customer, but softer: the reseller can give nothing more, and **its customers go on**. They have paid the reseller. To stop one of them, block that customer.

`DELETE $API/resellers/$ID/total` ends the total, but only when nothing of it is given away any more: otherwise `409 CONFLICT`, because its customers would be left without a plan. So first decide what happens to them.

A reseller that sells does it with its own customers. Do not sell to those: in our portal they see "ask your provider", not your address.

## Messages from us

We tell your server what happened here and not through you: a customer was blocked for abuse, a domain was proven, a mailbox was made. In the administrator's portal, under **Selling portal**, a super administrator enters an address such as `https://shop.example/hooks/mail` and chooses what to hear of.

- It needs `https` with a right certificate and a name. It must lead to a public address. We follow no redirects.
- Answer with any `2xx` within **10 seconds**. So only store the message, and do the work afterwards. We do not read your answer.
- Otherwise we try again after 1, 2, 4 minutes and so on up to 6 hours, **for three days**. Then we give up, and an alarm tells us. "Send again" in the portal starts it anew.
- **Each message arrives at least once, and sometimes twice.** The `id` is the same then: keep those you have, and ignore a second one.
- **They come in any order.** So take a message only as a hint, and ask us how it is now.

```http
POST /hooks/mail HTTP/1.1
Content-Type: application/json
ResellerMail-Signature: t=1767348000,v1=26300b0e1839d76741502eba7a7c01bcddd07c7c1b171a51f8ba36e4505c198b

{"id": "0198c5c1-...", "kind": "customer.suspended", "at": "2027-01-02T10:00:00Z",
 "customer": "0198c5b0-...", "external_id": "K-1001",
 "resource": {"kind": "customer", "id": "0198c5b0-..."}}
```

It has IDs only, never a name or an address. `reseller` takes the place of `customer` if it is about a reseller. What does not apply is missing: `external_id` if you gave none, `customer` and `reseller` if it is about the whole platform.

| `kind` | What happened | What to do |
|---|---|---|
| `customer.suspended`, `customer.restored` | The platform or a reseller has stopped the customer, and lets it go on | Show it. Perhaps stop asking for money |
| `customer.closed` | Ended, its plan too | End the contract |
| `customer.erased` | Its data is gone. `external_id` is missing, so look for the ID | Erase yours, as far as the law lets you |
| `customer.sending_blocked`, `customer.sending_allowed` | It cannot send, because mailboxes look stolen | Show it |
| `abuse_case.opened`, `abuse_case.closed` | A mailbox or customer looks abused | Show it, or nothing |
| `domain.verified`, `domain.deleted`, `domain.claim_expired` | Proven; deleted; never proven and so removed | The customer is ready, or not yet |
| `mailbox.created`, `mailbox.deleted` | The `resource` is the mailbox. Deleted means gone for good: 30 days after somebody deleted it, unless they wanted it at once, and a quarter of an hour more. Until then it can come back | If you ask money for each |
| `reseller.suspended`, `reseller.restored`, `reseller.closed` | As for customers | As for customers |
| `customer.share_given`, `customer.share_changed`, `customer.share_ended`, `reseller.total_given`, `reseller.total_changed`, `reseller.total_ended` | A reseller has given something to somebody below it. What you or the platform did is not told | Only to show it |
| `platform.restored` | The platform came back from a backup. What you did in the last minutes or hours before may be lost | **Run the [comparison](#each-night) at once** |
| `test` | Somebody pressed "Send a test" | Answer `204` |

New kinds can come. Answer `204` to one that you do not know.

### Is it really from us?

Anybody can send something to your address. So check each message **before you read it**:

1. Take the header `ResellerMail-Signature`. It has a time `t` and one or more `v1`.
2. Put together: the time, a dot, and the body **exactly as it came**, before any JSON is read.
3. Compute HMAC-SHA256 of it with your secret as the key. The whole secret counts, with `whsec_`.
4. One of the `v1` must be the same, in small hexadecimal letters. Otherwise answer `400`.
5. Refuse it if `t` is more than five minutes away from your clock. So nobody can record a message and send it later.

Python:

```python
import hashlib, hmac, time

def is_ours(secret: str, header: str, body: bytes) -> bool:
    parts = [part.partition("=") for part in header.split(",")]
    sent = next((value for name, _, value in parts if name == "t"), "")
    if not sent.isdigit() or abs(time.time() - int(sent)) > 300:
        return False
    right = hmac.new(secret.encode(), sent.encode() + b"." + body, hashlib.sha256).hexdigest()
    return any(name == "v1" and hmac.compare_digest(value, right) for name, _, value in parts)
```

PHP:

```php
function is_ours(string $secret, string $header, string $body): bool {
    $sent = ''; $given = [];
    foreach (explode(',', $header) as $part) {
        [$name, $value] = array_pad(explode('=', $part, 2), 2, '');
        if ($name === 't') { $sent = $value; }
        if ($name === 'v1') { $given[] = $value; }
    }
    if (!ctype_digit($sent) || abs(time() - (int) $sent) > 300) { return false; }
    $right = hash_hmac('sha256', $sent . '.' . $body, $secret);
    foreach ($given as $one) {
        if (hash_equals($right, $one)) { return true; }
    }
    return false;
}

$body = file_get_contents('php://input');
if (!is_ours(getenv('MAIL_HOOK_SECRET'), $_SERVER['HTTP_RESELLERMAIL_SIGNATURE'] ?? '', $body)) {
    http_response_code(400);
    exit;
}
// Store $body under its id, if it is not there yet. Work on it afterwards.
http_response_code(204);
```

To try your program: with the secret `whsec_example`, the time `1767348000` and the body

```json
{"id":"0198c5a2-0000-7000-8000-000000000001","kind":"customer.suspended"}
```

the signature is `26300b0e1839d76741502eba7a7c01bcddd07c7c1b171a51f8ba36e4505c198b`. (Leave out step 5 for this.)

**A new secret:** "New secret" in the portal. For 24 hours each message has two `v1`, one with each secret, so nothing is lost while you enter the new one. If the old one was stolen, press it twice: then the stolen one ends at once, and messages are refused on your side until you have entered the newest.

## Each night

Messages can be lost: your server was away for more than three days, or this platform was restored from a backup. So compare all once a night, and after `platform.restored`.

1. `GET /customers` with all pages. For each customer with an `external_id`:
   - `billing_blocked_at` is there, but it has paid: `DELETE .../billing-block`. Not there, and it has not paid: `PUT`.
   - `status` is `suspended` or `closed`: show it in your portal.
2. `GET /customers/ID/plan` for each that should have one. Is it not what was bought, or `404`? `PUT .../plan`. `from: "reseller"` is a share: leave it alone.
3. `GET /resellers`, and `GET /resellers/ID/total` for each, in the same way.
4. In your list, but not here? Make it again, with the same `external_id` and its first administrator.
5. Here, but not in your list? Tell a person. **Never close or block because something is missing in your own list**: perhaps yours is the one that was restored.

With 300 requests in a minute, 10,000 customers take about 35 minutes. Begin at a time of your own, not at midnight.

## What never deletes mail

`PUT .../plan`, also a smaller one. `DELETE .../plan`. `billing-block`. `DELETE .../share` and `.../total`. A key that ended. Messages that do not arrive. This platform being told nothing at all.

Mail is deleted only when a person here deletes a mailbox or has a customer erased, and nothing of that is a request of this page. Also `POST .../close` keeps it.

## A new key

A key ends after a year at most. Its person gets an email **30 days and 7 days before**. It ends at once when that person changes or resets the password, or loses the two-step sign-in; the portal says so before.

1. Make the new key. Both work side by side.
2. Enter it in your portal, and ask for `GET /plans` with it.
3. Revoke the old one.

If your portal gets `401` for everything: the key has ended. **Nothing happens here meanwhile.** Everybody keeps what they have. Keep your requests in your list, and send them when the new key is there.

## Try it

```bash
SELLING_API=https://admin.mail.example/api/v1 SELLING_KEY=rm_live_... scripts/selling-example.py sell \
  --number K-1001 --name "Acme Ltd" --plan PLAN --extra 2 --storage-gb 50 --administrator anna@acme.example
scripts/selling-example.py block --number K-1001
scripts/selling-example.py unblock --number K-1001
scripts/selling-example.py change --number K-1001 --plan PLAN --extra 5
SELLING_SECRET=whsec_... scripts/selling-example.py listen --port 8090 --store messages.db
```

`listen` takes messages by plain HTTP. Put it behind your web server, which has the certificate. Use a number of your own for tests, and close that customer afterwards.

## Kept here about it

Messages stay for 30 days, with their IDs and the number of your answer. The secret is stored encrypted with `EMAILS_ENCRYPTION_KEYS`. What happened in the administrator's portal with the address is in the audit log, without the secret and with the name of your server only.
