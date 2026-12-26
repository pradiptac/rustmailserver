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

export function OpenAlarms({ alarms }: { alarms: ServiceAlert[] }) {
  return (
    <ul className="divide-y rounded-xl border bg-card">
      {alarms.map(({ id, severity, summary, action, started_at }) => {
        const urgent = severity === "urgent";
        const Icon = urgent ? CircleX : CircleAlert;
        return (
          <li key={id} className="flex gap-4 px-5 py-4">
            <span className={`grid size-9 shrink-0 place-items-center rounded-lg ${urgent ? "bg-destructive/10 text-destructive" : "bg-warning/15 text-warning-foreground"}`}>
              <Icon className="size-4.5" aria-hidden />
            </span>
            <div className="min-w-0 flex-1 space-y-1 text-sm">
              <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
                {/* Read aloud first, but seen after the sentence. */}
                <Badge tone={SEVERITIES[severity][0]} className="order-last">{SEVERITIES[severity][1]}</Badge>
                <p className="min-w-0 text-base font-medium break-words">{summary}</p>
              </div>
              <p className="max-w-prose break-words"><span className="text-muted-foreground">What to do first:</span> {action}</p>
              <p className="text-muted-foreground">Since {dateTime(started_at)}, {ago(started_at)}</p>
            </div>
          </li>
        );
      })}
    </ul>
  );
}
