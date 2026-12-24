import { NotFoundPage, notFoundMetadata } from "@resellermail/portal/pages/not-found";

export const metadata = notFoundMetadata;

export default function NotFound() {
  return <NotFoundPage badge="Reseller" />;
}
