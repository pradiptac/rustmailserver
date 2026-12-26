"use client";

import { DataTable, FilterBar, SelectFilter } from "@resellermail/portal/components/table";
import { Loaded, PageHeader, Screen, StatusBadge } from "@resellermail/portal/components/ui";
import type { ServiceAlert } from "@resellermail/portal/lib/api-types";
import { dateTime } from "@resellermail/portal/lib/format";
import { useApi, useList } from "@resellermail/portal/lib/use-api";
import { useFilters } from "@resellermail/portal/lib/use-filters";
import { NativeSelect } from "@resellermail/portal/ui/input";
import { useId } from "react";
import { MonitoringOff, NoAlarm } from "../monitoring/parts";
import { ALARMS } from "./names";
import { OpenAlarms, SEVERITIES, useOpenAlarms } from "./parts";

const SEVERITY = ["urgent", "important"] as const;

/** How long it was on: 5 minutes, 3 hours. */
function lasted({ started_at, resolved_at }: ServiceAlert) {
  if (!resolved_at) return null;
  const minutes = (Date.parse(resolved_at) - Date.parse(started_at)) / 60_000;
  const [value, unit] = minutes < 90 ? [minutes, "minute"] : minutes < 48 * 60 ? [minutes / 60, "hour"] : [minutes / 1440, "day"];
  return minutes < 1 ? "Under a minute" : new Intl.NumberFormat("en-IN", { style: "unit", unit, unitDisplay: "long", maximumFractionDigits: 0 }).format(value);
}

function History() {
  const id = useId();
  const filters = useFilters();
  const wanted = filters.get("name");
  const name = ALARMS.some(([, names]) => wanted && wanted in names) ? wanted : undefined;
  const severity = filters.choice("severity", SEVERITY);
  const list = useList("/api/v1/service-alerts", { state: "over", severity, name }, { refresh: () => 60_000 });
  return (
    <Screen title="Past alarms" section>
      <FilterBar>
        <SelectFilter filters={filters} name="severity" label="Severity" options={SEVERITY.map((value) => [value, SEVERITIES[value][1]])} />
        <div>
          <label htmlFor={id} className="sr-only">Alarm</label>
          <NativeSelect id={id} look="sm" className="w-auto max-w-full" value={name ?? ""} onChange={(event) => filters.set("name", event.target.value)}>
            <option value="">Alarm: all</option>
            {ALARMS.map(([group, names]) => (
              <optgroup key={group} label={group}>
                {Object.entries(names).map(([value, text]) => <option key={value} value={value}>{text}</option>)}
              </optgroup>
            ))}
          </NativeSelect>
        </div>
      </FilterBar>
      <DataTable
        list={list}
        label="Alarms that are over"
        empty={name || severity ? "No alarm of this kind is over." : "No alarm is over yet. Alarms stay here for a year."}
        columns={[
          { header: "What was wrong", cell: (row) => row.summary },
          { header: "Severity", cell: (row) => <StatusBadge value={row.severity} map={SEVERITIES} /> },
          { header: "Began", cell: (row) => <span className="whitespace-nowrap">{dateTime(row.started_at)}</span> },
          {
            header: "Ended",
            cell: (row) => row.end_unknown ? (
              <>
                Not known
                {row.resolved_at && <span className="block text-sm text-muted-foreground">Last seen {dateTime(row.resolved_at)}. Nobody reported the end.</span>}
              </>
            ) : row.resolved_at && <span className="whitespace-nowrap">{dateTime(row.resolved_at)}</span>,
          },
          { header: "Lasted", cell: (row) => row.end_unknown ? `At least ${lasted(row)?.toLowerCase()}` : lasted(row) },
        ]}
      />
    </Screen>
  );
}

export function Alarms() {
  const open = useOpenAlarms();
  // An empty list only means something while somebody is watching.
  const monitoring = useApi("/api/v1/monitoring/figures", {}, () => 60_000);
  return (
    <>
      <PageHeader title="Alarms" hint="What is wrong with the platform and its servers. Urgent alarms are sent by email and Telegram, important ones by email." />
      {monitoring.data?.available === false && <MonitoringOff />}
      <Screen title="Open" section>
        <Loaded from={open}>
          {(alarms) => alarms.length > 0 ? <OpenAlarms alarms={alarms} /> : <NoAlarm watched={monitoring.data?.available} />}
        </Loaded>
      </Screen>
      <History />
    </>
  );
}
