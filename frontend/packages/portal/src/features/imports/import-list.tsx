"use client";

import { Plus } from "lucide-react";
import Link from "next/link";
import type { ComponentProps, ReactNode } from "react";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SelectFilter } from "../../components/table";
import { Screen } from "../../components/ui";
import { date, number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { buttonLook } from "../../ui/button";
import { useIsCustomer } from "../mail/parts";
import { Copied, ImportBadge, Name, STATE_OPTIONS } from "./parts";
import { tryingNow } from "./words";
import type { MailImport } from "../../lib/api-types";

const MOVING: readonly MailImport["state"][] = ["checking", "running", "finishing"];
/** Faster while somebody waits for the check. */
export const refreshOf = (rows: readonly Pick<MailImport, "state" | "counts">[]) =>
  rows.some((row) => tryingNow(row) > 0) ? 3000 : rows.some((row) => MOVING.includes(row.state) && row.state !== "checking") ? 15_000 : null;

/** All imports in reach, or only those of one customer as a part of its page. */
export function ImportList({ customer, section, above }: {
  customer?: string;
  section?: boolean;
  /** What concerns all imports, for the platform. */
  above?: ReactNode;
}) {
  const own = useIsCustomer();
  const me = useMe();
  const links = useLinks();
  const filters = useFilters();
  const manage = may(me, "mailboxes:manage", "domains:read");
  const name = section ? "import-state" : "state";
  const state = filters.choice(name, STATE_OPTIONS.map(([value]) => value) as MailImport["state"][]);
  const microsoft = useApi("/api/v1/import-providers").data?.some((one) => one.sign_in === "microsoft" && one.available);
  const list = useList("/api/v1/imports", { customer, state }, { refresh: refreshOf });
  return (
    <Screen
      title="Bring old mail"
      section={section}
      hint={
        own
          ? "Copies mail and folders from your old provider into the mailboxes here."
          : "Copies mail and folders from old providers into the mailboxes of your customers."
      }
      actions={manage && links.newImport && (
        <Link href={links.newImport()} className={buttonLook({ variant: section ? "outline" : "default" })}>
          <Plus aria-hidden />
          New import
        </Link>
      )}
    >
      {!section && <FromMicrosoft />}
      {above}
      <FilterBar><SelectFilter filters={filters} name={name} label="Status" options={STATE_OPTIONS} /></FilterBar>
      <ImportTable
        list={list}
        customers={!own && !customer}
        empty={
          state
            ? "No import has this status."
            : `Nothing was brought here yet. An import works with Google, ${microsoft ? "Microsoft 365, " : ""}Zoho, GoDaddy and every provider with IMAP or POP3.${manage ? " First create the new mailboxes, then start one." : ""}`
        }
      />
    </Screen>
  );
}

export function ImportTable({ list, customers, empty, bare }: {
  list: ComponentProps<typeof DataTable<MailImport>>["list"];
  customers: boolean;
  empty: string;
  /** Inside a `Card`. */
  bare?: boolean;
}) {
  return (
    <DataTable<MailImport>
      list={list}
      bare={bare}
      label="Imports of old mail"
      empty={empty}
      columns={[
        {
          header: "Into the domain",
          cell: (row) => (
            <>
              <LinkTo to="import" id={row.id}><Name>{row.domain_name}</Name></LinkTo>
              <span className="block font-normal text-muted-foreground">from <Name>{row.host}</Name></span>
              <span className="block font-normal text-muted-foreground">since {date(row.created_at)}</span>
            </>
          ),
        },
        customers && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
        {
          header: "Mailboxes",
          cell: ({ counts }) => (
            <>
              {number(counts.mailboxes)}
              {counts.problems > 0 && <span className="block text-warning-foreground">{number(counts.problems)} with a problem</span>}
            </>
          ),
        },
        {
          header: "Messages",
          cell: ({ counts, state }) =>
            state === "checking" ? "–" : <Copied here={Math.min(counts.copied_messages + counts.known_messages, counts.found_messages)} total={counts.found_messages} label="Copied messages" />,
        },
        { header: "Status", cell: (row) => <ImportBadge item={row} /> },
      ]}
    />
  );
}

const ANSWERS = ["connected", "refused", "expired"] as const;

/** Microsoft sends the browser back here. */
function FromMicrosoft() {
  const links = useLinks();
  const answer = useFilters().choice("microsoft", ANSWERS);
  if (!answer) return null;
  const again = links.newImport && (
    <Link href={`${links.newImport()}?provider=microsoft`} className={buttonLook({ size: "sm", variant: answer === "connected" ? "default" : "outline" })}>
      {answer === "connected" ? "Choose the mailboxes" : "Try again"}
    </Link>
  );
  if (answer === "connected") {
    return <Alert role="status" tone="success" action={again}>Microsoft 365 is connected. If the page of your import is still open in another tab, go on there.</Alert>;
  }
  return (
    <Alert role="alert" tone="warning" action={again}>
      {answer === "expired"
        ? "The link to Microsoft was too old or was used already. Connect once more."
        : "Microsoft 365 is not connected: nobody accepted, or the person is not an administrator there."}
    </Alert>
  );
}
