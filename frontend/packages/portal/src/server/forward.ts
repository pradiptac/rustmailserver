import { apiBaseUrl } from "./api";

/**
 * Forwards the browser's API calls, so that it sees a single origin and the
 * API needs no CORS. Adds no rights: the API checks everything itself.
 */
const FORWARDED = [
  "accept",
  "authorization",
  "content-type",
  "cookie",
  // Orders and payments are refused without it.
  "idempotency-key",
  "if-none-match",
  "origin",
  "user-agent",
  "x-request-id",
  "x-support-grant",
  // Clients can write anything into it, so it counts only behind a proxy that
  // overwrites it. Otherwise every client shares the limits of one address.
  ...(process.env.BEHIND_PROXY === "true" ? ["x-forwarded-for"] : []),
];
/** The API accepts no more either. */
const MAX_BODY_BYTES = 1024 * 1024;
const RETURNED = [
  "cache-control",
  "content-disposition",
  "content-security-policy",
  "content-type",
  "etag",
  "retry-after",
  "set-cookie",
  "x-content-type-options",
  "x-request-id",
];

function pick(source: Headers, names: string[]) {
  const headers = new Headers();
  for (const [name, value] of source) {
    if (names.includes(name)) headers.append(name, value);
  }
  return headers;
}

const refuse = (status: number, code: string, message: string) =>
  Response.json({ error: { code, message } }, { status });

/** The whole body, or null as soon as it is too large. */
async function readBody(request: Request) {
  if (!request.body) return new Blob();
  const chunks: Uint8Array<ArrayBuffer>[] = [];
  let size = 0;
  const reader = request.body.getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return new Blob(chunks);
    size += value.byteLength;
    if (size > MAX_BODY_BYTES) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
}

async function forward(request: Request): Promise<Response> {
  const { pathname, search } = new URL(request.url);
  const hasBody = request.method !== "GET" && request.method !== "HEAD";
  try {
    const body = hasBody ? await readBody(request) : undefined;
    if (body === null) return refuse(413, "VALIDATION_FAILED", "The request is too large.");
    const response = await fetch(`${apiBaseUrl()}${pathname}${search}`, {
      method: request.method,
      headers: pick(request.headers, FORWARDED),
      body,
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
    return refuse(
      503,
      "SERVICE_UNAVAILABLE",
      "The service is not responding. Try again in a moment.",
    );
  }
}

export {
  forward as DELETE,
  forward as GET,
  forward as PATCH,
  forward as POST,
  forward as PUT,
};
