"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { Badge, type Tone } from "@resellermail/portal/components/ui";
import type { AlertSeverity, ServiceAlert } from "@resellermail/portal/lib/api-types";
import { ago, dateTime } from "@resellermail/portal/lib/format";
import { may } from "@resellermail/portal/lib/roles";
import { useApi } from "@resellermail/portal/lib/use-api";
import { CircleAlert, CircleX } from "lucide-react";

export const SEVERITIES: Record<AlertSeverity, readonly [Tone, string]> = {
  urgent: ["error", "Urgent"],
  important: ["warning", "Important"],
};

/** What is wrong now, urgent alarms first. Waits for ever for who may not see alarms. */
export function useOpenAlarms() {
  const allowed = may(useMe(), "monitoring:read");
  const read = useApi("/api/v1/service-alerts", allowed ? { query: { state: "open", limit: 200 } } : null, () => 30_000);
  const urgent = read.data?.filter(({ severity }) => severity === "urgent");
  const important = read.data?.filter(({ severity }) => severity !== "urgent");
  return { ...read, allowed, data: urgent && important && [...urgent, ...important] };
}

export function AlarmIcon({ severity }: { severity: AlertSeverity }) {
  return severity === "urgent"
    ? <CircleX className="size-5 shrink-0 text-destructive" aria-hidden />
    : <CircleAlert className="size-5 shrink-0 text-warning-foreground" aria-hidden />;
}

export function OpenAlarms({ alarms }: { alarms: ServiceAlert[] }) {
  return (
    <ul className="divide-y divide-border rounded-xl border border-border bg-card">
      {alarms.map((alarm) => (
        <li key={alarm.id} className="flex gap-3 p-4 sm:px-5">
          <AlarmIcon severity={alarm.severity} />
          <div className="min-w-0 flex-1 space-y-1">
            <p className="flex flex-wrap items-center gap-x-3 gap-y-1">
              <Badge tone={SEVERITIES[alarm.severity][0]}>{SEVERITIES[alarm.severity][1]}</Badge>
              <span className="text-sm text-muted-foreground">Since {dateTime(alarm.started_at)}, {ago(alarm.started_at)}</span>
            </p>
            <p className="font-medium break-words">{alarm.summary}</p>
            <p className="max-w-prose break-words"><span className="text-muted-foreground">What to do first:</span> {alarm.action}</p>
          </div>
        </li>
      ))}
    </ul>
  );
}
