import { NextResponse, type NextRequest } from "next/server";
import type { BrandColors } from "../lib/api-types";
import { apiBaseUrl } from "./api";
import { securityPolicy } from "./security-policy";

/** Only what the pages show. `portal` is null if no portal has this address. */
type Known = { name: string; logo: string | null; colors: BrandColors | null; portal: string | null };

const FRESH = 60_000;
/** Anybody can send any host, so the number of remembered ones is limited. */
const MOST = 500;
const known = new Map<string, { at: number; brand: Known }>();

export const BRAND_HEADER = "x-portal-brand";

async function brandOf(host: string): Promise<Known | null> {
  const last = known.get(host);
  if (last && Date.now() - last.at < FRESH) return last.brand;
  try {
    const response = await fetch(`${apiBaseUrl()}/api/v1/brand?host=${encodeURIComponent(host)}`, {
      signal: AbortSignal.timeout(3000),
      cache: "no-store",
    });
    if (!response.ok) throw new Error(`status ${response.status}`);
    const { data } = await response.json();
    const brand: Known = {
      name: data.name,
      logo: data.logo_url ?? null,
      colors: data.is_brand ? data.colors : null,
      portal: data.portal_url ?? null,
    };
    known.delete(host);
    if (known.size >= MOST) known.delete(known.keys().next().value ?? "");
    known.set(host, { at: Date.now(), brand });
    return brand;
  } catch {
    // An old look is better than none, and people must still see an error page.
    return last?.brand ?? null;
  }
}

/**
 * For portals that show brands. An earlier address of a brand leads to the
 * present one; browsers keep the part after `#`, so links in emails go on
 * working. The host is the one of the connection and never
 * `X-Forwarded-Host`, which clients can write.
 */
export async function brandedPolicy(request: NextRequest) {
  const host = request.headers.get("host") ?? "";
  const brand = await brandOf(host.toLowerCase());
  if (brand && !brand.portal) {
    return new NextResponse("There is no portal at this address.\n", {
      status: 404,
      headers: { "Content-Type": "text/plain; charset=utf-8", "Cache-Control": "no-store" },
    });
  }
  if (brand?.portal && new URL(brand.portal).host !== host.toLowerCase()) {
    const { pathname, search } = request.nextUrl;
    // Built from our own origin, so a path such as `//elsewhere` stays a path.
    return NextResponse.redirect(`${new URL(brand.portal).origin}${pathname}${search}`, 307);
  }
  return securityPolicy(request, {
    // Always set, so that nobody can send it along.
    [BRAND_HEADER]: brand ? encodeURIComponent(JSON.stringify(brand)) : "",
  });
}
