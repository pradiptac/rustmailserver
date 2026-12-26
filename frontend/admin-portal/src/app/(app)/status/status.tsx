"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { number } from "@resellermail/portal/lib/format";
import { may } from "@resellermail/portal/lib/roles";
import { useApi } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { Button } from "@resellermail/portal/ui/button";
import { RefreshCw } from "lucide-react";
import Link from "next/link";
import { useCallback, useEffect, useState } from "react";
import { useOpenAlarms } from "../alarms/parts";
import { ErrorAlert } from "@resellermail/portal/components/form";
import { Badge, Loading, PageHeader, type Tone } from "@resellermail/portal/components/ui";
import { call, errorText } from "@resellermail/portal/lib/session";
import type { Dashboard, ServiceAlert } from "@resellermail/portal/lib/api-types";
import type { ComponentStatus, PlatformHealth } from "@resellermail/portal/server/health";

const SECONDS = 15;

const COMPONENTS: Record<string, { name: string; purpose: string }> = {
  api: { name: "API", purpose: "Control plane for every portal and worker" },
  postgres: { name: "PostgreSQL", purpose: "Accounts, domains, billing and audit records" },
  redis: { name: "Redis", purpose: "Cache, job coordination and rate limits" },
};

const some = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

type Headline = { tone: Exclude<Tone, "neutral">; title: string; detail: string | null };

/** The worst that is known. `nodes` and `alarms` are null if they could not be read, and absent for who may not see them. */
function headline(health: PlatformHealth, nodes: Dashboard["mail_nodes"] | undefined, alarms: ServiceAlert[] | null | undefined): Headline {
  if (!health.reachable) {
    return {
      tone: "error",
      title: "The API or its database is not responding",
      detail: "Service status is unknown until it answers again.",
    };
  }
  const down = Object.entries(health.components)
    .filter(([, status]) => status === "down")
    .map(([id]) => COMPONENTS[id]?.name ?? id);
  if (health.status !== "up") {
    return {
      tone: "error",
      title: `Not responding: ${down.join(", ")}`,
      detail: "Some operations will fail until this is resolved.",
    };
  }
  if (nodes?.down) {
    return {
      tone: "error",
      title: some(nodes.down, "mail server is down", "mail servers are down"),
      detail: "Mailboxes there cannot be reached. All other services are running.",
    };
  }
  const urgent = alarms?.filter(({ severity }) => severity === "urgent") ?? [];
  if (urgent[0]) {
    return {
      tone: "error",
      title: some(urgent.length, "urgent alarm is open", "urgent alarms are open"),
      detail: urgent.length === 1 ? urgent[0].summary : "Look at the alarms: each says what to do first.",
    };
  }
  if (nodes === null) {
    return { tone: "warning", title: "The state of the mail servers is not known", detail: "All other services are running." };
  }
  if (nodes?.unknown) {
    return {
      tone: "warning",
      title: some(nodes.unknown, "mail server was not checked lately", "mail servers were not checked lately"),
      detail: "The monitoring may have stopped. All other services are running.",
    };
  }
  if (nodes?.maintenance && !alarms?.length && alarms !== null) {
    return {
      tone: "info",
      title: some(nodes.maintenance, "mail server is in maintenance", "mail servers are in maintenance"),
      detail: "Mailboxes there may not be reachable, and nobody is warned. All other services are running.",
    };
  }
  if (alarms === null) {
    return { tone: "warning", title: "The alarms could not be read", detail: "All services are running, but something else may be wrong." };
  }
  if (alarms?.length) {
    return {
      tone: "warning",
      title: some(alarms.length, "alarm is open", "alarms are open"),
      detail: "Nothing is down, but something has to be looked at soon.",
    };
  }
  return { tone: "success", title: "All services are running", detail: null };
}

type Row = { name: string; href?: string; text?: string; badge?: readonly [Tone, string] | false };

/** What customers' mail depends on. Moves and DNS entries only appear when there is something to say. */
function mailRows({ mail_nodes: nodes, mail_moves: moves, mail_names: names }: Dashboard, alarms: ServiceAlert[]): Row[] {
  if (!nodes) return [];
  const { up, down, unknown, maintenance, new: fresh } = nodes;
  const used = up + down + unknown;
  const list = (parts: (string | false)[]) => parts.filter(Boolean).join("; ");
  const urgent = alarms.filter(({ severity }) => severity === "urgent").length;
  const rows: (Row | false | null | undefined)[] = [
    alarms.length > 0 && {
      name: "Alarms",
      href: "/alarms",
      text: list([urgent > 0 && `${number(urgent)} urgent`, alarms.length > urgent && `${number(alarms.length - urgent)} important`]),
      badge: urgent > 0 ? ["error", "Urgent"] : ["warning", "Look at them"],
    },
    {
      name: "Mail servers",
      href: "/mail-nodes",
      text: list([
        `${number(up)} of ${number(used)} ${up === 1 ? "runs" : "run"}`,
        unknown > 0 && `${number(unknown)} not checked lately`,
        maintenance > 0 && `${number(maintenance)} in maintenance`,
        fresh > 0 && `${number(fresh)} new, not in use yet`,
      ]),
      badge: down > 0 ? ["error", `${number(down)} down`] : unknown > 0 ? ["warning", "Unknown"] : used > 0 && ["success", "Running"],
    },
    moves && moves.running + moves.waiting_for_worker > 0 && {
      name: "Moves",
      href: "/mail-moves",
      text: list([
        moves.running > 0 && some(moves.running, "domain is being moved", "domains are being moved"),
        moves.waiting_for_worker > 0 && some(moves.waiting_for_worker, "move waits for the move worker", "moves wait for the move worker"),
      ]),
      badge: moves.waiting_for_worker > 0 ? ["warning", "Waiting"] : ["info", "Running"],
    },
    names && names.problems > 0 && {
      name: "DNS entries",
      href: "/mail-names",
      text: some(names.problems, "entry is not right or not checked yet", "entries are not right or not checked yet"),
      badge: ["warning", "Look at them"],
    },
  ];
  return rows.filter((row) => !!row);
}

export function Status() {
  const mail = may(useMe(), "mail-nodes:read");
  const figures = useApi("/api/v1/summary", mail ? {} : null, () => 30_000);
  const alarms = useOpenAlarms();
  const [health, setHealth] = useState<PlatformHealth | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(
    () =>
      call<PlatformHealth>("GET", "/api/status").then(
        (result) => {
          setHealth(result);
          setError(null);
        },
        (failure: unknown) => setError(errorText(failure)),
      ),
    [],
  );

  useEffect(() => {
    void load();
    const timer = setInterval(() => {
      if (document.visibilityState === "visible") void load();
    }, SECONDS * 1000);
    return () => clearInterval(timer);
  }, [load]);

  const parts: [string, ComponentStatus][] = health?.reachable
    ? [["api", "up"], ...Object.entries(health.components)]
    : [];
  const rows: Row[] = [
    ...parts.map(([id, status]): Row => ({
      name: COMPONENTS[id]?.name ?? id,
      text: COMPONENTS[id]?.purpose,
      badge: status === "up" ? ["success", "Running"] : ["error", "Down"],
    })),
    ...(figures.data ? mailRows(figures.data, alarms.data ?? []) : []),
  ];
  // Without the mail servers and the alarms nobody can say that all is well.
  const complete = health?.reachable === false || ((!mail || figures.data || figures.error) && !alarms.loading);
  const nodes = mail ? (figures.data?.mail_nodes ?? null) : undefined;
  const result = health && complete ? headline(health, figures.error ? null : nodes, !alarms.allowed ? undefined : alarms.error && !alarms.data?.length ? null : alarms.data) : null;
  return (
    <>
      <PageHeader title="System status">
        <Button variant="outline" onClick={() => { void load(); void figures.reload(); void alarms.reload(); }}>
          <RefreshCw aria-hidden />
          Check again
        </Button>
      </PageHeader>
      {error && <ErrorAlert>{error}</ErrorAlert>}
      {!result && !error && <Loading />}
      <div role="status" className={result ? "" : "sr-only"}>
        {result && (
          <Alert tone={result.tone}>
            <p className="font-medium">{result.title}</p>
            {result.detail && <p>{result.detail}</p>}
          </Alert>
        )}
      </div>
      {rows.length > 0 && (
        <ul className="divide-y rounded-xl border bg-card">
          {rows.map(({ name, href, text, badge }) => (
            <li key={name} className="flex items-center justify-between gap-4 px-5 py-3.5">
              <div className="min-w-0">
                <p className="font-medium">{href ? <Link href={href} className="link">{name}</Link> : name}</p>
                <p className="text-sm text-muted-foreground">{text}</p>
              </div>
              {badge && <Badge tone={badge[0]}>{badge[1]}</Badge>}
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
