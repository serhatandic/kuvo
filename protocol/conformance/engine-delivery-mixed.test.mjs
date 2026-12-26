// Held messages between a computer on this release and one still on the earlier Kuvo, both ways
// (#5160): a draft sent to a conversation on the other computer, and an addressed message, wait
// on the sending computer, then reach the conversation's agent there and their receipts settle.
// The box under test (KUVO_BOX_BIN) is one side; KUVO_LEAD_BIN, the TypeScript box by default,
// is the other.
import { releasedFixture } from "./released-pack.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";
import { boxBinary, serving, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const otherFile = process.env.KUVO_LEAD_BIN || releasedFixture("kuvo-link.js");
const other = fs.existsSync(otherFile) ? boxBinary(otherFile) : null;
const skip = !other ? "no other box (KUVO_LEAD_BIN)" : other.typescript && process.platform === "win32" ? "the TypeScript box doesn't run on native Windows" : false;
const headers = { "x-kuvo-from": "app" };
const heard = (agents, text) => agents.inputs().filter(input => input.includes(text)).length;

/** Two computers in one setup, the conversation on the owner's agent; `ownerOther`: the owner
 * runs the other box, else the listing computer does. */
async function pair(t, session, ownerOther) {
  const { computer, leases } = await bench(t, { agents: true });
  const listing = await computer("Listing", ownerOther ? undefined : other);
  const owner = await computer("Owner", ownerOther ? other : undefined);
  const listingBox = listing.start();
  const primary = listing.connect(await serving(listingBox));
  const setup = await primary("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invitation = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invitation.status, 201, invitation.text);
  await until(() => leases.leaseFor(setup.json.setup), "The listing computer did not claim its setup.");
  // Bun 1.3.14 calls the old installer's onclose synchronously inside its success
  // handler. Enroll with today's installer, then run the released resident as-is.
  const joined = await owner.join(invitation.json.code, other.typescript ? { joinWith: boxBinary() } : {});
  assert.equal(joined.code, 0, joined.log);
  owner.agents.seed(session, { directory: owner.home });
  const target = owner.connect(await serving(owner.start()));
  const membership = await target("GET", "kuvo/setup");
  assert.equal(membership.status, 200, membership.text);
  const key = membership.json.you.key;
  await until(async () => {
    const listed = await primary("GET", "kuvo/sessions/" + session + "/location", undefined, headers);
    return listed.json?.on?.id === key && listed.json.on.away === false;
  }, "The listing computer never learned where the conversation is.", 60000, 250);
  return { primary, owner, key };
}

async function delivers(t, ownerOther) {
  const session = ownerOther ? "ses_toEarlier" : "ses_fromEarlier";
  const { primary, owner, key } = await pair(t, session, ownerOther);
  const base = "kuvo/sessions/" + session;
  const draft = { id: "msg_heldDraft", text: "Held for the other computer", message: {} };
  const saved = await primary("POST", base + "/delivery?computer=" + key, draft, headers);
  assert.equal(saved.status, 202, saved.text);
  const text = { id: "msg_heldAddressed", words: "An addressed message" };
  const addressed = await primary("POST", `kuvo/data/messages?session=${session}&computer=${key}`, text, headers);
  assert.equal(addressed.status, 202, addressed.text);
  for (const operation of [saved.json.operation, addressed.json.operation]) {
    const settled = await until(async () => {
      const receipt = await primary("GET", "kuvo/data/messages/" + operation, undefined, headers);
      return receipt.json?.status !== "pending" && receipt.json;
    }, "A held message's receipt never settled.", 60000, 250);
    assert.equal(settled.status, "committed", JSON.stringify(settled));
  }
  const expected = [draft.text, text.words];
  await until(() => expected.every(said => heard(owner.agents, said) > 0),
    "Both held messages must reach the agent.", 30000);
  for (const said of expected) assert.equal(heard(owner.agents, said), 1, said);
}

test("a message held here for a conversation on a computer still on the earlier Kuvo reaches it", { timeout: 180000, skip }, async t => {
  await delivers(t, true);
});

test("a message held on a computer still on the earlier Kuvo reaches a conversation here", { timeout: 180000, skip }, async t => {
  await delivers(t, false);
});
