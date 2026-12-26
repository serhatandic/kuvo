// What's for sale: the sandbox plans and the work licence. The one place their units, prices and
// machine sizes are written down.

export type PlanId = "starter" | "pro" | "max";
export type Billing = "monthly" | "yearly";

/** The machine a plan gets: what Plans shows and what every provider must give at least. */
export interface PlanSpec {
  vcpu: number;
  memoryGb: number;
  /** Disk space rounded down to the advertised size (a 51 GB disk is listed as 50 GB). */
  diskGb: number;
}

/** How many days an ended plan's data is kept for export, from the plan's end, then deleted. */
export const EXPORT_DAYS = 3;

export interface Plan {
  id: PlanId;
  name: string;
  /** Capacity units the plan takes while held or sold. */
  units: number;
  /** Prices in US cents, before tax. */
  cents: Record<Billing, number>;
  spec: PlanSpec;
  /** Comes with one work licence for its owner. */
  includesLicence: boolean;
  /** What it's for, in one line, as Plans says it under its name. */
  pitch: string;
  /** The plan Plans raises as the one to pick. */
  recommended: boolean;
}

export const PLANS: Record<PlanId, Plan> = {
  starter: {
    id: "starter", name: "Small", units: 1, cents: { monthly: 1900, yearly: 19000 }, spec: { vcpu: 2, memoryGb: 4, diskGb: 50 }, includesLicence: false,
    pitch: "For overnight jobs and builds.",
    recommended: false,
  },
  pro: {
    id: "pro", name: "Medium", units: 2, cents: { monthly: 4900, yearly: 49000 }, spec: { vcpu: 4, memoryGb: 8, diskGb: 50 }, includesLicence: true,
    pitch: "For running several agents at once.",
    recommended: true,
  },
  max: {
    id: "max", name: "Large", units: 4, cents: { monthly: 9900, yearly: 99000 }, spec: { vcpu: 8, memoryGb: 16, diskGb: 110 }, includesLicence: true,
    pitch: "For big repos, long builds and full bot teams.",
    recommended: false,
  },
};

/** The work licence: per person, its own subscription, no capacity. */
export const LICENCE = { name: "Work licence", cents: { monthly: 1200, yearly: 12000 } as Record<Billing, number> };

const licensed = Object.values(PLANS).filter((plan) => plan.includesLicence).map((plan) => `'${plan.id}'`).join(", ");
/** SQL: whether sandbox `s` comes with the work licence (`licence_kept`: a Small bought while it did). */
export const WITH_LICENCE = `(s.plan IN (${licensed}) OR s.licence_kept = 1)`;
/** SQL: whether it still will at its next renewal, when a plan waiting to change starts. */
export const WITH_LICENCE_NEXT = `(CASE WHEN s.pending_plan IS NULL OR s.pending_plan = s.plan THEN ${WITH_LICENCE} ELSE s.pending_plan IN (${licensed}) END)`;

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
