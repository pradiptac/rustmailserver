"use client";

import Link from "next/link";
import { DataTable, FilterBar, SearchFilter } from "../../components/table";
import { Screen } from "../../components/ui";
import type { Alias } from "../../lib/api-types";
import { LinkTo, useLinks } from "../../lib/links";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { useIsCustomer, type Within } from "./parts";

export function AliasList({ customer, reseller, domain, section }: Within) {
  const own = useIsCustomer();
  const links = useLinks();
  const filters = useFilters();
  const name = section ? "alias-search" : "search";
  const list = useList("/api/v1/aliases", { customer, reseller, domain, search: filters.get(name) });
  return (
    <Screen
      title="Aliases"
      hint="An alias is a further address of a mailbox: mail to it arrives there, and its owner can send from it. Aliases are added and removed at their mailbox."
      section={section}
    >
      <FilterBar>
        <SearchFilter filters={filters} name={name} label="Search aliases" />
      </FilterBar>
      <DataTable<Alias>
        list={list}
        label="Aliases"
        columns={[
          { header: "Alias", cell: (row) => row.address },
          { header: "Delivers to", cell: (row) => <LinkTo to="mailbox" id={row.mailbox}>{row.mailbox_address}</LinkTo> },
          !own && !customer && { header: "Customer", cell: (row) => <LinkTo to="customer" id={row.customer}>{row.customer_name}</LinkTo> },
        ]}
        empty={
          filters.get(name) ? (
            <p>No alias matches this search.</p>
          ) : (
            <p>
              There is no alias yet. Open a {links.mailboxes ? <Link href={links.mailboxes} className="link">mailbox</Link> : "mailbox"} to add
              one, for example info@ or orders@ for a mailbox that exists already.
            </p>
          )
        }
      />
    </Screen>
  );
}
