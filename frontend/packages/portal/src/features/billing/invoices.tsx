"use client";

import { Download } from "lucide-react";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { TextArea, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, DateFilter, FilterBar, SelectFilter, type Column } from "../../components/table";
import { Card, Facts, Loaded, PageHeader, Screen } from "../../components/ui";
import { api } from "../../lib/api";
import type { Document, DocumentDetail, DocumentItem, DocumentKind } from "../../lib/api-types";
import { date, money } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { usePageTitle } from "../../lib/page-title";
import { may } from "../../lib/roles";
import { ApiFailure, download, errorText } from "../../lib/session";
import { useApi, useAttempt, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { PartyLines } from "./billing-profile";
import { amount, Hint, MoneyField, period, rupees } from "./parts";

const KINDS: Record<DocumentKind, string> = {
  invoice: "Invoice",
  credit_note: "Credit note",
  receipt_voucher: "Receipt voucher",
  refund_voucher: "Refund voucher",
};
const month = new Intl.DateTimeFormat("en-IN", { month: "long", year: "numeric", timeZone: "UTC" });
export const monthName = (day: string) => month.format(new Date(`${day.slice(0, 7)}-01T00:00:00Z`));
const pause = (seconds: number) => new Promise((resolve) => setTimeout(resolve, seconds * 1000));

/** The file is written after the document, so the first tries can come too early. */
async function file(id: string) {
  for (let tries = 0; ; tries++) {
    try {
      return await download(`/api/v1/invoices/${id}/pdf`);
    } catch (error) {
      if (!(error instanceof ApiFailure && error.status === 503 && error.retryAfter) || tries === 3) throw error;
      await pause(Math.min(error.retryAfter, 10));
    }
  }
}

function PdfButton({ document: one, small }: { document: Document; small?: boolean }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  async function get() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await file(one.id);
    } catch (failure) {
      setError(errorText(failure));
    } finally {
      setBusy(false);
    }
  }
  return (
    <span className="inline-flex flex-col items-end gap-1">
      <button type="button" className={`btn btn-sm ${small ? "" : "btn-primary"}`} aria-label={`Download ${one.number} as PDF`} aria-disabled={busy} onClick={() => void get()}>
        {busy ? <span className="loading loading-spinner loading-xs" aria-hidden /> : <Download className="size-4" aria-hidden />}
        PDF
      </button>
      <span role="status" className={busy || error ? "max-w-56 text-right text-sm font-normal" : "sr-only"}>
        {busy ? (one.pdf_ready ? "Loading…" : "The file is being written…") : error && <span className="text-destructive">{error}</span>}
      </span>
    </span>
  );
}

/** Tax documents of the platform: all in scope, or those of one buyer. */
export function Invoices({ reseller, customer, section }: { reseller?: string; customer?: string; section?: boolean }) {
  const me = useMe();
  const filters = useFilters();
  const kind = filters.choice("kind", Object.keys(KINDS) as DocumentKind[]);
  const list = useList(
    "/api/v1/invoices",
    { reseller, customer, kind, from: filters.get("issued_from"), to: filters.get("issued_to") },
    { refresh: (rows) => (rows.some((row) => !row.pdf_ready) ? 5000 : null) },
  );
  const platform = me.tenant.kind === "platform";
  const filtered = kind || filters.get("issued_from") || filters.get("issued_to");
  const columns: Column<Document>[] = [
    {
      header: "Number",
      cell: (row) => (
        <>
          <LinkTo to="invoice" id={row.id}>{row.number}</LinkTo>
          <span className="block text-sm font-normal text-muted-foreground">
            {KINDS[row.kind]}
            {row.month && ` for ${monthName(row.month)}`}
            {row.corrects_number && ` for ${row.corrects_number}`}
          </span>
        </>
      ),
    },
    ...(platform && !reseller && !customer
      ? [{
          header: "Buyer",
          cell: (row: Document) => <LinkTo to={row.customer ? "customer" : "reseller"} id={row.customer ?? row.reseller}>{row.buyer.legal_name}</LinkTo>,
        }]
      : []),
    { header: "Date", cell: (row) => date(row.issued_on) },
    { header: "Total with tax", right: true, cell: (row) => money(row.total_minor) },
    { header: "File", actions: true, cell: (row) => <PdfButton document={row} small /> },
  ];
  return (
    <Screen
      section={section}
      title="Invoices"
      hint={platform ? "Invoices, credit notes and vouchers of the platform. They are written by themselves and never change." : "Invoices, credit notes and vouchers for what you paid."}
    >
      {!section && (
        <FilterBar>
          <SelectFilter filters={filters} name="kind" label="Kind" options={Object.entries(KINDS)} />
          <DateFilter filters={filters} name="issued_from" label="From" />
          <DateFilter filters={filters} name="issued_to" label="To" />
        </FilterBar>
      )}
      <DataTable
        list={list}
        label="Invoices"
        columns={columns}
        empty={
          filtered
            ? "No document matches these filters."
            : me.tenant.kind === "customer" || customer
              ? "No invoice yet. There is one for each payment."
              : "No invoice yet. There is one at the beginning of each month for the month before, and a voucher for each payment into the wallet."
        }
      />
    </Screen>
  );
}

/** The invoices of the customer who is signed in. */
export const MyInvoices = () => <Invoices />;

const tax = (row: Pick<DocumentItem, "cgst_minor" | "igst_minor" | "sgst_minor">) => row.cgst_minor + row.sgst_minor + row.igst_minor;

function CreditNote({ invoice, item, close, done }: { invoice: DocumentDetail; item: DocumentItem; close: () => void; done: (note: Document) => void }) {
  const attempt = useAttempt();
  return (
    <FormDialog
      title={`Credit note for ${invoice.number}`}
      submit="Issue credit note"
      danger
      close={close}
      action={async (data) => {
        const body = {
          invoice: invoice.id,
          item: item.position,
          net_minor: amount(data, "net_minor"),
          reason: text(data, "reason"),
        };
        const note = await api("post", "/api/v1/credit-notes", { body, idempotencyKey: attempt.keyFor(body) });
        attempt.done();
        done(note);
      }}
    >
      {(fields) => (
        <>
          <p>
            For “{item.description}” of {invoice.buyer.legal_name}.{" "}
            {invoice.reseller
              ? "The amount with tax is in its wallet at once."
              : "This only writes the document. Pay the money back at the payment provider as well."}{" "}
            A credit note cannot be changed or taken back.
          </p>
          <MoneyField label="Amount without tax" name="net_minor" defaultValue={rupees(item.net_minor)} hint={`At most ${money(item.net_minor)}, together with earlier credit notes. The tax is added.`} error={fields.net_minor} required />
          <TextArea label="Reason" name="reason" hint="It is printed on the credit note." error={fields.reason} maxLength={300} required />
        </>
      )}
    </FormDialog>
  );
}

export function InvoiceDetails({ id }: { id: string }) {
  const me = useMe();
  const links = useLinks();
  const found = useApi("/api/v1/invoices/{id}", { path: { id } }, (row) => (row.pdf_ready ? null : 5000));
  const [item, setItem] = useState<DocumentItem | null>(null);
  const [issued, setIssued] = useState<Document | null>(null);
  const notify = useNotice();
  const row = found.data;
  const credit = me.tenant.kind === "platform" && may(me, "billing:manage") && row?.kind === "invoice";
  const columns: Column<DocumentItem & { id: string }>[] = [
    {
      header: "What",
      cell: (one) => (
        <>
          {one.description}
          <span className="block text-sm font-normal text-muted-foreground">
            {one.period_start && one.period_end && `${period(one.period_start, one.period_end)} · `}SAC {one.sac}
          </span>
        </>
      ),
    },
    { header: "Without tax", right: true, cell: (one) => money(one.net_minor) },
    { header: "GST", right: true, cell: (one) => <span className="whitespace-nowrap">{money(tax(one))} ({one.tax_rate_bp / 100} %)</span> },
    { header: "With tax", right: true, cell: (one) => money(one.net_minor + tax(one)) },
    ...(credit
      ? [{
          header: "Actions",
          actions: true,
          cell: (one: DocumentItem) => (
            <button type="button" className="btn btn-ghost btn-sm" aria-label={`Credit note for ${one.description}`} onClick={() => setItem(one)}>
              Credit note
            </button>
          ),
        }]
      : []),
  ];
  const title = row ? `${KINDS[row.kind]} ${row.number}` : "Invoice";
  usePageTitle(title);
  return (
    <>
      <PageHeader title={title} back={links.invoices ? { href: links.invoices, label: "Invoices" } : undefined}>{row && <PdfButton document={row} />}</PageHeader>
      {issued && (
        <Hint>
          <p>
            <LinkTo to="invoice" id={issued.id}>Credit note {issued.number}</LinkTo> was issued.
          </p>
        </Hint>
      )}
      <Loaded from={found}>
        {(document) => (
          <>
            <Card>
              <Facts
                items={[
                  ["From", <PartyLines key="seller" party={document.seller} />],
                  ["To", <PartyLines key="buyer" party={document.buyer} />],
                  ["Date", date(document.issued_on)],
                  Boolean(document.month) && ["For", document.month && monthName(document.month)],
                  ["Place of supply", document.place_of_supply_name],
                  Boolean(document.corrects) && [
                    document.kind === "credit_note" ? "Corrects invoice" : "Takes back voucher",
                    <LinkTo key="corrects" to="invoice" id={document.corrects}>
                      {document.corrects_number}
                      {document.corrects_date && ` of ${date(document.corrects_date)}`}
                    </LinkTo>,
                  ],
                  Boolean(document.reason) && ["Reason", document.reason],
                ]}
              />
            </Card>
            <DataTable
              label="Items"
              columns={columns}
              empty="This document has no items."
              list={{
                rows: document.items.map((one) => ({ ...one, id: String(one.position) })),
                error: null,
                loading: false,
                more: null,
                loadingMore: false,
                reload: found.reload,
              }}
            />
            <Card title="Total">
              <dl className="ml-auto max-w-sm space-y-1 tabular-nums">
                {(
                  [
                    ["Without tax", document.net_minor],
                    ["CGST", document.cgst_minor],
                    ["SGST", document.sgst_minor],
                    ["IGST", document.igst_minor],
                  ] as const
                ).map(
                  ([label, value], index) =>
                    (index === 0 || value > 0) && (
                      <div key={label} className="flex justify-between gap-4">
                        <dt>{label}</dt>
                        <dd>{money(value)}</dd>
                      </div>
                    ),
                )}
                <div className="flex justify-between gap-4 border-t border-border pt-1 text-lg font-semibold">
                  <dt>Total</dt>
                  <dd>{money(document.total_minor)}</dd>
                </div>
              </dl>
              {document.advances.length > 0 && (
                <div className="mt-4 space-y-1 text-sm">
                  <p className="font-medium">Paid with these vouchers</p>
                  <ul>
                    {document.advances.map((advance) => (
                      <li key={advance.voucher}>
                        <LinkTo to="invoice" id={advance.voucher}>{advance.number}</LinkTo> of {date(advance.issued_on)}: {money(advance.amount_minor)}
                      </li>
                    ))}
                  </ul>
                </div>
              )}
            </Card>
            {item && (
              <CreditNote
                invoice={document}
                item={item}
                close={() => setItem(null)}
                done={(note) => {
                  setIssued(note);
                  notify(`Credit note ${note.number} was issued.`);
                }}
              />
            )}
          </>
        )}
      </Loaded>
    </>
  );
}
