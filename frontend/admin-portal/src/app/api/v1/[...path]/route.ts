import { apiBaseUrl } from "@/lib/api-server";

/**
 * Forwards the browser's API calls, so that it sees a single origin and the
 * API needs no CORS. Adds no rights: the API checks everything itself.
 */
const FORWARDED = [
  "accept",
  "authorization",
  "content-type",
  "cookie",
  "origin",
  "user-agent",
  "x-forwarded-for",
  "x-request-id",
];
const RETURNED = ["cache-control", "content-type", "retry-after", "set-cookie", "x-request-id"];

function pick(source: Headers, names: string[]) {
  const headers = new Headers();
  for (const [name, value] of source) {
    if (names.includes(name)) headers.append(name, value);
  }
  return headers;
}

async function forward(request: Request): Promise<Response> {
  const { pathname, search } = new URL(request.url);
  const hasBody = request.method !== "GET" && request.method !== "HEAD";
  try {
    const response = await fetch(`${apiBaseUrl()}${pathname}${search}`, {
      method: request.method,
      headers: pick(request.headers, FORWARDED),
      body: hasBody ? await request.arrayBuffer() : undefined,
      cache: "no-store",
      redirect: "manual",
      signal: AbortSignal.timeout(35_000),
    });
    return new Response(response.body, {
      status: response.status,
      headers: pick(response.headers, RETURNED),
    });
  } catch (error) {
    console.error("API request failed", error instanceof Error ? error.name : "unknown");
    const message = "The service is not responding. Try again in a moment.";
    return Response.json({ error: { code: "SERVICE_UNAVAILABLE", message } }, { status: 503 });
  }
}

export {
  forward as DELETE,
  forward as GET,
  forward as PATCH,
  forward as POST,
  forward as PUT,
};
