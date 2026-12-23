import { apiBaseUrl } from "@resellermail/portal/server/api";
import { getPlatformHealth } from "@resellermail/portal/server/health";

const noStore = { headers: { "Cache-Control": "no-store" } };

/** Component health for signed-in platform staff. */
export async function GET(request: Request): Promise<Response> {
  let me: Response;
  try {
    me = await fetch(`${apiBaseUrl()}/api/v1/me`, {
      headers: { Authorization: request.headers.get("authorization") ?? "" },
      cache: "no-store",
      signal: AbortSignal.timeout(6000),
    });
  } catch {
    return Response.json({ data: { reachable: false } }, noStore);
  }
  if (me.status === 401) return new Response(me.body, { status: 401, headers: me.headers });
  // Without PostgreSQL the API cannot check the session, so it tells nothing.
  if (!me.ok) return Response.json({ data: { reachable: false } }, noStore);
  const { data } = (await me.json()) as { data: { stage: string; tenant: { kind: string } } };
  if (data.stage !== "active") {
    const error = { code: "MFA_REQUIRED", message: "Finish signing in first." };
    return Response.json({ error }, { status: 403 });
  }
  if (data.tenant.kind !== "platform") {
    const error = { code: "FORBIDDEN", message: "Only platform staff can see this." };
    return Response.json({ error }, { status: 403 });
  }
  return Response.json({ data: await getPlatformHealth() }, noStore);
}
