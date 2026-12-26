import type { Metadata } from "next";
import Link from "next/link";
import { AuthLayout } from "../components/auth-layout";
import { buttonLook } from "../ui/button";
import { Title } from "./title";

export const notFoundMetadata: Metadata = { title: "Page not found" };

/** For every address without a page, whether somebody is signed in or not. */
export function NotFoundPage({ badge }: { badge?: string }) {
  return (
    <AuthLayout badge={badge}>
      <Title hint="There is no page at this address. The link may be old, or there is a typing mistake in it.">Page not found</Title>
      {/* Whoever is not signed in gets to the sign-in from there. */}
      <Link href="/" className={buttonLook({ size: "lg", className: "w-full" })}>
        Go to the start page
      </Link>
    </AuthLayout>
  );
}
