"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { text, TextArea } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, Facts, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import { dateTime } from "../../lib/format";
import { useApi } from "../../lib/use-api";
import { Button } from "../../ui/button";

/** The brand that customers of a reseller see. The platform can switch it off. */
export function ResellerBrand({ id, name }: { id: string; name: string }) {
  const platform = useMe().tenant.kind === "platform";
  const notify = useNotice();
  const brand = useApi("/api/v1/brands/{id}", { path: { id } });
  const [open, setOpen] = useState<"off" | "on" | null>(null);
  const close = () => setOpen(null);
  return (
    <Card title="Brand" action={platform && brand.data?.own && (
      brand.data.blocked ? (
        <Button size="sm" onClick={() => setOpen("on")}>Switch on</Button>
      ) : (
        <Button variant="destructive" size="sm" onClick={() => setOpen("off")}>Switch off</Button>
      )
    )}>
      <Loaded from={brand}>
        {({ own, blocked, applies, subdomains }) =>
          own ? (
            <Facts items={[
              ["Name", (
                <span key="name" className="flex flex-wrap items-center gap-2">
                  {own.logo_url && (
                    // Its size is unknown and it is small: nothing for the image optimizer.
                    // eslint-disable-next-line @next/next/no-img-element
                    <img src={own.logo_url} alt={`Logo of ${own.name}`} className="h-7 max-w-24 object-contain" />
                  )}
                  {own.name}
                  {blocked ? <Badge tone="error">Switched off</Badge> : <Badge tone="success">In use</Badge>}
                </span>
              )],
              ["Colour", (
                <span key="colour" className="flex items-center gap-2">
                  <svg viewBox="0 0 20 20" className="size-5 rounded-md border" aria-hidden>
                    <rect width="20" height="20" fill={own.colors.color} />
                  </svg>
                  {own.colors.color}
                </span>
              )],
              ["Address", subdomains.length > 0 && (
                <ul key="address">
                  {subdomains.map((subdomain) => (
                    <li key={subdomain.name}>
                      <span className="break-all">{new URL(subdomain.url).host}</span>
                      {!subdomain.current && <span className="font-normal text-muted-foreground"> (earlier address)</span>}
                    </li>
                  ))}
                </ul>
              )],
              blocked && ["Switched off", `${dateTime(blocked.blocked_at)}: ${blocked.reason}`],
              blocked && ["Customers see", applies.name],
            ]} />
          ) : (
            <p className="text-sm">{name} has no brand of its own. Its customers see “{applies.name}”.</p>
          )
        }
      </Loaded>
      {open === "off" && (
        <FormDialog title={`Switch off the brand of ${name}?`} submit="Switch brand off" danger close={close} action={async (data) => {
          await api("post", "/api/v1/brands/{id}/block", { path: { id }, body: { reason: text(data, "reason") } });
          await brand.reload();
          notify("The brand is switched off.");
        }}>
          {(fields) => (
            <>
              <p>For example if it imitates another company. Its customers then see the brand above it, and the address of the brand no longer works as a portal. Mail goes on working.</p>
              <TextArea label="Reason" name="reason" hint="The reseller reads this. Say what has to change." error={fields.reason} maxLength={500} required />
            </>
          )}
        </FormDialog>
      )}
      {open === "on" && (
        <FormDialog title={`Switch the brand of ${name} on again?`} submit="Switch brand on" close={close} action={async () => {
          await api("delete", "/api/v1/brands/{id}/block", { path: { id } });
          await brand.reload();
          notify("The brand is in use again.");
        }}>
          <p>Its customers see “{brand.data?.own?.name}” again, and the address of the brand works.</p>
        </FormDialog>
      )}
    </Card>
  );
}
