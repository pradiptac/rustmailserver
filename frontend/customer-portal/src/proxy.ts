export { brandedPolicy as proxy } from "@resellermail/portal/server/brand";

// Next.js reads this without running it, so it cannot be shared.
export const config = { matcher: "/((?!api/|_next/static/|healthz$).*)" };
