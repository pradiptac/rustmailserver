"use client";

import { FilePlus } from "lucide-react";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, type Column } from "../../components/table";
import { Badge, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import type { TaxSettings as Settings } from "../../lib/api-types";
import { date } from "../../lib/format";
import { may } from "../../lib/roles";
import { ApiFailure } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { PartyFields, PartyLines, partyOf } from "./billing-profile";

const today = () => new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Kolkata" }).format(new Date());

/** Hundredths of a percent from "18" or "2.5". */
function rate(data: FormData) {
  const found = /^(\d{1,2})(?:\.(\d{1,2}))?$/.exec(text(data, "rate_bp").trim());
  if (!found) {
    const message = "Enter a rate such as 18 or 2.5.";
    throw new ApiFailure(0, "INVALID", message, { rate_bp: message });
  }
  return Number(found[1]) * 100 + Number((found[2] ?? "").padEnd(2, "0"));
}

/** Address and tax of the platform as a seller. */
export function TaxSettings() {
  const me = useMe();
  const list = useList("/api/v1/tax-settings");
  const [open, setOpen] = useState(false);
  const notify = useNotice();
  const latest = list.rows.find((row) => row.current) ?? list.rows[0];
  const columns: Column<Settings>[] = [
    {
      header: "From",
      cell: (row) => (
        <>
          <span className="whitespace-nowrap">{date(row.valid_from)}</span>
          {row.current && <span className="block"><Badge tone="success">Applies now</Badge></span>}
        </>
      ),
    },
    { header: "Seller", cell: (row) => <PartyLines party={row} /> },
    { header: "Tax", cell: (row) => (row.gstin ? `${row.rate_bp / 100} % GST` : "None, because there is no GSTIN") },
    { header: "Service code", cell: (row) => row.sac },
    { header: "Receipt vouchers", cell: (row) => (row.receipt_vouchers ? "Yes" : "No") },
  ];
  return (
    <>
      <PageHeader title="Tax settings" hint="Your company as it stands on invoices. Settings are never changed: a correction is a new entry, and existing documents stay as they are.">
        {may(me, "plans:manage") && (
          <button type="button" className="btn btn-primary btn-sm" onClick={() => setOpen(true)}>
            <FilePlus className="size-4" aria-hidden />
            New settings
          </button>
        )}
      </PageHeader>
      <DataTable list={list} label="Tax settings" columns={columns} empty="Nothing can be sold before these settings exist. Enter your company, its state and the tax." />
      {open && (
        <FormDialog
          title="New tax settings"
          submit="Save settings"
          close={() => setOpen(false)}
          action={async (data) => {
            await api("post", "/api/v1/tax-settings", {
              body: {
                ...partyOf(data),
                valid_from: text(data, "valid_from"),
                rate_bp: rate(data),
                sac: text(data, "sac").trim(),
                receipt_vouchers: data.has("receipt_vouchers"),
              },
            });
            void list.reload();
            notify("The tax settings were saved.");
          }}
        >
          {(fields) => (
            <>
              <Field label="Valid from" name="valid_from" type="date" min={today()} defaultValue={today()} hint="Today or later, in India. Of several for one day, the last one counts." error={fields.valid_from} required />
              <PartyFields party={latest} fields={fields} />
              <Field label="Tax rate in percent" name="rate_bp" inputMode="decimal" defaultValue={latest ? String(latest.rate_bp / 100) : "18"} hint="0 without a GSTIN." error={fields.rate_bp} required />
              <Field label="Service code (SAC)" name="sac" inputMode="numeric" defaultValue={latest?.sac ?? "998315"} hint="4 to 8 digits. Ask your accountant." error={fields.sac} required />
              <Checkbox label="Receipt vouchers" name="receipt_vouchers" defaultChecked={latest?.receipt_vouchers ?? true} hint="Resellers get one for each payment into their wallet." />
            </>
          )}
        </FormDialog>
      )}
    </>
  );
}
