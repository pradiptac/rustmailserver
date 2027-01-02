"use client";

import { PackagePlus } from "lucide-react";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, text, TextArea } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter, type Column } from "../../components/table";
import { PageHeader, StatusBadge } from "../../components/ui";
import { api } from "../../lib/api";
import type { Interval, Plan } from "../../lib/api-types";
import { may } from "../../lib/roles";
import { useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Button } from "../../ui/button";
import { NativeSelect } from "../../ui/input";
import { includes, includesMore, price, whole } from "./parts";
import { PriceDialog } from "./prices";

const MIB = 1024 ** 2;

function CreatePlan({ close, done }: { close: () => void; done: (plan: Plan) => void }) {
  return (
    <FormDialog
      title="New plan"
      submit="Create plan"
      close={close}
      action={async (data) => {
        const size = whole(data, "storage_bytes") * (text(data, "unit") === "GB" ? 1024 * MIB : MIB);
        done(
          await api("post", "/api/v1/plans", {
            body: {
              name: text(data, "name"),
              description: text(data, "description").trim() || null,
              mailboxes: whole(data, "mailboxes"),
              storage_bytes: size,
              domains: whole(data, "domains"),
              aliases: whole(data, "aliases"),
              forwarders: whole(data, "forwarders"),
              shared_mailboxes: whole(data, "shared_mailboxes"),
              api_access: data.has("api_access"),
            },
          }),
        );
      }}
    >
      {(fields) => (
        <>
          <p>What a plan includes can never be changed. For another offer, retire it and create a new one.</p>
          <Field label="Name" name="name" error={fields.name} maxLength={80} required />
          <TextArea label="Description (optional)" name="description" error={fields.description} maxLength={500} />
          <div className="grid gap-4 sm:grid-cols-2">
            <Field label="Mailboxes" name="mailboxes" type="number" min={1} max={10000} error={fields.mailboxes} required />
            <Field label="Domains" name="domains" type="number" min={1} max={1000} defaultValue={1} error={fields.domains} required />
            <div className="flex items-end gap-2">
              <div className="min-w-0 flex-1">
                <Field label="Storage per mailbox" name="storage_bytes" type="number" min={1} error={fields.storage_bytes} required />
              </div>
              <NativeSelect name="unit" aria-label="Unit of the storage" className="w-20 shrink-0">
                <option>GB</option>
                <option>MB</option>
              </NativeSelect>
            </div>
            <Field label="Aliases per mailbox" name="aliases" type="number" min={0} max={100} defaultValue={5} error={fields.aliases} required />
            <Field label="Forwarding addresses and lists per domain" name="forwarders" type="number" min={0} max={1000} defaultValue={5} error={fields.forwarders} required />
            <Field label="Shared mailboxes" name="shared_mailboxes" type="number" min={0} max={1000} defaultValue={5} hint="Such as support@, for several people. Each further one counts as a mailbox." error={fields.shared_mailboxes} required />
          </div>
          <Checkbox label="Access for programs (API)" name="api_access" />
        </>
      )}
    </FormDialog>
  );
}

function EditPlan({ plan, close, done }: { plan: Plan; close: () => void; done: () => void }) {
  return (
    <FormDialog
      title={`Edit ${plan.name}`}
      submit="Save"
      close={close}
      action={async (data) => {
        await api("patch", "/api/v1/plans/{id}", {
          path: { id: plan.id },
          body: { name: text(data, "name"), description: text(data, "description") },
        });
        done();
      }}
    >
      {(fields) => (
        <>
          <Field label="Name" name="name" defaultValue={plan.name} error={fields.name} maxLength={80} required />
          <TextArea label="Description" name="description" defaultValue={plan.description ?? ""} error={fields.description} maxLength={500} />
        </>
      )}
    </FormDialog>
  );
}

function RetirePlan({ plan, close, done }: { plan: Plan; close: () => void; done: () => void }) {
  const elsewhere = useMe().billing_elsewhere;
  const retire = plan.status === "active";
  return (
    <FormDialog
      title={`${retire ? "Retire" : "Offer again:"} ${plan.name}`}
      submit={retire ? "Retire plan" : "Offer again"}
      danger={retire}
      close={close}
      action={async () => {
        await api("patch", "/api/v1/plans/{id}", {
          path: { id: plan.id },
          body: { status: retire ? "retired" : "active" },
        });
        done();
      }}
    >
      <p>
        {elsewhere ? (retire
          ? "Nobody new can get this plan. Customers and resellers who have it keep it."
          : "The plan can be given to customers and resellers again."
        ) : retire
          ? "Nobody can order this plan any more, neither from you nor from your resellers. Customers who have it keep it, and it is still renewed."
          : "The plan can be ordered again, for as long as it has a price."}
      </p>
    </FormDialog>
  );
}

/** The platform's plans, and for sellers what they can buy and what it costs them. */
export function Plans() {
  const me = useMe();
  const platform = me.tenant.kind === "platform";
  const manage = may(me, "plans:manage");
  const filters = useFilters();
  const status = platform ? filters.choice("status", ["active", "retired"] as const) : "active";
  const list = useList("/api/v1/plans", { search: filters.get("search"), status });
  const [open, setOpen] = useState<{ what: "create" } | { what: "edit" | "retire" | "price"; plan: Plan } | null>(null);
  const notify = useNotice();
  const close = () => setOpen(null);
  // Another portal has the prices. Here a plan only says what is in it.
  const sells = !me.billing_elsewhere;
  const changed = (message: string) => {
    void list.reload();
    notify(message);
  };

  const offer = (plan: Plan, interval: Interval) => {
    const found = plan.offers.find((offered) => offered.interval === interval);
    return found && price(found);
  };
  const columns: Column<Plan>[] = [
    {
      header: "Plan",
      cell: (plan) => (
        <>
          {plan.name}
          {plan.description && <span className="block text-sm font-normal text-muted-foreground">{plan.description}</span>}
        </>
      ),
    },
    {
      header: "Includes",
      cell: (plan) => (
        <>
          {includes(plan)}
          <span className="block text-sm text-muted-foreground">{includesMore(plan)}</span>
        </>
      ),
    },
    ...(platform
      ? [{
          header: "Status",
          cell: (plan: Plan) => (
            <StatusBadge value={plan.status} map={{ active: ["success", sells ? "For sale" : "In use"], retired: ["neutral", "Retired"] }} />
          ),
        }]
      : [
          { header: "You pay per month", right: true, cell: (plan: Plan) => offer(plan, "month") },
          { header: "You pay per year", right: true, cell: (plan: Plan) => offer(plan, "year") },
        ]),
    ...(manage
      ? [{
          header: "Actions",
          actions: true,
          cell: (plan: Plan) => (
            <span className="flex flex-wrap justify-end gap-1 lg:flex-nowrap">
              {sells && plan.status === "active" && (
                <Button variant="outline" size="sm" aria-label={`Set price for ${plan.name}`} onClick={() => setOpen({ what: "price", plan })}>
                  Set price
                </Button>
              )}
              {platform && (
                <>
                  <Button variant="ghost" size="sm" aria-label={`Edit ${plan.name}`} onClick={() => setOpen({ what: "edit", plan })}>
                    Edit
                  </Button>
                  <Button variant="ghost" size="sm" aria-label={`${plan.status === "active" ? "Retire" : "Offer again:"} ${plan.name}`} onClick={() => setOpen({ what: "retire", plan })}>
                    {plan.status === "active" ? "Retire" : "Offer again"}
                  </Button>
                </>
              )}
            </span>
          ),
        }]
      : []),
  ];
  return (
    <>
      <PageHeader
        title="Plans"
        hint={!sells ? "What a customer gets. Your other portal has the prices, and gives a plan with its name or ID." : platform ? "What can be ordered. A plan is for sale once it has a price." : "What you can buy, and what it costs you without tax. What your customers pay, you decide under “My prices”."}
      >
        {platform && manage && (
          <Button onClick={() => setOpen({ what: "create" })}>
            <PackagePlus aria-hidden />
            New plan
          </Button>
        )}
      </PageHeader>
      <FilterBar>
        <SearchFilter filters={filters} label="Search plans" />
        {platform && (
          <SelectFilter filters={filters} name="status" label="Status" options={[["active", sells ? "For sale" : "In use"], ["retired", "Retired"]]} />
        )}
      </FilterBar>
      <DataTable
        list={list}
        label="Plans"
        columns={columns}
        empty={
          filters.get("search") || filters.get("status")
            ? "No plan matches these filters."
            : platform
              ? `A plan says how many mailboxes, domains and how much storage a customer gets. Create the first one${sells ? ", then give it a price" : ""}.`
              : "Nothing is offered to you yet. Ask your provider which plans you can sell."
        }
      />
      {open?.what === "create" && (
        <CreatePlan
          close={close}
          done={(plan) => {
            changed(`${plan.name} was created. ${sells ? "Give it a price, so that it can be ordered." : "You can give it to customers and resellers now."}`);
          }}
        />
      )}
      {open?.what === "edit" && <EditPlan plan={open.plan} close={close} done={() => changed("The plan was changed.")} />}
      {open?.what === "retire" && (
        <RetirePlan
          plan={open.plan}
          close={close}
          done={() => changed(open.plan.status === "active" ? "The plan was retired." : "The plan is offered again.")}
        />
      )}
      {open?.what === "price" && <PriceDialog plan={open.plan} close={close} done={() => changed("The price was set. It counts for new orders and renewals.")} />}
    </>
  );
}
