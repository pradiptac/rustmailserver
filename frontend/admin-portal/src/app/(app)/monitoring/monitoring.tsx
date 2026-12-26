"use client";

import { amount, Chart } from "@resellermail/portal/components/chart";
import { Loaded, PageHeader, Screen } from "@resellermail/portal/components/ui";
import type { Figure, FigureRange, FigureUnit } from "@resellermail/portal/lib/api-types";
import { words } from "@resellermail/portal/lib/format";
import { useApi } from "@resellermail/portal/lib/use-api";
import { useFilters } from "@resellermail/portal/lib/use-filters";
import { NativeSelect } from "@resellermail/portal/ui/input";
import Link from "next/link";
import { useId } from "react";
import { OpenAlarms, useOpenAlarms } from "../alarms/parts";
import { MonitoringOff, NoAlarm } from "./parts";

const RANGES: Record<FigureRange, string> = { "24h": "Last 24 hours", "7d": "Last 7 days", "30d": "Last 30 days" };
const UNITS: Record<FigureUnit, string> = {
  messages: "Messages",
  messages_per_hour: "Messages per hour",
  attempts_per_hour: "Attempts per hour",
  percent: "",
  requests_per_minute: "Requests per minute",
};

type Look = { title: string; hint: string };
const PARTS: readonly (readonly [title: string, figures: Readonly<Record<string, Look>>])[] = [
  ["Mail", {
    mail_queue: { title: "Waiting mail", hint: "cannot be delivered yet" },
    mail_delivered: { title: "Delivered mail", hint: "" },
    mail_refused: { title: "Refused mail", hint: "mostly spam and unknown addresses" },
    mail_sign_ins_failed: { title: "Failed sign-ins to mailboxes", hint: "many at once can be an attack" },
  }],
  ["Servers and databases", {
    cpu: { title: "Processor in use", hint: "Of all cores of a machine" },
    memory: { title: "Memory in use", hint: "Of all memory of a machine" },
    disk: { title: "Disk in use", hint: "The fullest disk of a machine" },
    database_connections: { title: "Connections to the databases", hint: "Of the most that each allows" },
  }],
  ["Portals and API", {
    api_requests: { title: "Requests to the API", hint: "" },
    api_errors: { title: "Requests that failed", hint: "through a fault of ours" },
  }],
];
const KNOWN = PARTS.flatMap(([, figures]) => Object.keys(figures));

function FigureChart({ figure, look, times }: { figure: Figure; look: Look | undefined; times: string[] }) {
  const percent = figure.unit === "percent";
  return (
    <div className="min-w-0 p-5 not-first:border-t lg:nth-2:border-t-0 lg:even:border-l">
      <Chart
        title={look?.title ?? words(figure.name)}
        unit={[UNITS[figure.unit], look?.hint].filter(Boolean).join(", ")}
        times={times}
        lines={figure.lines}
        max={percent ? 100 : undefined}
        format={percent ? (value) => `${amount(value)}%` : amount}
        latest="now"
        // A mail server begins to count something when it happens for the first time.
        empty={figure.unit.endsWith("_per_hour") ? "There was none in this time, or nothing was measured." : undefined}
      />
    </div>
  );
}

function Period() {
  const id = useId();
  const { choice, set } = useFilters();
  return (
    <div className="flex items-center gap-2 text-sm">
      <label htmlFor={id} className="text-muted-foreground">Period</label>
      <NativeSelect id={id} className="w-auto" value={choice("range", RANGE) ?? "24h"} onChange={(event) => set("range", event.target.value)}>
        {RANGE.map((value) => <option key={value} value={value}>{RANGES[value]}</option>)}
      </NativeSelect>
    </div>
  );
}
const RANGE = Object.keys(RANGES) as FigureRange[];

export function Monitoring() {
  const range = useFilters().choice("range", RANGE) ?? "24h";
  const figures = useApi("/api/v1/monitoring/figures", { query: { range } }, () => 60_000);
  const alarms = useOpenAlarms();
  return (
    <>
      <PageHeader title="Monitoring" hint="How the platform and its servers are doing. All times are those of your browser.">
        {figures.data?.available !== false && <Period />}
      </PageHeader>
      {figures.data?.available === false && <MonitoringOff />}
      <Screen title="Out of order now" section actions={<Link href="/alarms" className="link text-sm">All alarms</Link>}>
        <Loaded from={alarms}>
          {(open) => open.length > 0 ? <OpenAlarms alarms={open} /> : <NoAlarm watched={figures.data?.available} />}
        </Loaded>
      </Screen>
      <Loaded from={figures}>
        {({ available, figures: all, from, step_seconds }) => {
          if (!available) return null;
          const count = Math.max(0, ...all.flatMap(({ lines }) => lines?.map(({ values }) => values.length) ?? []));
          const times = Array.from({ length: count }, (_, index) => new Date(Date.parse(from) + index * step_seconds * 1000).toISOString());
          const other = all.filter(({ name }) => !KNOWN.includes(name));
          return [...PARTS.map(([title, looks]) => ({ title, looks, shown: all.filter(({ name }) => name in looks) })), { title: "More", looks: {} as Record<string, Look>, shown: other }]
            .filter(({ shown }) => shown.length > 0)
            .map(({ title, looks, shown }) => (
              <Screen key={title} title={title} section>
                <div className="grid rounded-xl border bg-card lg:grid-cols-2">
                  {shown.map((figure) => <FigureChart key={figure.name} figure={figure} look={looks[figure.name]} times={times} />)}
                </div>
              </Screen>
            ));
        }}
      </Loaded>
    </>
  );
}
