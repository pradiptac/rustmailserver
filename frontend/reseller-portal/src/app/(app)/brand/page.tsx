import type { Metadata } from "next";
import { OwnBrand } from "./own-brand";

export const metadata: Metadata = { title: "Brand" };

export default function Page() {
  return <OwnBrand />;
}
