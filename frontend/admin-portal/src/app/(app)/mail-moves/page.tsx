import type { Metadata } from "next";
import { MailMoves } from "./mail-moves";

export const metadata: Metadata = { title: "Moves" };

export default function Page() {
  return <MailMoves />;
}
