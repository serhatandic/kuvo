// The main computer lets in only a computer somebody approved: with a setup code or
// as a sandbox of this setup. The test switch that hands out whole invitations is off on every main
// here.
import { readSetup } from "./setup-store.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import { test } from "node:test";
import { SetupCodes } from "../../relay/src/setup-code.ts";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { rentedSandbox } from "./rented-sandbox.mjs";

const app = { "x-kuvo-from": "app" };
const listening = async (t, handle) => {
  const server = createServer(handle);
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  // (A computer still running keeps its connection in use: closing alone would wait for it.)
  t.after(() => new Promise(resolve => { server.close(resolve); server.closeAllConnections(); }));
  return server.address().port;
};
const linkOf = box => readSetup(path.join(box.home, "run", "link.json"));

async function approving(t, options) {
  const codes = new SetupCodes();
  const port = await listening(t, (request, response) => codes.handle(request, response, "127.0.0.1"));
  const { computer, leases, relay } = await bench(t, options);
  // `older`: hands out and takes whole invitations, as a computer still on beta.100 does.
  const add = (name, { older = false, binary, ...env } = {}, how) => computer(name, binary,
    () => ({ KUVO_TEST_INVITATIONS: older ? "1" : "0", KUVO_TEST_SETUP_PORT: String(port), ...env }), how);
  const open = async box => box.connect(await box.start().ready());
  const post = (ask, route, body) => ask("POST", "kuvo/computers/add/" + route, body, app, 60000);
  const issue = async ask => {
    const reply = await post(ask, "code", { short: true });
    assert.equal(reply.status, 201, reply.text);
    return reply.json;
  };
  // Types a code of `ask`'s on `box` in the terminal and allows it there.
  const join = async (ask, box, { command = box.join, allow = pair => pair("approve") } = {}) => {
    const { code, ticket } = await issue(ask);
    let asked, decided;
    const outcome = await command(code, { afterStart: async child => {
      const pair = (action, request = asked?.request) => post(ask, "pairing", { ticket, action, request });
      asked = await until(async () => {
        const poll = await pair("poll");
        return poll.json?.state === "request" && poll.json;
      }, () => child.log());
      decided = await allow(pair);
    } });
    return { outcome, decided };
  };
  const setup = async ask => (await ask("GET", "kuvo/setup")).json;
  return { add, open, post, join, setup, leases, relay };
}

const lead = boxBinary(process.env.KUVO_LEAD_BIN);
test("the current installer joins a main that issues short codes after approval", {
  timeout: 60000, skip: lead.typescript && "The TypeScript main predates short codes.",
}, async t => {
  const { add, open, setup, join } = await approving(t);
  const studio = await add("Studio", { binary: lead });
  const lab = await add("Lab", { KUVO_TEST_INVITATIONS: "1" });
  const main = await open(studio);
  const before = await setup(main);
  const { decided, outcome } = await join(main, lab, {
    command: async (code, options) => {
      // The remote work fixtures expect a whole invitation. Waiting here for an
      // installer with a short code would leave nobody to approve the request.
      await assert.rejects(lab.join(code), /approval/);
      return lab.join(code, options);
    },
    allow: async pair => {
      assert.equal((await setup(main)).computers.length, 1);
      return pair("approve");
    },
  });
  assert.equal(decided.status, 200, decided.text);
  assert.equal(decided.json.state, "approved", decided.text);
  assert.equal(outcome.code, 0, outcome.log);
  const member = await setup(await open(lab));
  assert.equal(member.setup, before.setup);
  assert.equal(member.you.key, decided.json.key);
  assert.ok(member.computers.some(row => row.key === before.you.key));
  assert.ok((await setup(main)).computers.some(row => row.key === member.you.key));
});

test("an invitation nobody approved is refused, and a code approved on another computer works", { timeout: 120000 }, async t => {
  const { add, open, post, join, setup, relay } = await approving(t);
  const [studio, desk, workshop] = [await add("Studio"), await add("Desk", { older: true }), await add("Workshop", { older: true })];
  const main = await open(studio);
  const first = await join(main, desk);
  assert.equal(first.outcome.code, 0, first.outcome.log);
  const member = await open(desk);
  // Desk asks the main for an invitation and hands it out whole. No one is shown who uses it.
  const raw = await until(async () => {
    const reply = await post(member, "code", {});
    return reply.status === 201 && reply.json.code;
  }, "Desk got no invitation from Studio.", 60000);
  assert.ok(raw.startsWith("kuvo-add-1."));
  const refused = await workshop.join(raw);
  assert.notEqual(refused.code, 0);
  assert.match(refused.log, /Nobody approved this computer/);
  assert.equal((await setup(main)).computers.length, 2);
  assert.equal(linkOf(workshop).installerClaim, undefined, "nothing here keeps it from trying a new code");

  // Approved on Desk. The main notes it, its first answer is lost, and Desk asks again by itself.
  const address = key => Buffer.from(linkOf(studio).shared.membershipAndAccess.value.boxes.find(row => row.key === key).address, "base64url");
  const { computers, you } = await setup(main);
  const [mainAt, deskAt] = [address(you.key), address(computers.find(row => row.key !== you.key).key)];
  const approvals = () => Object.values(linkOf(studio).installerInvites).filter(invite => invite.approved);
  const before = approvals().length;
  const sent = [];
  let lost = 0;
  const watched = [
    relay.intercept(deskAt, mainAt, ({ payload }) => { sent.push(["asked", payload.length]); return false; }),
    relay.intercept(mainAt, deskAt, ({ payload }) => {
      const drop = !lost && approvals().length > before;
      sent.push([drop ? "lost" : "answered", payload.length]);
      lost += drop;
      return drop;
    }),
  ];
  const second = await join(member, workshop, { allow: async pair => {
    sent.length = 0;
    const decided = await pair("approve");
    t.diagnostic("mail between the two while approving: " + JSON.stringify(sent));
    return decided;
  } });
  watched.forEach(stop => stop());
  assert.equal(lost, 1);
  assert.equal(second.decided.status, 200, second.decided.text);
  assert.equal(second.outcome.code, 0, second.outcome.log);
  assert.deepEqual(approvals().at(-1) && approvals().map(invite => invite.approved.key).includes(second.decided.json.key), true);
  assert.ok((await setup(main)).computers.some(row => row.key === second.decided.json.key));
});

test("approving while the main computer is away lets nobody in and can be tried again", { timeout: 120000 }, async t => {
  const { add, open, join, setup, relay } = await approving(t);
  const [studio, desk, workshop] = [await add("Studio"), await add("Desk"), await add("Workshop")];
  const main = await open(studio);
  assert.equal((await join(main, desk)).outcome.code, 0);
  const member = await open(desk);
  await until(async () => (await member("GET", "kuvo/computers")).json.computers.every(row => row.reach !== "away" && (row.here || row.reach === "connected")), "Desk reaches Studio.", 30000);
  const boxes = linkOf(studio).shared.membershipAndAccess.value.boxes;
  const at = Buffer.from(boxes.find(row => row.name === "Studio").address, "base64url");
  const { outcome, decided } = await join(member, workshop, { allow: async pair => {
    const back = relay.disconnect(at);
    const refused = await pair("approve");
    assert.equal(refused.status, 503, refused.text);
    back();
    await until(async () => (await member("GET", "kuvo/computers")).json.computers.every(row => row.here || row.reach === "connected"), "Studio is back.", 60000);
    return pair("approve");
  } });
  assert.equal(decided.status, 200, decided.text);
  assert.equal(outcome.code, 0, outcome.log);
  assert.equal((await setup(main)).computers.length, 3);
});

test("a computer with work of its own joins from the terminal with the key that was approved", { timeout: 120000 }, async t => {
  const { add, open, join, setup, relay } = await approving(t);
  const [studio, desk, used] = [await add("Studio"), await add("Desk"), await add("Independent", {}, { canonical: true })];
  const resident = used.start();
  const own = await setup(used.connect(await resident.ready()));
  await resident.stop();
  const work = path.join(used.home, "agents", "sessions", "ses_here", "session.json");
  write(work, '{"id":"ses_here"}\n', { mode: 0o600 });
  const main = await open(studio);
  assert.equal((await join(main, desk)).outcome.code, 0);
  const member = await open(desk);

  // Desk allows it, but is unlinked before the main hears from it. It's refused and loses nothing.
  const { shared, installerClaim, joinWork, codeIdentity, ...before } = linkOf(used);
  const { computers, you } = await setup(main);
  const deskKey = computers.find(row => row.key !== you.key).key;
  const addressIn = (link, key) => Buffer.from(link.shared.membershipAndAccess.value.boxes.find(row => row.key === key).address, "base64url");
  const failed = await join(member, used, { allow: async pair => {
    const heard = relay.intercept(addressIn({ shared }, own.you.key), addressIn(linkOf(studio), you.key), () => true);
    const decided = await pair("approve");
    assert.equal(decided.status, 200, decided.text);
    const unlinked = await main("POST", `kuvo/computers/${deskKey}/unlink`, {}, app);
    assert.equal(unlinked.status, 200, unlinked.text);
    heard();
    return decided;
  } });
  assert.notEqual(failed.outcome.code, 0, failed.outcome.log);
  assert.match(failed.outcome.log, /no longer available/);
  assert.equal(failed.decided.json.key, own.you.key);
  assert.equal((await setup(main)).computers.length, 1);
  const after = linkOf(used);
  assert.deepEqual(after.shared, shared);
  for (const [name, value] of Object.entries(before)) assert.deepEqual(after[name], value, name);

  const { outcome, decided } = await join(main, used);
  assert.equal(outcome.code, 0, outcome.log);
  assert.ok((await setup(main)).computers.some(row => row.key === decided.json.key), "the computer that joined is the one approved");
  assert.equal(decided.json.key, own.you.key, "it stays who it was");
  assert.equal(fs.readFileSync(work, "utf8"), '{"id":"ses_here"}\n');
});

test("a sandbox this setup rented joins with the key it claimed with", { timeout: 120000 }, async t => {
  const sandbox = await rentedSandbox(t);
  const { add, open, setup } = await approving(t);
  const studio = await add("Studio", sandbox.mainEnv);
  const guest = await add("Guest", sandbox.guestEnv, { canonical: true });
  const main = await open(studio);
  await sandbox.rent(main);
  const joined = await guest.command(["install", "--rental-join"]);
  assert.equal(joined.code, 0, joined.log);
  assert.ok((await setup(main)).computers.some(row => row.key === sandbox.rental.key));
  const { installerInvites, shared } = linkOf(studio);
  const [invite] = Object.values(installerInvites);
  const key = sandbox.rental.key;
  const { slots } = shared.membershipAndAccess.value.computerHistory;
  const place = slots.find(slot => slot.key === key)?.rental;
  assert.match(place, /^[A-Za-z0-9_-]{43}$/);
  assert.deepEqual(invite.approved, { rental: { key, place } });
});
