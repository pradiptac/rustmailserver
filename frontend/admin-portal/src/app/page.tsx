import type { Metadata } from "next";
import { connection } from "next/server";
import { AutoRefresh } from "./auto-refresh";
import { getPlatformHealth, type ComponentStatus, type PlatformHealth } from "@/lib/health";

export const metadata: Metadata = { title: "System status" };

const COMPONENTS: Record<string, { name: string; purpose: string }> = {
  postgres: { name: "PostgreSQL", purpose: "Accounts, domains, billing and audit records" },
  redis: { name: "Redis", purpose: "Cache, job coordination and rate limits" },
  mail_engine: { name: "Mail server", purpose: "Stalwart management API and control-plane key" },
};

function summary(health: PlatformHealth) {
  if (!health.reachable) {
    return {
      tone: "alert-error",
      title: "The API is not responding",
      detail: "Service status is unknown until the API answers again.",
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

export default async function StatusPage() {
  await connection();
  const health = await getPlatformHealth();
  const { tone, title, detail } = summary(health);
  const rows: [string, ComponentStatus][] = health.reachable
    ? [["api", "up"], ...Object.entries(health.components)]
    : [["api", "down"]];

  return (
    <>
      <header className="navbar border-b border-base-300 bg-base-100 px-4 sm:px-8">
        <span className="text-lg font-semibold">ResellerMail</span>
        <span className="badge badge-outline ml-3">Admin</span>
      </header>
      <main className="mx-auto max-w-3xl px-4 py-8 sm:px-8">
        <div className="flex flex-wrap items-end justify-between gap-4">
          <h1 className="text-2xl font-semibold">System status</h1>
          <AutoRefresh seconds={15} />
        </div>

        <div role="status" className={`alert alert-soft ${tone} mt-6`}>
          <div>
            <p className="font-medium">{title}</p>
            {detail && <p className="text-sm">{detail}</p>}
          </div>
        </div>

        <ul className="list mt-6 rounded-box border border-base-300 bg-base-100">
          {rows.map(([id, status]) => {
            const component =
              id === "api"
                ? { name: "API", purpose: "Control plane for every portal and worker" }
                : COMPONENTS[id];
            return (
              <li key={id} className="list-row items-center">
                <div className="list-col-grow">
                  <p className="font-medium">{component?.name ?? id}</p>
                  <p className="text-sm opacity-80">{component?.purpose}</p>
                </div>
                <StatusBadge status={status} />
              </li>
            );
          })}
        </ul>
      </main>
    </>
  );
}
