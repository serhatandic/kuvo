// The seam slice 4 fills: watching boat (the machines' provider) for reasons to stop selling.
// Starting and stopping machines will follow the sandboxes' state in the database (a live
// sandbox may run; an ended one is stopped), so billing never calls boat directly.

export type BoatAlarmKind = "boat_balance" | "boat_refused" | "boat_starts";

export interface BoatAlarm {
  kind: BoatAlarmKind;
  reason: string;
}

export interface BoatWatch {
  /** Called every minute: boat balance under 7 days of spend, a refused create, starts above 80% of today's limit. */
  alarms(): Promise<BoatAlarm[]>;
}

/** Until slice 4 there is no boat client, so nothing to watch. */
export const noBoatWatch: BoatWatch = { alarms: async () => [] };
