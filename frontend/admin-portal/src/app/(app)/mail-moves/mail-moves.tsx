"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { FilterBar, SearchFilter, SelectFilter } from "@resellermail/portal/components/table";
import { PageHeader } from "@resellermail/portal/components/ui";
import { may } from "@resellermail/portal/lib/roles";
import { useApi } from "@resellermail/portal/lib/use-api";
import { useFilters } from "@resellermail/portal/lib/use-filters";
import { ArrowRightLeft } from "lucide-react";
import { useState } from "react";
import { MovesTable, useMoves } from "./moves-table";
import { waitingFor, WorkerHelp } from "./parts";
import { PlanMove } from "./plan-move";
import { MOVE_STATUS, STATUSES } from "./states";

const ID = /^[0-9a-f-]{36}$/;

export function MailMoves() {
  const manage = may(useMe(), "mail-nodes:manage");
  const filters = useFilters();
  const [planning, setPlanning] = useState(false);
  const nodes = useApi("/api/v1/mail-nodes");
  // From the address, which can contain anything.
  const id = (name: string) => [filters.get(name)].find((value) => value && ID.test(value));
  const domain = id("domain");
  const list = useMoves({ search: filters.get("search"), status: filters.choice("status", STATUSES), node: id("node"), domain });
  const filtered = filters.get("search") ?? filters.get("status") ?? filters.get("node") ?? domain;
  return (
    <>
      <PageHeader title="Moves" hint="Domains that go from one mail server to another. Their owners change nothing in their DNS. They have an announced break of up to an hour, and create new app passwords afterwards.">
        {manage && (
          <button type="button" className="btn btn-primary btn-sm" onClick={() => setPlanning(true)}>
            <ArrowRightLeft className="size-4" aria-hidden />
            Plan a move
          </button>
        )}
      </PageHeader>
      <FilterBar>
        <SearchFilter filters={filters} label="Search domains" />
        <SelectFilter filters={filters} name="status" label="Status" options={STATUSES.map((status) => [status, MOVE_STATUS[status][1]])} />
        <SelectFilter filters={filters} name="node" label="Server" options={(nodes.data ?? []).map((node) => [node.id, node.name])} />
        {domain && (
          <button type="button" className="btn btn-sm" onClick={() => filters.set("domain", "")}>Show all domains</button>
        )}
      </FilterBar>
      <MovesTable
        list={list}
        empty={
          filtered
            ? "No move matches these filters."
            : "No domain was moved yet. Plan a move to bring a domain to another server, or empty a whole server on its page under “Mail servers”."
        }
      />
      {manage && !list.loading && waitingFor(list.rows) === 0 && <WorkerHelp />}
      {planning && <PlanMove close={() => setPlanning(false)} />}
    </>
  );
}
