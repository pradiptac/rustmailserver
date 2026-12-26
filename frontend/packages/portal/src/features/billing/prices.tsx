"use client";

import { Tag } from "lucide-react";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, optional, Select, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { Picker } from "../../components/picker";
import { useMe } from "../../components/shell";
import { DataTable, type Column } from "../../components/table";
import { Screen } from "../../components/ui";
import { api } from "../../lib/api";
import type { Interval, Plan, PlanPrice } from "../../lib/api-types";
import { money, paise } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { may } from "../../lib/roles";
import { useApi, useList } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { amount, IntervalSelect, MoneyField, optionalAmount, PAID, price, rupees } from "./parts";

type Buyer = { reseller?: string; customer?: string };

/** What is left of a price: "₹100.00 (25 %)". Says it in words if it is a loss. */
function margin(sale: number, cost: number) {
  const left = sale - cost;
  if (left < 0) return `${money(-left)} loss`;
  return sale > 0 ? `${money(left)} (${Math.floor((left * 100) / sale)} %)` : money(0);
}

/** The margin of `margin` as a picture: what is left of the price, or a loss. The words stand above it. */
function Share({ sale, cost }: { sale: number; cost: number }) {
  const loss = sale < cost;
  const paid = sale > 0 ? (Math.min(sale, cost) / Math.max(sale, cost)) * 100 : 0;
  return (
    <svg className="h-2 w-full overflow-hidden rounded-full" aria-hidden>
      <rect width={`${paid}%`} height="100%" className="fill-muted-foreground/40" />
      <rect x={`${paid}%`} width={`${100 - paid}%`} height="100%" className={loss ? "fill-destructive" : "fill-chart-1"} />
    </svg>
  );
}

/** `plan` or `current` decide what the price is for; without them, people choose. */
export function PriceDialog({ plan, current, buyer = {}, close, done }: {
  plan?: Plan;
  current?: PlanPrice;
  buyer?: Buyer;
  close: () => void;
  done: () => void;
}) {
  const me = useMe();
  const plans = useApi("/api/v1/plans", { query: { status: "active", limit: 200 } });
  const [chosen, setChosen] = useState(plan?.id ?? current?.plan ?? "");
  const [interval, setInterval] = useState<Interval>(current?.interval ?? "month");
  const [base, setBase] = useState(current ? rupees(current.base_minor) : "");
  const [extra, setExtra] = useState(current?.extra_mailbox_minor != null ? rupees(current.extra_mailbox_minor) : "");
  const fixed: Buyer = current ? { reseller: current.reseller ?? undefined, customer: current.customer ?? undefined } : buyer;
  const everybody = !fixed.customer && !fixed.reseller;
  const [who, setWho] = useState<"all" | "customer" | "reseller">("all");
  const resellers = me.tenant.kind !== "reseller" && may(me, "resellers:read");

  const cost = (plans.data?.find((one) => one.id === chosen) ?? plan)?.offers.find((offer) => offer.interval === interval);
  const typed = paise(base);
  const typedExtra = paise(extra);
  return (
    <FormDialog
      title={current ? `Replace the price of ${current.plan_display_name}` : plan ? `Price for ${plan.name}` : "Set a price"}
      submit="Set price"
      close={close}
      action={async (data) => {
        await api("post", "/api/v1/prices", {
          body: {
            plan: chosen,
            interval,
            base_minor: amount(data, "base_minor"),
            extra_mailbox_minor: optionalAmount(data, "extra_mailbox_minor"),
            plan_name: optional(data, "plan_name"),
            ...fixed,
            ...(everybody && who !== "all" ? { [who]: text(data, "buyer") } : {}),
          },
        });
        done();
      }}
    >
      {(fields) => (
        <>
          {!plan && !current && (
            <Select label="Plan" name="plan" value={chosen} onChange={(event) => setChosen(event.target.value)} error={fields.plan} required>
              <option value="">{plans.data ? "Choose a plan" : "Loading…"}</option>
              {plans.data?.map((one) => (
                <option key={one.id} value={one.id}>{one.name}</option>
              ))}
            </Select>
          )}
          {!current && <IntervalSelect value={interval} onChange={(event) => setInterval(event.target.value as Interval)} />}
          {current ? (
            <p>
              For {current.buyer_name ?? "all buyers"}, paid {PAID[current.interval].toLowerCase()}. Running subscriptions keep
              their price until they are renewed.
            </p>
          ) : (
            everybody && (
              <Select label="For" value={who} onChange={(event) => setWho(event.target.value as typeof who)} hint="A price for one buyer wins over the price for all.">
                <option value="all">Everybody who buys from me</option>
                <option value="customer">One customer</option>
                {resellers && <option value="reseller">One reseller</option>}
              </Select>
            )
          )}
          {who !== "all" && (
            <Picker
              key={who}
              name="buyer"
              label={who === "customer" ? "Customer" : "Reseller"}
              hint="Only those who buy directly from you."
              error={fields.customer ?? fields.reseller}
              find={async (search) =>
                who === "customer"
                  ? (await api("get", "/api/v1/customers", { query: { search, limit: 50, reseller: me.tenant.id ?? undefined } }))
                      .filter((row) => row.status !== "closed" && (me.tenant.id || !row.reseller))
                  : (await api("get", "/api/v1/resellers", { query: { search, limit: 50 } }))
                      .filter((row) => row.status !== "closed" && row.id !== me.tenant.id && !row.parent)
              }
            />
          )}
          <MoneyField
            label={`Price ${interval === "month" ? "per month" : "per year"}, without tax`}
            name="base_minor"
            value={base}
            onChange={(event) => setBase(event.target.value)}
            error={fields.base_minor}
            hint={
              cost &&
              `You pay ${money(cost.base_minor)}.${typed === null ? "" : ` Your margin: ${margin(typed, cost.base_minor)}.`}`
            }
            required
          />
          {cost && typed !== null && <Share sale={typed} cost={cost.base_minor} />}
          <MoneyField
            label="Each extra mailbox (optional)"
            name="extra_mailbox_minor"
            value={extra}
            onChange={(event) => setExtra(event.target.value)}
            error={fields.extra_mailbox_minor}
            hint={
              cost?.extra_mailbox_minor != null
                ? `You pay ${money(cost.extra_mailbox_minor)} for each.${typedExtra === null ? "" : ` Your margin: ${margin(typedExtra, cost.extra_mailbox_minor)}.`} Leave it empty if there are none for sale.`
                : "Beyond the ones that the plan includes. Leave it empty if there are none for sale."
            }
          />
          <Field
            label="Your name for the plan (optional)"
            name="plan_name"
            defaultValue={current?.plan_name ?? ""}
            error={fields.plan_name}
            hint="Your buyers see this name."
            maxLength={80}
          />
        </>
      )}
    </FormDialog>
  );
}

/** What this seller asks from those right below it. */
export function Prices({ plan, reseller, customer, section }: {
  plan?: string;
  reseller?: string;
  customer?: string;
  section?: boolean;
}) {
  const me = useMe();
  const platform = me.tenant.kind === "platform";
  const manage = may(me, "plans:manage");
  const list = useList("/api/v1/prices", { plan, reseller, customer });
  const plans = useApi("/api/v1/plans", platform ? null : { query: { limit: 200 } });
  const [open, setOpen] = useState<"new" | { what: "replace" | "end"; price: PlanPrice } | null>(null);
  const notify = useNotice();
  const close = () => setOpen(null);
  const changed = (message: string) => {
    void list.reload();
    notify(message);
  };
  const costOf = (row: PlanPrice) =>
    plans.data?.find((one) => one.id === row.plan)?.offers.find((offer) => offer.interval === row.interval);

  const single = Boolean(reseller || customer);
  const columns: Column<PlanPrice>[] = [
    { header: "Plan", cell: (row) => row.plan_display_name },
    ...(single
      ? []
      : [{
          header: "For",
          cell: (row: PlanPrice) =>
            row.customer || row.reseller ? (
              <LinkTo to={row.customer ? "customer" : "reseller"} id={row.customer ?? row.reseller}>{row.buyer_name}</LinkTo>
            ) : (
              "Everybody"
            ),
        }]),
    { header: "Paid", cell: (row) => PAID[row.interval] },
    { header: "Price", right: true, cell: price },
    ...(platform
      ? []
      : [
          { header: "You pay", right: true, cell: (row: PlanPrice) => { const cost = costOf(row); return cost && price(cost); } },
          {
            header: "Margin",
            right: true,
            cell: (row: PlanPrice) => {
              const cost = costOf(row);
              if (!cost) return plans.data && "Not offered to you";
              const text = margin(row.base_minor, cost.base_minor);
              return <span className={row.base_minor < cost.base_minor ? "font-medium text-destructive" : ""}>{text}</span>;
            },
          },
        ]),
    ...(manage
      ? [{
          header: "Actions",
          actions: true,
          cell: (row: PlanPrice) => (
            <span className="flex flex-wrap justify-end gap-1">
              <Button variant="outline" size="sm" aria-label={`Replace the price of ${row.plan_display_name} for ${row.buyer_name ?? "everybody"}`} onClick={() => setOpen({ what: "replace", price: row })}>
                Replace
              </Button>
              <Button variant="ghost" size="sm" aria-label={`End the price of ${row.plan_display_name} for ${row.buyer_name ?? "everybody"}`} onClick={() => setOpen({ what: "end", price: row })}>
                End
              </Button>
            </span>
          ),
        }]
      : []),
  ];
  return (
    <Screen
      section={section}
      title={single ? "Own prices" : platform ? "Prices" : "My prices"}
      hint={
        platform
          ? "What resellers and direct customers pay the platform, without tax."
          : `What you ask from those who buy from you, without tax. ${me.tenant.kind === "master" ? "Resellers pay it from their wallet; you" : "You"} bill your customers yourself.`
      }
      actions={
        manage && (
          <Button variant={section ? "outline" : "default"} onClick={() => setOpen("new")}>
            <Tag aria-hidden />
            Set a price
          </Button>
        )
      }
    >
      <DataTable
        list={list}
        label="Prices"
        columns={columns}
        empty={
          single
            ? "No price of its own: the prices for everybody apply."
            : platform
              ? "A plan can only be ordered once it has a price. Set the first one."
              : me.tenant.kind === "master"
                ? "Your resellers can only order plans that you have given a price. What your own customers pay you is shown with their subscriptions. Set the first one."
                : "What your customers pay you is shown with their subscriptions, so that you can see your margin. Set the first one."
        }
      />
      {open === "new" && <PriceDialog buyer={{ reseller, customer }} close={close} done={() => changed("The price was set. It counts for new orders and renewals.")} />}
      {open && open !== "new" && open.what === "replace" && (
        <PriceDialog current={open.price} close={close} done={() => changed("The price was replaced. Running subscriptions change with their renewal.")} />
      )}
      {open && open !== "new" && open.what === "end" && (
        <FormDialog
          title={`End the price of ${open.price.plan_display_name}`}
          submit="End price"
          danger
          close={close}
          action={async () => {
            await api("delete", "/api/v1/prices/{id}", { path: { id: open.price.id } });
            changed("The price was ended.");
          }}
        >
          {open.price.buyer_name ? (
            <p>{open.price.buyer_name} then pays the price for everybody, if there is one.</p>
          ) : me.tenant.kind === "reseller" ? (
            <p>Subscriptions of your customers go on. From their next renewal, no price is shown with them.</p>
          ) : (
            <p>
              Without a price, {platform ? "nobody" : "no reseller"} can order {open.price.plan_display_name} from you ({PAID[open.price.interval].toLowerCase()}), and
              what was bought at it <strong>cannot be renewed</strong>. The mail of those customers is blocked 7 days after the end of the
              period.{!platform && " Subscriptions of your own customers go on."}
            </p>
          )}
        </FormDialog>
      )}
    </Screen>
  );
}
