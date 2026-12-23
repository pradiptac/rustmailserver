"use client";

import { Picker, type Choice } from "../../components/picker";
import { api } from "../../lib/api";

/** Chooses a customer by name. The value in the form is its ID. */
export function CustomerSelect({ name, label = "Customer", ...props }: {
  name: string;
  label?: string;
  hint?: string;
  error?: string;
  initial?: Choice;
  onChoose?: (choice: Choice | null) => void;
}) {
  return (
    <Picker
      {...props}
      name={name}
      label={label}
      find={async (search) =>
        (await api("get", "/api/v1/customers", { query: { search, limit: 50 } }))
          .filter((row) => row.status !== "closed")
          .map((row) => ({ id: row.id, name: row.name, detail: row.reseller_name }))
      }
    />
  );
}
