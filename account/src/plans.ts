// What's for sale: the sandbox plans and the work licence. The one place their units, prices and
// machine sizes are written down.

export type PlanId = "starter" | "pro" | "max";
export type Billing = "monthly" | "yearly";
/** The machine size each plan runs on at boat. */
export type BoatSize = "small" | "default" | "large";

/** The machine a plan gets: what Plans shows and what every provider must give at least. */
export interface PlanSpec {
  vcpu: number;
  memoryGb: number;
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
  boatSize: BoatSize;
  spec: PlanSpec;
  /** Comes with one work licence for its owner. */
  includesLicence: boolean;
  /** Its price is a launch price: whoever subscribes at it keeps it while they stay subscribed. */
  launchPrice: boolean;
  /** What it's for, in one line, as Plans says it under its name. */
  pitch: string;
  /** What it gets you, in a few short points. */
  points: string[];
  /** A limit worth knowing, said quietly under the points; none: nothing to say. */
  note: string | null;
  /** The plan Plans raises as the one to pick. */
  recommended: boolean;
}

export const PLANS: Record<PlanId, Plan> = {
  starter: {
    id: "starter", name: "Starter", units: 1, cents: { monthly: 1900, yearly: 19000 }, boatSize: "small", spec: { vcpu: 2, memoryGb: 4, diskGb: 51 }, includesLicence: false, launchPrice: true,
    pitch: "One sandbox of your own, ready whenever you are, for overnight jobs and personal builds.",
    points: ["Works while your laptop sleeps", "Joins your Computers list"],
    note: "Personal projects only",
    recommended: false,
  },
  pro: {
    id: "pro", name: "Pro", units: 2, cents: { monthly: 4900, yearly: 49000 }, boatSize: "default", spec: { vcpu: 4, memoryGb: 8, diskGb: 51 }, includesLicence: true, launchPrice: true,
    pitch: "A faster sandbox and the work licence, for commercial work and parallel agents.",
    points: ["Everything in Starter", "Twice the CPUs and memory", "Work licence included"],
    note: null,
    recommended: true,
  },
  max: {
    id: "max", name: "Max", units: 4, cents: { monthly: 9900, yearly: 99000 }, boatSize: "large", spec: { vcpu: 8, memoryGb: 16, diskGb: 111 }, includesLicence: true, launchPrice: true,
    pitch: "A heavy sandbox for big repos, long builds and full bot teams.",
    points: ["Everything in Pro", "Twice Pro's CPUs and memory", "Room for big repos and builds"],
    note: null,
    recommended: false,
  },
};

/** The work licence: per person, its own subscription, no capacity. */
export const LICENCE = { name: "Work licence", cents: { monthly: 1200, yearly: 12000 } as Record<Billing, number>, launchPrice: true };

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
