"use client";

import { Download } from "lucide-react";
import { useState } from "react";
import { address } from "../lib/api";
import { ApiFailure, download, errorText } from "../lib/session";
import { isSupport } from "../lib/support";
import { Button } from "../ui/button";
import { Spinner } from "../ui/spinner";
import { useNotice } from "./notice";
import { useMe } from "./shell";

/** A list as a CSV file, with all rows that match `query`. Support staff get no files. */
export function ExportButton({ path, query, section }: {
  /** Such as `/api/v1/customers/export`. */
  path: string;
  /** The filters of the list, without `limit` and `cursor`. */
  query: object;
  /** On the page of something else. */
  section?: boolean;
}) {
  const notify = useNotice();
  const support = isSupport(useMe());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (support) return null;
  const get = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await download(address(path, { query }));
      notify("The file with all rows was downloaded.");
    } catch (failure) {
      // There are no fields here, so their texts are the message.
      const fields = failure instanceof ApiFailure ? Object.values(failure.fields) : [];
      setError(fields.join(" ") || errorText(failure));
    } finally {
      setBusy(false);
    }
  };
  return (
    <span className="inline-flex flex-col items-end gap-1">
      <Button variant="outline" size={section ? "sm" : "default"} aria-disabled={busy} onClick={() => void get()}>
        {busy ? <Spinner /> : <Download aria-hidden />}
        Download as CSV
      </Button>
      <span role="alert" className={error ? "max-w-64 text-right text-sm text-destructive" : "sr-only"}>{error}</span>
    </span>
  );
}
