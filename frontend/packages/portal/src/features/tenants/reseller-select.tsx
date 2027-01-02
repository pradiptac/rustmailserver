"use client";

import { Picker, type Choice } from "../../components/picker";
import { api } from "../../lib/api";
import { KINDS } from "./labels";

/** Chooses a reseller by name. The value in the form is its ID. */
export function ResellerSelect({ name, label = "Reseller", mastersOnly, ...props }: {
  name: string;
  label?: string;
  hint?: string;
  error?: string;
  required?: boolean;
  mastersOnly?: boolean;
  onChoose?: (choice: Choice | null) => void;
}) {
  return (
    <Picker
      {...props}
      name={name}
      label={label}
      find={async (search) =>
        (await api("get", "/api/v1/resellers", { query: { search, limit: 100 } }))
          .filter((row) => row.status !== "closed" && (!mastersOnly || row.kind === "master"))
          .map((row) => ({ id: row.id, name: row.name, detail: row.parent_name ?? KINDS[row.kind] }))
      }
    />
  );
}
