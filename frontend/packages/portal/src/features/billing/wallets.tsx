"use client";

import { HandCoins, Landmark, PlusCircle, WalletCards, type LucideIcon } from "lucide-react";
import Link from "next/link";
import { useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, optional, Select, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter, type Column } from "../../components/table";
import { Badge, Loaded, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import type { Wallet, WalletEntry } from "../../lib/api-types";
import { dateTime, money, words } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { usePageTitle } from "../../lib/page-title";
import { may } from "../../lib/roles";
import { ApiFailure } from "../../lib/session";
import { useApi, useAttempt, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { useFocusHeading } from "./focus";
import { amount, Hint, MoneyField, rupees, wrong } from "./parts";
import { missedText, PayBox, useOwnRequests } from "./pay";

const KINDS: Record<string, string> = {
  top_up: "Online top-up",
  manual_payment: "Payment received",
  manual_credit: "Correction, added",
  manual_debit: "Correction, taken",
  charge: "Subscription",
  refund: "Paid back",
  refund_returned: "Refund returned",
  dispute: "Disputed payment",
  dispute_returned: "Dispute won",
};

/** Only what people entered has a reference that says something to them. */
const ENTERED = new Set(["manual_payment", "manual_credit", "manual_debit"]);
/** A credit note is a correction, too, but with an ID of ours. */
const OWN_ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;

const available = (wallet: Pick<Wallet, "balance_minor" | "credit_limit_minor">) =>
  wallet.balance_minor + wallet.credit_limit_minor;

function Balance({ value }: { value: number }) {
  return <span className={value < 0 ? "text-destructive" : ""}>{money(value)}</span>;
}

function Figure({ name, icon: Icon, children }: { name: string; icon: LucideIcon; children: ReactNode }) {
  return (
    <div className="bg-card p-4 sm:p-5">
      <dt className="flex items-center justify-between gap-2 text-sm text-muted-foreground">
        {name}
        <Icon className="size-4 shrink-0" aria-hidden />
      </dt>
      <dd className="mt-2 text-2xl font-semibold tracking-tight tabular-nums">{children}</dd>
    </div>
  );
}

function WalletFacts({ wallet }: { wallet: Wallet }) {
  return (
    <dl className="grid gap-px overflow-hidden rounded-xl border bg-border sm:grid-cols-3">
      <Figure name="Balance" icon={WalletCards}><Balance value={wallet.balance_minor} /></Figure>
      <Figure name="Can be spent" icon={HandCoins}>{money(Math.max(available(wallet), 0))}</Figure>
      <Figure name="Credit limit" icon={Landmark}>
        {wallet.credit_limit_minor > 0 ? (
          <span className="block text-base font-medium tracking-normal">The balance may fall to {money(-wallet.credit_limit_minor)}</span>
        ) : (
          "None"
        )}
      </Figure>
    </dl>
  );
}

type Entries = ReturnType<typeof useList<"/api/v1/wallets/{id}/entries">>;

function EntryTable({ list, takeBack }: { list: Entries; takeBack?: (entry: WalletEntry) => void }) {
  const columns: Column<WalletEntry>[] = [
    { header: "Date", cell: (row) => <span className="whitespace-nowrap font-normal">{dateTime(row.created_at)}</span> },
    {
      header: "What",
      cell: (row) => (
        <>
          {row.description || (KINDS[row.kind] ?? words(row.kind))}
          <span className="block text-sm break-words text-muted-foreground">
            {[
              row.description && row.description !== KINDS[row.kind] && (KINDS[row.kind] ?? words(row.kind)),
              ENTERED.has(row.kind) && !OWN_ID.test(row.reference) && row.reference,
              row.reversed_by && "taken back later",
            ].filter(Boolean).join(" · ")}
          </span>
        </>
      ),
    },
    {
      header: "Amount",
      right: true,
      cell: (row) =>
        row.credit_minor > 0 ? (
          <span className="whitespace-nowrap font-medium text-success-foreground">+ {money(row.credit_minor)}</span>
        ) : (
          <span className="whitespace-nowrap">− {money(row.debit_minor)}</span>
        ),
    },
    { header: "Balance after", right: true, cell: (row) => <Balance value={row.balance_after_minor} /> },
    ...(takeBack
      ? [{
          header: "Actions",
          actions: true,
          cell: (row: WalletEntry) =>
            row.kind === "manual_payment" && !row.reversed_by ? (
              <Button variant="ghost" size="sm" aria-label={`Take back the payment ${row.reference}`} onClick={() => takeBack(row)}>
                Take back
              </Button>
            ) : (
              ""
            ),
        }]
      : []),
  ];
  return <DataTable list={list} label="Entries of the wallet" columns={columns} empty="Nothing has happened in this wallet yet. Payments and charges appear here." />;
}

/** Wallets of all resellers in scope. */
export function Wallets() {
  const me = useMe();
  const filters = useFilters();
  const choice = filters.choice("balance", ["debt", "low"] as const);
  const below = choice && { debt: 0, low: 1_000_00 }[choice];
  const list = useList("/api/v1/wallets", { search: filters.get("search"), below_minor: below });
  const rows = { ...list, rows: list.rows.map((row) => ({ ...row, id: row.reseller })) };
  const columns: Column<Wallet & { id: string }>[] = [
    {
      header: "Reseller",
      cell: (row) => (
        <>
          <LinkTo to="wallet" id={row.reseller}>{row.reseller_name}</LinkTo>
          {row.reseller === me.tenant.id && <Badge dot={false} className="ml-2">Yours</Badge>}
        </>
      ),
    },
    { header: "Balance", right: true, cell: (row) => <Balance value={row.balance_minor} /> },
    { header: "Credit limit", right: true, cell: (row) => money(row.credit_limit_minor) },
    { header: "Can be spent", right: true, cell: (row) => money(Math.max(available(row), 0)) },
  ];
  return (
    <>
      <PageHeader title="Wallets" hint={me.billing_elsewhere ? "Prepaid money of the resellers from before. Only what settles a balance can still be entered: money that you pay back, or a debt that is paid." : "Prepaid money of the resellers. Subscriptions of their customers are paid from it."} />
      <FilterBar>
        <SearchFilter filters={filters} label="Search resellers" />
        <SelectFilter filters={filters} name="balance" label="Balance" options={[["debt", "Below zero"], ["low", `Below ${money(1_000_00)}`]]} />
      </FilterBar>
      <DataTable
        list={rows}
        label="Wallets"
        columns={columns}
        empty={filters.get("search") || below !== undefined ? "No wallet matches these filters." : "Every reseller has a wallet. Create the first reseller to see one here."}
      />
    </>
  );
}

function AdjustDialog({ wallet, what, reverses, close, done }: {
  wallet: Wallet;
  what: "payment" | "correction";
  reverses?: WalletEntry;
  close: () => void;
  done: () => void;
}) {
  const attempt = useAttempt();
  const payment = what === "payment";
  return (
    <FormDialog
      title={payment ? `Payment from ${wallet.reseller_name}` : reverses ? `Take back the payment ${reverses.reference}` : `Correct the wallet of ${wallet.reseller_name}`}
      submit={payment ? "Enter payment" : reverses ? "Take back payment" : "Enter correction"}
      danger={Boolean(reverses)}
      close={close}
      action={async (data) => {
        const body = {
          kind: what,
          direction: payment ? ("credit" as const) : reverses ? ("debit" as const) : (text(data, "direction") as "credit" | "debit"),
          amount_minor: reverses ? reverses.credit_minor : amount(data, "amount_minor"),
          reference: text(data, "reference"),
          description: optional(data, "description"),
          reverses: reverses?.id,
        };
        await api("post", "/api/v1/wallets/{id}/adjustments", {
          path: { id: wallet.reseller },
          body,
          idempotencyKey: attempt.keyFor([wallet.reseller, body]),
        });
        attempt.done();
        done();
      }}
    >
      {(fields) => (
        <>
          {reverses ? (
            <p>
              {money(reverses.credit_minor)} leave the wallet of {wallet.reseller_name} again, for example because the bank took the money
              back. The balance and the credit limit must cover it. This can be done once for each payment.
            </p>
          ) : payment ? (
            <p>For money that has arrived in your bank account. Unpaid subscriptions that the wallet then covers are renewed by themselves.</p>
          ) : (
            <Select label="What" name="direction" defaultValue="credit">
              <option value="credit">Add money to the wallet</option>
              <option value="debit">Take money from the wallet</option>
            </Select>
          )}
          {!reverses && <MoneyField label="Amount" name="amount_minor" error={fields.amount_minor} required />}
          <Field
            label="Reference"
            name="reference"
            hint={payment ? "For example the number of the bank transfer. Each one can be entered once." : "What it is about, or a number. Each one can be entered once."}
            error={fields.reference}
            defaultValue={reverses ? `Back: ${reverses.reference}`.slice(0, 100) : ""}
            maxLength={100}
            required
          />
          <Field label="Description (optional)" name="description" hint="The reseller sees it." error={fields.description ?? fields.reverses} maxLength={500} />
        </>
      )}
    </FormDialog>
  );
}

/** One wallet, with what its keeper can do: enter payments, corrections and the credit limit. */
export function WalletDetails({ reseller }: { reseller: string }) {
  const me = useMe();
  const links = useLinks();
  const path = { id: reseller };
  const found = useApi("/api/v1/wallets/{id}", { path });
  const owner = useApi("/api/v1/resellers/{id}", may(me, "resellers:read") ? { path } : null);
  const list = useList("/api/v1/wallets/{id}/entries", {}, { path });
  const [open, setOpen] = useState<"payment" | "correction" | "limit" | WalletEntry | null>(null);
  const notify = useNotice();
  const close = () => setOpen(null);
  const focusHeading = useFocusHeading();
  const platform = me.tenant.kind === "platform";
  // Whoever is right above keeps the wallet, and nobody their own.
  const keeper =
    may(me, "wallets:manage") && reseller !== me.tenant.id && owner.data !== undefined && (!platform || !owner.data.parent);
  const changed = (message: string) => {
    void found.reload();
    void list.reload();
    notify(message);
  };
  const title = found.data ? `Wallet of ${found.data.reseller_name}` : "Wallet";
  usePageTitle(title);
  return (
    <>
      <PageHeader title={title} back={links.wallets ? { href: links.wallets, label: "Wallets" } : undefined}>
        {keeper && found.data && (
          <>
            <Button onClick={() => setOpen("payment")}>
              <Landmark aria-hidden />
              Enter a payment
            </Button>
            <Button variant="outline" onClick={() => setOpen("correction")}>Correction</Button>
            {!me.billing_elsewhere && <Button variant="outline" onClick={() => setOpen("limit")}>Credit limit</Button>}
          </>
        )}
      </PageHeader>
      <Loaded from={found}>
        {(wallet) => (
          <>
            {platform && owner.data?.parent && (
              <Hint>
                <p>
                  <LinkTo to="reseller" id={owner.data.parent}>{owner.data.parent_name}</LinkTo> keeps this wallet and enters its payments.
                </p>
              </Hint>
            )}
            <WalletFacts wallet={wallet} />
            <h2 className="text-lg font-semibold tracking-tight">Entries</h2>
            <EntryTable list={list} takeBack={keeper ? setOpen : undefined} />
            {(open === "payment" || open === "correction") && (
              <AdjustDialog wallet={wallet} what={open} close={close} done={() => changed(open === "payment" ? "The payment was entered." : "The correction was entered.")} />
            )}
            {open !== null && typeof open === "object" && (
              <AdjustDialog wallet={wallet} what="correction" reverses={open} close={close} done={() => {
                  changed("The payment was taken back.");
                  focusHeading();
                }} />
            )}
            {open === "limit" && (
              <FormDialog
                title={`Credit limit of ${wallet.reseller_name}`}
                submit="Set limit"
                close={close}
                action={async (data) => {
                  const next = await api("put", "/api/v1/wallets/{id}/credit-limit", {
                    path,
                    body: { credit_limit_minor: amount(data, "credit_limit_minor") },
                  });
                  found.set(next);
                  notify("The credit limit was set.");
                }}
              >
                {(fields) => (
                  <>
                    <p>How far the balance may fall below zero. A lower limit than what is already used only stops further orders and renewals.</p>
                    <MoneyField label="Credit limit" name="credit_limit_minor" defaultValue={rupees(wallet.credit_limit_minor)} hint="0 for none." error={fields.credit_limit_minor} required />
                  </>
                )}
              </FormDialog>
            )}
          </>
        )}
      </Loaded>
    </>
  );
}

/** Whom to pay if the wallet is kept by the reseller above. */
function PayTheSeller() {
  const seller = useApi("/api/v1/me/support");
  const contact = seller.data?.contact;
  return (
    <Hint>
      <p className="font-medium">How to add money</p>
      <p>
        {seller.data?.name ?? "Your provider"} keeps your wallet. Pay them directly, for example by bank transfer. They enter the payment,
        and it appears here.
      </p>
      {(contact?.email || contact?.phone) && (
        <p>
          {contact.email && <a className="link" href={`mailto:${contact.email}`}>{contact.email}</a>}
          {contact.email && contact.phone && " · "}
          {contact.phone && <a className="link" href={`tel:${contact.phone.replace(/[^\d+]/g, "")}`}>{contact.phone}</a>}
        </p>
      )}
    </Hint>
  );
}

function TopUpDialog({ id, close, done }: { id: string; close: () => void; done: () => void }) {
  const attempt = useAttempt();
  const [value, setValue] = useState<number | null>(null);
  return (
    <FormDialog
      title={value === null ? "Top up online" : `Pay ${money(value)}`}
      submit={value === null ? "Continue" : `Go on to pay ${money(value)}`}
      close={close}
      action={async (data) => {
        // First the amount, then its confirmation with the exact figure.
        if (value === null) {
          setValue(amount(data, "amount_minor"));
          return false;
        }
        const body = { amount_minor: value };
        try {
          await api("post", "/api/v1/wallets/{id}/top-ups", { path: { id }, body, idempotencyKey: attempt.keyFor(body) });
        } catch (error) {
          if (!(error instanceof ApiFailure && error.fields.amount_minor)) throw error;
          // Back to the field, or nobody would see what is wrong.
          setValue(null);
          throw wrong("amount_minor", `${money(value)} cannot be paid online. Enter at least ₹1, or a smaller amount if it is very large.`);
        }
        attempt.done();
        done();
      }}
    >
      {(fields) =>
        value === null ? (
          <MoneyField label="Amount" name="amount_minor" hint="What arrives in your wallet, tax included. At least ₹1." error={fields.amount_minor} required />
        ) : (
          <>
            <p>You get a page to pay {money(value)} online, with a card, UPI or net banking. The money is in your wallet once the payment has arrived.</p>
            <Button variant="outline" size="sm" onClick={() => setValue(null)}>Change the amount</Button>
          </>
        )
      }
    </FormDialog>
  );
}

/** The wallet of the reseller who is signed in. */
export function MyWallet({ company }: {
  /** Address of the page with the billing address, which is needed before the first payment. */
  company?: string;
}) {
  const me = useMe();
  const id = me.tenant.id ?? "";
  const path = { id };
  const online = Boolean(me.direct) && !me.billing_elsewhere;
  const requests = useOwnRequests({ wanted: online });
  const { open, paid, missed } = requests;
  const profile = useApi("/api/v1/billing-profiles/{id}", online ? { path } : null);
  const [asking, setAsking] = useState(false);
  const notify = useNotice();
  const pays = online && may(me, "billing:manage");
  const noAddress = pays && !profile.loading && !profile.error && !profile.data;
  return (
    <>
      <PageHeader title="Wallet" hint={me.billing_elsewhere ? "Your prepaid money from before." : "Your prepaid money. Subscriptions of your customers are paid from it."}>
        {pays && !noAddress && (
          <Button variant={open.length > 0 ? "outline" : "default"} onClick={() => setAsking(true)}>
            <PlusCircle aria-hidden />
            Top up
          </Button>
        )}
      </PageHeader>
      {me.direct === false && !me.billing_elsewhere && <PayTheSeller />}
      {noAddress && (
        <Hint tone="warning">
          <p>
            Before you can top up online, enter your billing address. Its state decides about the tax.{" "}
            {company && <Link href={company} className="link">Enter it now</Link>}
          </p>
        </Hint>
      )}
      {open.map((request) => (
        <PayBox key={request.id} payment={request} what="The money is in your wallet" />
      ))}
      {missed && (
        <Hint tone="warning">
          <p>
            {missedText(missed)} To add money, top up again.
            {missed.status === "failed" && " If this happens again, please contact support."}
          </p>
        </Hint>
      )}
      {/* Each payment that arrived changes the balance, so it is read again. */}
      <WalletNow key={paid} id={id} />
      {asking && (
        <TopUpDialog
          id={id}
          close={() => setAsking(false)}
          done={() => {
            void requests.reload();
            notify("The page to pay is being prepared.");
          }}
        />
      )}
    </>
  );
}

function WalletNow({ id }: { id: string }) {
  const path = { id };
  const found = useApi("/api/v1/wallets/{id}", { path });
  const list = useList("/api/v1/wallets/{id}/entries", {}, { path });
  return (
    <>
      <Loaded from={found}>{(wallet) => <WalletFacts wallet={wallet} />}</Loaded>
      <h2 className="text-lg font-semibold tracking-tight">Entries</h2>
      <EntryTable list={list} />
    </>
  );
}
