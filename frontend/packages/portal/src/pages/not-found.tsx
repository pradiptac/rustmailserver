import type { Metadata } from "next";
import Link from "next/link";
import { AuthLayout } from "../components/auth-layout";

export const notFoundMetadata: Metadata = { title: "Page not found" };

/** For every address without a page, whether somebody is signed in or not. */
export function NotFoundPage({ badge }: { badge?: string }) {
  return (
    <AuthLayout badge={badge}>
      <h1 className="text-2xl font-semibold">Page not found</h1>
      <p>There is no page at this address. The link may be old, or there is a typing mistake in it.</p>
      {/* Whoever is not signed in gets to the sign-in from there. */}
      <Link href="/" className="btn btn-primary w-full">
        Go to the start page
      </Link>
    </AuthLayout>
  );
}
