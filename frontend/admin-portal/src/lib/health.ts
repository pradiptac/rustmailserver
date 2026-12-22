import "server-only";

export type ComponentStatus = "up" | "down";

export type PlatformHealth =
  | { reachable: true; status: ComponentStatus; components: Record<string, ComponentStatus> }
  | { reachable: false };

const isStatus = (value: unknown): value is ComponentStatus => value === "up" || value === "down";

/** Reads the API's readiness report. 503 is a valid answer: something is down. */
export async function getPlatformHealth(): Promise<PlatformHealth> {
  const baseUrl = process.env.API_BASE_URL ?? "http://127.0.0.1:8000";
  try {
    const response = await fetch(`${baseUrl}/health/ready`, {
      cache: "no-store",
      signal: AbortSignal.timeout(6000),
    });
    if (response.status !== 200 && response.status !== 503) return { reachable: false };
    const body: unknown = await response.json();
    if (typeof body !== "object" || body === null) return { reachable: false };
    const { status, components } = body as { status?: unknown; components?: unknown };
    if (!isStatus(status)) return { reachable: false };
    return {
      reachable: true,
      status,
      components: Object.fromEntries(
        Object.entries(components ?? {}).filter((entry): entry is [string, ComponentStatus] =>
          isStatus(entry[1]),
        ),
      ),
    };
  } catch (error) {
    console.error("health request failed", error instanceof Error ? error.name : "unknown");
    return { reachable: false };
  }
}
