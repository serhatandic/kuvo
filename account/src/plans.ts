// The plans for sale: the one place their units, prices and machine sizes are written down.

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
}

export const PLANS: Record<PlanId, Plan> = {
  starter: { id: "starter", name: "Starter", units: 1, cents: { monthly: 1900, yearly: 19000 }, boatSize: "small" },
  pro: { id: "pro", name: "Pro", units: 2, cents: { monthly: 4900, yearly: 49000 }, boatSize: "default" },
  max: { id: "max", name: "Max", units: 4, cents: { monthly: 9900, yearly: 99000 }, boatSize: "large" },
};

export const PLAN_IDS = Object.keys(PLANS) as PlanId[];
export const SMALLEST_PLAN_UNITS = Math.min(...PLAN_IDS.map((id) => PLANS[id].units));

export function parsePlanId(value: unknown): PlanId | null {
  return typeof value === "string" && Object.hasOwn(PLANS, value) ? (value as PlanId) : null;
}

export function parseBilling(value: unknown): Billing | null {
  return value === "monthly" || value === "yearly" ? value : null;
}
