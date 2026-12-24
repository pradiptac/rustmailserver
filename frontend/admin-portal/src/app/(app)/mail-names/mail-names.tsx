"use client";

import { FilterBar, SearchFilter } from "@resellermail/portal/components/table";
import { Badge, Card, Facts, LoadError, Loading, PageHeader } from "@resellermail/portal/components/ui";
import { CopyValue } from "@resellermail/portal/features/mail/parts";
import type { MailNames as Names } from "@resellermail/portal/lib/api-types";
import { ago, number, words } from "@resellermail/portal/lib/format";
import { useList } from "@resellermail/portal/lib/use-api";
import { useFilters } from "@resellermail/portal/lib/use-filters";
import Link from "next/link";
import { useState } from "react";
import { NameEntries } from "./entries";

const refresh = () => 30_000;
/** The worker looks every few seconds. */
const SILENT = 5 * 60_000;

const FAILURES: Record<string, string> = {
  unauthorized: "Cloudflare does not accept the key. Make a new one, and enter it in the settings.",
  forbidden: "The key may not change this zone. It needs “Zone: Read” and “DNS: Edit”.",
  zone_not_found: "Cloudflare does not know this zone, or the key is not for it.",
  rate_limited: "Cloudflare asked to wait because of too many requests.",
  unavailable: "Cloudflare did not answer.",
  changed: "Somebody changed the entries at the same time.",
  refused: "Cloudflare refused some entries. See below which.",
};

export function MailNames() {
  const filters = useFilters();
  const search = filters.get("search");
  const all = useList("/api/v1/mail-names", { search }, { refresh });
  const zone = all.whole;
  return (
    <>
      <PageHeader
        title="DNS entries"
        hint="Each domain has a permanent mail name in a DNS zone of the platform. When a domain moves to another server, only the entry here changes, and nothing for the customer."
      />
      {!zone ? (
        all.error ? <LoadError error={all.error} retry={all.reload} /> : <Loading />
      ) : !zone.zone && zone.total === 0 ? (
        <NoZone />
      ) : (
        <>
          <Zone of={zone} />
          <FilterBar>
            <SearchFilter filters={filters} label="Search names and domains" />
          </FilterBar>
          {zone.problems > 0 && <Problems search={search} byHand={!zone.automatic} />}
          <section className="space-y-4">
            <h2 className="text-lg font-semibold">All entries</h2>
            <NameEntries
              list={all}
              byHand={!zone.automatic}
              label="All entries"
              empty={search ? `No entry with “${search}”.` : "There is no entry yet. They appear when the first domain is on a mail server with a public address."}
            />
          </section>
        </>
      )}
    </>
  );
}

function NoZone() {
  return (
    <Card title="No DNS zone yet">
      <div className="max-w-prose space-y-4">
        <p>
          Customers now publish the name of their mail server in their DNS. If a domain had to go to another server, each customer would have
          to change that. So domains cannot move yet.
        </p>
        <p>
          With a zone of the platform, every domain gets a permanent name in it, such as <code className="font-mono text-sm break-all">k7f3qabcde.mailzone.example</code>.
          Customers publish this name once and never change it again.
        </p>
        <p>
          Use a domain that serves nothing else, and that nobody wants to give up later. Enter it in the settings of the API and of the
          provisioning worker, then restart both:
        </p>
        <CopyValue label="Setting for the zone" value="RM__MAIL_NAMES__ZONE" hint="Such as mailzone.example, in lower case." />
        <CopyValue
          label="Setting for the key of Cloudflare (optional)"
          value="RM__MAIL_NAMES__CLOUDFLARE_TOKEN"
          hint="Only for the provisioning worker. With it the platform writes the entries itself. Without it, this page shows what to enter by hand."
        />
        <p>
          Before that, enter the public addresses of all <Link href="/mail-nodes" className="link">mail servers</Link>.
        </p>
      </div>
    </Card>
  );
}

function Zone({ of }: { of: Names }) {
  const [opened] = useState(() => Date.now());
  const silent = of.last_run_at && opened - new Date(of.last_run_at).getTime() > SILENT;
  return (
    <>
      {!of.zone && (
        <p className="alert alert-soft alert-warning block">
          The zone was taken out of the settings. The entries below are left over; customers who still use these names need them.
        </p>
      )}
      {silent && (
        <p className="alert alert-soft alert-warning block">
          The entries were last worked out {ago(of.last_run_at ?? "")}. Look whether the provisioning worker runs.
        </p>
      )}
      {of.last_error && (
        <p role="status" className="alert alert-soft alert-error block">
          Writing at Cloudflare failed. {FAILURES[of.last_error] ?? `The reason: ${words(of.last_error).toLowerCase()}.`} It is tried again by
          itself. Mail works as before, but new and moved domains wait.
        </p>
      )}
      {of.nodes_without_address.length > 0 && (
        <p className="alert alert-soft alert-warning block">
          Without a public address: {of.nodes_without_address.join(", ")}. Domains there get no permanent name. Enter the address on the page
          of the <Link href="/mail-nodes" className="link">mail server</Link>.
        </p>
      )}
      <Card
        title={of.zone ?? "No zone"}
        action={<Badge tone={of.automatic ? "success" : "info"}>{of.automatic ? "Written by the platform" : "Made by hand"}</Badge>}
      >
        <Facts items={[
          ["Entries", number(of.total)],
          ["Not right, or not checked yet", number(of.problems)],
          of.automatic && ["Last written at Cloudflare", of.last_success_at ? ago(of.last_success_at) : "Never"],
          of.automatic && ["Whole zone compared", of.compared_at ? ago(of.compared_at) : "Never"],
          of.unknown_entries > 0 && ["Entries at Cloudflare that the platform does not know", `${number(of.unknown_entries)}. It leaves them alone.`],
        ]} />
        {!of.automatic && (
          <p className="mt-4 max-w-prose">
            The platform has no key for this zone, so a person makes the entries exactly as they are listed below. <strong>After a domain has
            moved, its entry must be changed right away:</strong> until then it leads to the old server. The platform checks all entries
            regularly.
          </p>
        )}
      </Card>
    </>
  );
}

function Problems({ search, byHand }: { search?: string; byHand: boolean }) {
  const list = useList("/api/v1/mail-names", { search, problems: true }, { refresh });
  // Also while a search finds none of them.
  if (!list.loading && !list.error && list.rows.length === 0) return null;
  return (
    <section className="space-y-4">
      <h2 className="text-lg font-semibold">{byHand ? "To do" : "Not right yet"}</h2>
      <NameEntries list={list} byHand={byHand} label={byHand ? "Entries to do" : "Entries that are not right yet"} />
    </section>
  );
}
