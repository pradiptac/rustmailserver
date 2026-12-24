"use client";

import { useMe } from "@resellermail/portal/components/shell";
import { number } from "@resellermail/portal/lib/format";
import { may } from "@resellermail/portal/lib/roles";
import { useApi } from "@resellermail/portal/lib/use-api";
import Link from "next/link";
import { useCallback, useEffect, useState } from "react";
import { ErrorAlert } from "@resellermail/portal/components/form";
import { PageHeader } from "@resellermail/portal/components/ui";
import { call, errorText } from "@resellermail/portal/lib/session";
import type { ComponentStatus, PlatformHealth } from "@resellermail/portal/server/health";

const SECONDS = 15;

const COMPONENTS: Record<string, { name: string; purpose: string }> = {
  api: { name: "API", purpose: "Control plane for every portal and worker" },
  postgres: { name: "PostgreSQL", purpose: "Accounts, domains, billing and audit records" },
  redis: { name: "Redis", purpose: "Cache, job coordination and rate limits" },
};

function summary(health: PlatformHealth) {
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
  return health.status === "up"
    ? { tone: "alert-success", title: "All services are running", detail: null }
    : {
        tone: "alert-error",
        title: `Not responding: ${down.join(", ")}`,
        detail: "Some operations will fail until this is resolved.",
      };
}

function StatusBadge({ status }: { status: ComponentStatus }) {
  return (
    <span className={`badge badge-soft ${status === "up" ? "badge-success" : "badge-error"}`}>
      {status === "up" ? "Running" : "Down"}
    </span>
  );
}

/** The servers that customers use, and how many of them the checks found. */
function MailServers() {
  const summary = useApi("/api/v1/summary", {}, () => 60_000);
  const nodes = summary.data?.mail_nodes;
  if (!nodes) return null;
  const { up, down, unknown, maintenance, new: fresh } = nodes;
  const more = [
    unknown > 0 && `${number(unknown)} not checked lately`,
    maintenance > 0 && `${number(maintenance)} in maintenance`,
    fresh > 0 && `${number(fresh)} new, not in use yet`,
  ].filter(Boolean);
  const [tone, text] = down > 0 ? ["badge-error", `${number(down)} down`] : unknown > 0 ? ["badge-warning", "Unknown"] : ["badge-success", "Running"];
  return (
    <ul className="list rounded-box border border-base-300 bg-base-100">
      <li className="list-row items-center">
        <div className="list-col-grow">
          <p className="font-medium"><Link href="/mail-nodes" className="link link-hover">Mail servers</Link></p>
          <p className="text-sm text-base-content/75">
            {number(up)} of {number(up + down + unknown)} in use {up === 1 ? "runs" : "run"}{more.length > 0 && `; ${more.join(", ")}`}
          </p>
        </div>
        {up + down + unknown > 0 && <span className={`badge badge-soft ${tone}`}>{text}</span>}
      </li>
    </ul>
  );
}

export function Status() {
  const mail = may(useMe(), "mail-nodes:read");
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
  const result = health && summary(health);
  return (
    <>
      <PageHeader title="System status">
        <button type="button" className="btn btn-sm btn-outline" onClick={() => void load()}>
          Check again
        </button>
      </PageHeader>
      {error && (
        <ErrorAlert>{error}</ErrorAlert>
      )}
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
      {mail && <MailServers />}
    </>
  );
}
