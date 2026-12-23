import type { Metadata } from "next";
import { connection } from "next/server";
import type { ReactNode } from "react";
import "./globals.css";

export const metadata: Metadata = {
  title: { default: "ResellerMail Admin", template: "%s · ResellerMail Admin" },
  robots: { index: false, follow: false },
};

export default async function RootLayout({ children }: { children: ReactNode }) {
  // Every page needs its own nonce, see proxy.ts.
  await connection();
  return (
    <html lang="en">
      <body className="min-h-screen bg-base-200 text-base-content">{children}</body>
    </html>
  );
}
