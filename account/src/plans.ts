// What's for sale: the sandbox plans and the work licence. The one place their units, prices and
// machine sizes are written down.

export type PlanId = "starter" | "pro" | "max";
export type Billing = "monthly" | "yearly";
/** The machine size each plan runs on at boat. */
export type BoatSize = "small" | "default" | "large";

export interface Plan {
  id: PlanId;
  name: string;
  /** Capacity units the plan takes while held or sold. */
  units: number;
  /** Prices in US cents, before tax. */
  cents: Record<Billing, number>;
  boatSize: BoatSize;
  /** Comes with one work licence for its owner. */
  includesLicence: boolean;
}

export const PLANS: Record<PlanId, Plan> = {
  starter: { id: "starter", name: "Starter", units: 1, cents: { monthly: 1900, yearly: 19000 }, boatSize: "small", includesLicence: false },
  pro: { id: "pro", name: "Pro", units: 2, cents: { monthly: 4900, yearly: 49000 }, boatSize: "default", includesLicence: true },
  max: { id: "max", name: "Max", units: 4, cents: { monthly: 9900, yearly: 99000 }, boatSize: "large", includesLicence: true },
};

/** The work licence: per person, its own subscription, no capacity. */
export const LICENCE = { name: "Work licence", cents: { monthly: 1200, yearly: 12000 } as Record<Billing, number> };

export const PLAN_IDS = Object.keys(PLANS) as PlanId[];
export const BILLINGS: Billing[] = ["monthly", "yearly"];
export const SMALLEST_PLAN_UNITS = Math.min(...PLAN_IDS.map((id) => PLANS[id].units));

/** Something Creem sells for us: a sandbox plan on a billing period, or the licence on one. */
export type Product = { kind: "sandbox"; plan: PlanId; billing: Billing } | { kind: "licence"; billing: Billing };

/** The products' names in settings (`CREEM_PRODUCTS`): `starter_monthly`, …, `licence_yearly`. */
export function productKey(product: Product): string {
  return `${product.kind === "sandbox" ? product.plan : "licence"}_${product.billing}`;
}

export const PRODUCTS: Product[] = [
  ...PLAN_IDS.flatMap((plan) => BILLINGS.map((billing): Product => ({ kind: "sandbox", plan, billing }))),
  ...BILLINGS.map((billing): Product => ({ kind: "licence", billing })),
];

export function parsePlanId(value: unknown): PlanId | null {
  return typeof value === "string" && Object.hasOwn(PLANS, value) ? (value as PlanId) : null;
}

export function parseBilling(value: unknown): Billing | null {
  return value === "monthly" || value === "yearly" ? value : null;
}
