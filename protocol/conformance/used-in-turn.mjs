// A setup of several computers that take turns at being its main one, on the in-memory relay.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

export const fromMac = { "x-kuvo-from": "mac" };

/** One setup, none started yet. Studio, its main, is off. */
export async function usedInTurn(t, { canonical = false, names = ["Studio", "Lab", "Spare", "Attic"], startRelay } = {}) {
  const { computer, relay, leases } = await bench(t, { relay: startRelay });
  const all = [];
  let seeded;
  for (const [n, name] of names.entries()) {
    all.push(await computer(name, undefined, undefined, { canonical }));
    const row = seedPeerSetup(all[n].home, relay.url, n + 1, names.length, undefined, {}, ({ boxes }) => {
      boxes.forEach((box, i) => { box.name ??= names[i]; });
    });
    // (Its OpenCode's stand-in is the bench's, and holds up an erase.)
    if (canonical) fs.rmSync(path.join(all[n].home, "run/engine.json"), { force: true });
    seeded ??= row;
  }
  const link = box => readSetup(path.join(box.home, "run/link.json"));
  const { id } = link(all[0]).setup;
  if (!startRelay) leases.seed({ id, primary: seeded.main.key, sign: seeded.main.sign },
    Object.fromEntries(seeded.rows.map(row => [row.key, row.sign])), 1);
  const computers = all.map((box, n) => ({
    box, key: seeded.rows[n].key, address: Buffer.from(seeded.rows[n].address, "base64url"),
    link: () => link(box),
    work: path.join(box.home, "bots/bot_kept/notes.md"),
    /** Takes another out of the setup, `erase`: with all it has. Says when it's done with. */
    async removes(other, erase) {
      const operation = Buffer.from(other.key, "base64url").subarray(0, 16).toString("base64url");
      const removed = await this.ask("POST", `kuvo/computers/${other.key}/unlink${erase ? "-and-wipe" : ""}`, { operation }, fromMac);
      assert.equal(removed.status, 200, removed.text);
    },
    knowsOf: other => other.key in (link(box).shared.membershipAndAccess.value.removals ?? {}),
    knowsGone: other => link(box).shared.membershipAndAccess.value.removals?.[other.key]?.delivered === true,
    async start(kuvo, overrides) {
      this.process = box.start(kuvo, overrides);
      this.ask = box.connect(await this.process.ready());
    },
    follows(main, epoch) {
      const { setup } = link(box);
      return setup?.primary === main.key && setup.epoch === epoch;
    },
    /** The main has been gone for long: this one takes over from what it knows. */
    async leads(epoch, kuvo) {
      leases.advance(400_000);
      await this.start(kuvo);
      await until(() => this.follows(this, epoch), `it never led as ${epoch}`, 120_000, 250);
    },
    async writes(value) {
      const route = "kuvo/settings/instructions";
      const at = (await this.ask("GET", route)).json.groups[0].rows[0];
      const change = await this.ask("PATCH", route, { row: at.id, was: at.revision, value });
      assert.equal(change.status, 200, change.text);
    },
    has(value) {
      return until(() => link(box).shared.setupInstructions?.value.text === value, `“${value}” never came`, 60_000, 250);
    },
    async adds(title) {
      let answer;
      await until(async () => (answer = await this.ask("POST", "kuvo/work-queue/items", { operation: title.replace(/[^a-z]+/gi, "-"), title }, { "x-kuvo-from": "app" })).status === 200,
        () => answer.text, 60_000, 500);
    },
    async lists(...titles) {
      let now;
      await until(async () => {
        now = (await this.ask("GET", "kuvo/work-queue?owner=all")).json?.items?.map(item => item.title).sort();
        return JSON.stringify(now) === JSON.stringify(titles.sort());
      }, () => `it lists ${now}, not ${titles}`, 60_000, 500);
    },
  }));
  const [studio, lab, spare, attic] = computers;
  for (const each of computers) write(each.work, "keep this work");
  const holder = () => (startRelay ? relay.lease(id) : leases.leaseFor(id))?.holder;
  return { id, studio, lab, spare, attic, computers, relay, leases, holder };
}

export const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
/** What was said about a removal from one computer to another, and how many bytes that was. */
export function removalMail(relay, from, to) {
  const mails = relay.delivered.filter(mail => mail.from.equals(from.address) && mail.to.equals(to.address)
    && mail.payload.subarray(5, 21).equals(Buffer.from("kuvo-removal-v1\0")));
  return { messages: mails.length, bytes: mails.reduce((all, mail) => all + mail.payload.length, 0) };
}
/** What one asked the relay since `from`, a place in `leases.calls`. */
export const askedOf = (leases, who, from = 0) => leases.calls.slice(from).filter(call => call.computer === who.key);
