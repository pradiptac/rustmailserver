import { NextResponse, type NextRequest } from "next/server";

export const NONCE_HEADER = "x-nonce";

/**
 * Content security policy with a fresh nonce per page: only scripts that this
 * server put there can run, which protects the access token in memory. Styles
 * need it as well: the colours of a brand are in the page. `more` are headers
 * for the page itself; the browser does not see them.
 */
export function securityPolicy(request: NextRequest, more: Record<string, string> = {}) {
  const nonce = btoa(crypto.randomUUID());
  const development = process.env.NODE_ENV === "development";
  const policy = [
    "default-src 'self'",
    `script-src 'self' 'nonce-${nonce}' 'strict-dynamic'${development ? " 'unsafe-eval'" : ""}`,
    `style-src 'self' ${development ? "'unsafe-inline'" : `'nonce-${nonce}'`}`,
    "img-src 'self' data: blob:",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'self'",
    "frame-ancestors 'none'",
  ].join("; ");

  const headers = new Headers(request.headers);
  headers.set("Content-Security-Policy", policy); // Next.js takes the nonce from here
  headers.set(NONCE_HEADER, nonce);
  for (const [name, value] of Object.entries(more)) headers.set(name, value);
  const response = NextResponse.next({ request: { headers } });
  response.headers.set("Content-Security-Policy", policy);
  // Nobody else may see it with "back" or from a cache: the page can name a brand or a link.
  response.headers.set("Cache-Control", "private, no-store");
  // Only where the visitor really has HTTPS. The proxy overwrites the header.
  if (process.env.BEHIND_PROXY === "true" && request.headers.get("x-forwarded-proto") === "https")
    response.headers.set("Strict-Transport-Security", "max-age=31536000");
  return response;
}
