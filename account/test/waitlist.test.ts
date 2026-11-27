import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { endSandbox, recordSale } from "../src/sales.ts";
import { admin, call, hold, minuteCron, overview, setCapacity, signIn } from "./http.ts";
import { clock, depsFor, mail } from "./worker.ts";

const join = (email: string, plan: string, ip = "198.51.100.7") => call("POST", "/v1/waitlist", { body: { email, plan }, ip });

/** Who has had a "there's room" mail, in the order sent. */
const roomMails = () => mail.sent.filter((m) => m.subject.startsWith("There's room")).map((m) => m.to);

describe("the waitlist", () => {
  it("waitlist order and notifying the next who fit", async () => {
    expect((await join("ann@example.com", "pro")).status).toBe(202);
    await join("bob@example.com", "max");
    await join("cal@example.com", "starter");
    await join("dot@example.com", "starter");
    // No duplicates: joining again changes the plan and keeps the place.
    await join("Ann@Example.com", "pro");
    expect((await overview()).waitlist).toEqual({ waiting: 4, notified: 0 });
    expect(roomMails()).toEqual([]);

    // 3 free units: Ann (2) fits, Bob (4) doesn't and keeps his place, Cal (1) fits; then nothing is left.
    await setCapacity(3);
    expect(roomMails()).toEqual(["ann@example.com", "cal@example.com"]);
    expect(mail.to("ann@example.com")[0]!.subject).toBe("There's room for a Kuvo Pro sandbox");

    // Capacity rises: the next in order who fit.
    await setCapacity(8);
    expect(roomMails()).toEqual(["ann@example.com", "cal@example.com", "bob@example.com", "dot@example.com"]);
    expect((await overview()).waitlist).toEqual({ waiting: 0, notified: 4 });

    // Nobody is mailed twice for the same wait.
    await setCapacity(9);
    expect(roomMails()).toHaveLength(4);
  });

  it("units freed by a cancelled hold, an expired hold or an ended sandbox reach the next in line", async () => {
    await setCapacity(2);
    const [ana, ben] = [await signIn("ana@example.com"), await signIn("ben@example.com")];
    const anaHold = await hold(ana, "pro");
    await join("w1@example.com", "starter");
    await join("w2@example.com", "pro");
    await join("w3@example.com", "pro");
    expect(roomMails()).toEqual([]);

    await call("DELETE", `/v1/holds/${anaHold.json.id}`, { token: ana });
    expect(roomMails()).toEqual(["w1@example.com"]);

    const benHold = await hold(ben, "pro");
    clock.advance(60 * 60_000);
    await minuteCron();
    expect(roomMails()).toEqual(["w1@example.com", "w2@example.com"]);

    clock.advance(60 * 60_000);
    const sold = await recordSale(depsFor(env), (await hold(ana, "pro")).json.id);
    expect(benHold.status).toBe(201);
    await endSandbox(depsFor(env), sold.sandboxId);
    expect(roomMails()).toEqual(["w1@example.com", "w2@example.com", "w3@example.com"]);
  });

  it("no mail while sales are paused; ending the pause lets the list move", async () => {
    await setCapacity(0);
    await join("pia@example.com", "starter");
    const paused = await admin("POST", "/pauses", { reason: "Quiet week" });
    await setCapacity(5);
    expect(roomMails()).toEqual([]);
    await admin("POST", `/pauses/${paused.json.pauses[0].id}/end`);
    expect(roomMails()).toEqual(["pia@example.com"]);
  });

  it("signed in, one click joins with the account's email; leaving takes the entry off", async () => {
    const token = await signIn("quinn@example.com");
    expect((await call("POST", "/v1/waitlist", { token, body: { plan: "max" } })).status).toBe(202);
    expect((await overview()).waitlist.waiting).toBe(1);
    expect((await call("DELETE", "/v1/waitlist", { token })).status).toBe(204);
    expect((await overview()).waitlist.waiting).toBe(0);
  });

  it("joins from one IP are limited to 10 every 15 minutes", async () => {
    for (let i = 0; i < 10; i++) expect((await join(`r${i}@example.com`, "starter", "192.0.2.9")).status).toBe(202);
    expect((await join("r10@example.com", "starter", "192.0.2.9")).json.error).toBe("rate_limited");
    expect((await join("bad", "starter")).json.error).toBe("invalid_email");
    expect((await join("ok@example.com", "huge")).json.error).toBe("invalid_request");
  });
});
