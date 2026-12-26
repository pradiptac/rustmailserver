"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { TextArea, optional } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, DateFilter, FilterBar, SelectFilter, type Column } from "../../components/table";
import { PageHeader, Screen, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import type { Payment, PaymentRequest, Refund } from "../../lib/api-types";
import { dateTime, money } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { may } from "../../lib/roles";
import { useAttempt, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { known, MoneyField, optionalAmount, options, OUTCOME, PURPOSE, REQUEST_STATUS } from "./parts";

const REFUND: Record<Refund["status"], string> = {
  requested: "being paid back",
  pending: "being paid back",
  done: "paid back",
  refused: "refund refused",
};

/** Nothing below may be paid back twice: what is on its way counts. */
const left = (payment: Payment) =>
  payment.amount_minor - payment.refunds.filter((refund) => refund.status !== "refused").reduce((sum, refund) => sum + refund.amount_minor, 0);

function RefundDialog({ payment, close, done }: { payment: Payment; close: () => void; done: () => void }) {
  const attempt = useAttempt();
  return (
    <FormDialog
      title={`Pay back ${payment.payer_name ?? "this payment"}`}
      submit="Pay back"
      danger
      close={close}
      action={async (data) => {
        const body = { amount_minor: optionalAmount(data, "amount_minor"), note: optional(data, "note") };
        await api("post", "/api/v1/payments/{id}/refund", {
          path: { id: payment.id },
          body,
          idempotencyKey: attempt.keyFor([payment.id, body]),
        });
        attempt.done();
        done();
      }}
    >
      {(fields) => (
        <>
          <p>
            The payment of {money(payment.amount_minor)} arrived on {dateTime(payment.created_at)}; {money(left(payment))} of it can still be
            paid back, as far as the money is still in the wallet. The amount leaves the wallet at once. If the payment provider refuses, it
            returns.
          </p>
          <MoneyField label="Amount" name="amount_minor" hint="Leave it empty for everything that is left." error={fields.amount_minor} />
          <TextArea label="Note (optional)" name="note" hint="Only the platform sees it." error={fields.note} maxLength={500} />
        </>
      )}
    </FormDialog>
  );
}

/** A day of the filter as a moment: from its beginning here, or until its end. */
const moment = (day: string | undefined, end = false) => {
  if (!day || !/^\d{4}-\d{2}-\d{2}$/.test(day)) return undefined;
  const at = new Date(`${day}T00:00:00`);
  if (end) at.setDate(at.getDate() + 1);
  return at.toISOString();
};

/** Online payments that arrived. */
export function Payments({ reseller, customer, section }: { reseller?: string; customer?: string; section?: boolean }) {
  const me = useMe();
  const filters = useFilters();
  const outcome = filters.choice("outcome", known(OUTCOME));
  const list = useList(
    "/api/v1/payments",
    { reseller, customer, outcome, from: moment(filters.get("paid_from")), to: moment(filters.get("paid_to"), true) },
    { refresh: (rows) => (rows.some((row) => row.refunds.some((refund) => refund.status === "requested" || refund.status === "pending")) ? 5000 : null) },
  );
  const [open, setOpen] = useState<Payment | null>(null);
  const notify = useNotice();
  const refunds = me.tenant.kind === "platform" && may(me, "wallets:manage");
  const filtered = outcome || filters.get("paid_from") || filters.get("paid_to");
  const columns: Column<Payment>[] = [
    { header: "Date", cell: (row) => <span className="font-normal">{dateTime(row.created_at)}</span> },
    ...(reseller || customer
      ? []
      : [{
          header: "From",
          cell: (row: Payment) =>
            row.payer_name ? <LinkTo to={row.customer ? "customer" : "reseller"} id={row.customer ?? row.reseller}>{row.payer_name}</LinkTo> : "Not known",
        }]),
    {
      header: "For",
      cell: (row) => (
        <>
          {row.description ?? (row.purpose ? PURPOSE[row.purpose] : "Not known")}
          <span className="block text-sm break-all text-muted-foreground">{row.provider_payment_id}</span>
        </>
      ),
    },
    {
      header: "Amount",
      right: true,
      cell: (row) => (
        <>
          {money(row.amount_minor)}
          {row.refunds.map((refund) => (
            <span key={refund.id} className="block text-sm whitespace-nowrap text-muted-foreground">
              {money(refund.amount_minor)} {REFUND[refund.status]}
            </span>
          ))}
        </>
      ),
    },
    { header: "Result", cell: (row) => <StatusBadge value={row.outcome} map={OUTCOME} /> },
    ...(refunds
      ? [{
          header: "Actions",
          actions: true,
          cell: (row: Payment) =>
            row.purpose === "top_up" && row.outcome === "applied" && left(row) > 0 ? (
              <Button variant="outline" size="sm" aria-label={`Pay back the payment of ${row.payer_name ?? "somebody"}`} onClick={() => setOpen(row)}>
                Pay back
              </Button>
            ) : (
              ""
            ),
        }]
      : []),
  ];
  return (
    <Screen section={section} title={section ? "Online payments" : "Payments"} hint={me.tenant.kind === "customer" ? "What you paid. Money that came too late is paid back." : me.opened ? "What the customer paid online." : "Money that arrived online. Bank transfers are entered in the wallet of the reseller."}>
      {!section && (
        <FilterBar>
          <SelectFilter filters={filters} name="outcome" label="Result" options={options(OUTCOME)} />
          <DateFilter filters={filters} name="paid_from" label="From" />
          <DateFilter filters={filters} name="paid_to" label="To" />
        </FilterBar>
      )}
      <DataTable
        list={list}
        label="Online payments"
        columns={columns}
        empty={filtered ? "No payment matches these filters." : me.tenant.kind === "customer" || me.opened ? "Nothing was paid online yet." : "Nothing was paid online yet. Top-ups and payments of direct customers appear here."}
      />
      {open && (
        <RefundDialog
          payment={open}
          close={() => setOpen(null)}
          done={() => {
            void list.reload();
            notify("The refund was requested.");
          }}
        />
      )}
    </Screen>
  );
}

/** What buyers were asked to pay online. */
export function PaymentRequests() {
  const { opened } = useMe();
  const filters = useFilters();
  const status = filters.choice("request_status", known(REQUEST_STATUS));
  const list = useList(
    "/api/v1/payment-requests",
    { status },
    { refresh: (rows) => (rows.some((row) => row.status === "creating" || row.status === "cancelling") ? 5000 : null) },
  );
  const columns: Column<PaymentRequest>[] = [
    { header: "Date", cell: (row) => <span className="font-normal">{dateTime(row.created_at)}</span> },
    { header: "To", cell: (row) => <LinkTo to={row.customer ? "customer" : "reseller"} id={row.customer ?? row.reseller}>{row.payer_name}</LinkTo> },
    {
      header: "For",
      cell: (row) => (
        <>
          {row.description}
          {row.description !== PURPOSE[row.purpose] && <span className="block text-sm text-muted-foreground">{PURPOSE[row.purpose]}</span>}
        </>
      ),
    },
    { header: "Amount", right: true, cell: (row) => money(row.amount_minor) },
    {
      header: "Status",
      cell: (row) => (
        <>
          <StatusBadge value={row.status} map={REQUEST_STATUS} />
          {(row.status === "open" || row.paid_at) && (
            <span className="block text-sm text-muted-foreground">{row.paid_at ? dateTime(row.paid_at) : `until ${dateTime(row.expires_at)}`}</span>
          )}
        </>
      ),
    },
  ];
  return (
    <>
      <PageHeader title="Payment requests" hint={`What ${opened ? "the customer was" : "resellers and direct customers were"} asked to pay online.`} />
      <FilterBar>
        <SelectFilter filters={filters} name="request_status" label="Status" options={options(REQUEST_STATUS)} />
      </FilterBar>
      <DataTable
        list={list}
        label="Payment requests"
        columns={columns}
        empty={status ? "No request has this status." : opened ? "The customer was not asked to pay online yet." : "Nobody was asked to pay online yet. An online order or top-up creates a request."}
      />
    </>
  );
}
