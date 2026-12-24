"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { number } from "@resellermail/portal/lib/format";
import { may } from "@resellermail/portal/lib/roles";
import { useApi } from "@resellermail/portal/lib/use-api";
import Link from "next/link";
import { useCallback, useEffect, useState } from "react";
import { ErrorAlert } from "@resellermail/portal/components/form";
import { Loading, PageHeader } from "@resellermail/portal/components/ui";
import { call, errorText } from "@resellermail/portal/lib/session";
import type { Dashboard } from "@resellermail/portal/lib/api-types";
import type { ComponentStatus, PlatformHealth } from "@resellermail/portal/server/health";

const SECONDS = 15;

const COMPONENTS: Record<string, { name: string; purpose: string }> = {
  api: { name: "API", purpose: "Control plane for every portal and worker" },
  postgres: { name: "PostgreSQL", purpose: "Accounts, domains, billing and audit records" },
  redis: { name: "Redis", purpose: "Cache, job coordination and rate limits" },
};

const some = (count: number, one: string, many: string) => `${number(count)} ${count === 1 ? one : many}`;

/** The worst that is known. `nodes` is null if they could not be read, and absent for who may not see them. */
function headline(health: PlatformHealth, nodes: Dashboard["mail_nodes"] | undefined) {
  if (!health.reachable) {
    return {
      tone: "alert-error",
      title: "The API or its database is not responding",
      detail: "Service status is unknown until it answers again.",
    };
  }
  const down = Object.entries(health.components)
    .filter(([, status]) => status === "down")
    .map(([id]) => COMPONENTS[id]?.name ?? id);
  if (health.status !== "up") {
    return {
      tone: "alert-error",
      title: `Not responding: ${down.join(", ")}`,
      detail: "Some operations will fail until this is resolved.",
    };
  }
  if (nodes === null) {
    return { tone: "alert-warning", title: "The state of the mail servers is not known", detail: "All other services are running." };
  }
  if (nodes?.down) {
    return {
      tone: "alert-error",
      title: some(nodes.down, "mail server is down", "mail servers are down"),
      detail: "Their mailboxes cannot be reached. All other services are running.",
    };
  }
  if (nodes?.unknown) {
    return {
      tone: "alert-warning",
      title: some(nodes.unknown, "mail server was not checked lately", "mail servers were not checked lately"),
      detail: "The monitoring may have stopped. All other services are running.",
    };
  }
  if (nodes?.maintenance) {
    return {
      tone: "alert-info",
      title: some(nodes.maintenance, "mail server is in maintenance", "mail servers are in maintenance"),
      detail: "Mailboxes there may not be reachable, and nobody is warned. All other services are running.",
    };
  }
  return { tone: "alert-success", title: "All services are running", detail: null };
}

function StatusBadge({ status }: { status: ComponentStatus }) {
  return (
    <span className={`badge badge-soft ${status === "up" ? "badge-success" : "badge-error"}`}>
      {status === "up" ? "Running" : "Down"}
    </span>
  );
}

/** What customers' mail depends on. Moves and DNS entries only appear when there is something to say. */
function Mail({ figures: { mail_nodes: nodes, mail_moves: moves, mail_names: names } }: { figures: Dashboard }) {
  if (!nodes) return null;
  const { up, down, unknown, maintenance, new: fresh } = nodes;
  const used = up + down + unknown;
  const list = (parts: (string | false)[]) => parts.filter(Boolean).join("; ");
  const rows = [
    {
      name: "Mail servers",
      href: "/mail-nodes",
      text: list([
        `${number(up)} of ${number(used)} ${up === 1 ? "runs" : "run"}`,
        unknown > 0 && `${number(unknown)} not checked lately`,
        maintenance > 0 && `${number(maintenance)} in maintenance`,
        fresh > 0 && `${number(fresh)} new, not in use yet`,
      ]),
      badge: down > 0 ? ["badge-error", `${number(down)} down`] : unknown > 0 ? ["badge-warning", "Unknown"] : used > 0 && ["badge-success", "Running"],
    },
    moves && moves.running + moves.waiting_for_worker > 0 && {
      name: "Moves",
      href: "/mail-moves",
      text: list([
        moves.running > 0 && some(moves.running, "domain is being moved", "domains are being moved"),
        moves.waiting_for_worker > 0 && some(moves.waiting_for_worker, "move waits for the move worker", "moves wait for the move worker"),
      ]),
      badge: moves.waiting_for_worker > 0 ? ["badge-warning", "Waiting"] : ["badge-info", "Running"],
    },
    names && names.problems > 0 && {
      name: "DNS entries",
      href: "/mail-names",
      text: some(names.problems, "entry is not right or not checked yet", "entries are not right or not checked yet"),
      badge: ["badge-warning", "Look at them"],
    },
  ].filter((row) => !!row);
  return (
    <ul className="list rounded-box border border-base-300 bg-base-100">
      {rows.map(({ name, href, text, badge }) => (
        <li key={name} className="list-row items-center">
          <div className="list-col-grow">
            <p className="font-medium"><Link href={href} className="link link-hover">{name}</Link></p>
            <p className="text-sm text-base-content/75">{text}</p>
          </div>
          {badge && <span className={`badge badge-soft ${badge[0]}`}>{badge[1]}</span>}
        </li>
      ))}
    </ul>
  );
}

export function Status() {
  const mail = may(useMe(), "mail-nodes:read");
  const figures = useApi("/api/v1/summary", mail ? {} : null, () => 30_000);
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

  const rows: [string, ComponentStatus][] = health?.reachable
    ? [["api", "up"], ...Object.entries(health.components)]
    : [];
  // Without the mail servers nobody can say that all is well.
  const complete = !mail || figures.data || figures.error || health?.reachable === false;
  const nodes = mail ? (figures.data?.mail_nodes ?? null) : undefined;
  const result = health && complete ? headline(health, figures.error ? null : nodes) : null;
  return (
    <>
      <PageHeader title="System status">
        <button type="button" className="btn btn-sm btn-outline" onClick={() => { void load(); void figures.reload(); }}>
          Check again
        </button>
      </PageHeader>
      {error && (
        <ErrorAlert>{error}</ErrorAlert>
      )}
      {!result && !error && <Loading />}
      <div role="status" className={result ? `alert alert-soft ${result.tone}` : ""}>
        {result && (
          <div>
            <p className="font-medium">{result.title}</p>
            {result.detail && <p className="text-sm">{result.detail}</p>}
          </div>
        )}
      </div>
      {rows.length > 0 && (
        <ul className="list rounded-box border border-base-300 bg-base-100">
          {rows.map(([id, status]) => (
            <li key={id} className="list-row items-center">
              <div className="list-col-grow">
                <p className="font-medium">{COMPONENTS[id]?.name ?? id}</p>
                <p className="text-sm text-base-content/75">{COMPONENTS[id]?.purpose}</p>
              </div>
              <StatusBadge status={status} />
            </li>
          ))}
        </ul>
      )}
      {figures.data && <Mail figures={figures.data} />}
    </>
  );
}
