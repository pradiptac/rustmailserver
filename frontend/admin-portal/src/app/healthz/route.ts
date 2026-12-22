/** Liveness of the portal itself; the API has its own endpoints. */
export function GET() {
  return Response.json({ status: "up" });
}
