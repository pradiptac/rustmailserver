"use client";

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
  mail_engine: { name: "Mail server", purpose: "Stalwart management API and control-plane key" },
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

export function Status() {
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
    </>
  );
}
