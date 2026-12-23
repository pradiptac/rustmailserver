import { Branded, readBrand } from "@resellermail/portal/server/branded";
import type { Metadata } from "next";
import type { ReactNode } from "react";
import "./globals.css";

export async function generateMetadata(): Promise<Metadata> {
  const { name } = await readBrand();
  return {
    title: { default: name, template: `%s · ${name}` },
    robots: { index: false, follow: false },
  };
}

// Reading the brand of the request also gives every page its own nonce.
export default function RootLayout({ children }: { children: ReactNode }) {
  return (
    <html lang="en">
      <body className="bg-base-200 text-base-content">
        <Branded>{children}</Branded>
      </body>
    </html>
  );
}
