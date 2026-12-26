// A quiet bot stays in the list your other computers have of it (PROTOCOL.md, `bots.elsewhere`),
// however many newer conversations its computer has. A computer tells the others 120 of its
// conversations at most, its bots among them, and fewer when they don't fit in one mail: the ones
// left out must not be its bots, which the others would draw as deleted.
// Both computers run the box under test (KUVO_BOX_BIN). Each step is recorded and judged at the
// end, so a box that loses the bot still shows what brings it back, and what it looks like gone.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { carriedIn, setWakes, wakesOf } from "./wakes.mjs";

const app = { "x-kuvo-from": "app" };
const session = (id) => `ses_${id.replace(/_/g, "")}`;
const LEAD = "bot_lead1", QUIET = "bot_quiet1";
// How many conversations a computer tells of at most.
const TOLD = 120;
// (Long before any conversation here: the quiet bot's own.)
const START = Date.now() - 12 * 3600_000;

/** Two joined computers: Studio with a bot at work and a quiet one, and Lab, which hears of them. */
async function twoComputers(t) {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  // (A conversation with no turn yet is as late as when it was made: what a computer goes by.)
  const bot = (id, name, job, made) => {
    const folder = path.join(studio.home, "bots", id);
    const at = new Date(made).toISOString();
    write(path.join(folder, "bot.json"), JSON.stringify({
      kuvo: 1, id, name, job, look: { color: "sky", shape: "gem", face: "wink" }, created: at, updated: at,
    }));
    write(path.join(folder, "session"), session(id));
    studio.agents.seed(session(id), { title: name, directory: folder, created: made, updated: made });
  };
  bot(LEAD, "Lead 0", "Leads the work", Date.now());
  bot(QUIET, "Quiet", "Keeps watch", START);
  let running = studio.start();
  let main = studio.connect(await running.ready());
  const setup = await main("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "Studio never claimed its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const there = lab.connect(await lab.start().ready());

  const listed = async (ask, field) => {
    const answer = await ask("GET", "kuvo/bots");
    assert.equal(answer.status, 200, answer.text);
    return answer.json[field] ?? [];
  };
  let told = 0;
  const steps = {};
  const two = {
    studio, steps, main: (...given) => main(...given),
    here: () => listed(main, "bots"),
    there: () => listed(there, "elsewhere"),
    /** What each computer lists of the two bots, kept as the step `name`. */
    async record(name) {
      const which = (rows) => rows.map((row) => row.id).filter((id) => [LEAD, QUIET].includes(id)).sort();
      steps[name] = { studio: which(await two.here()), lab: which(await two.there()) };
      t.diagnostic(`${name}: ${JSON.stringify(steps[name])}`);
    },
    /** Studio with `change` made while it's stopped, once Lab has heard its list from after it:
     * the lead bot's new name is in the same one. */
    async restarted(change) {
      await running.stop();
      change();
      const name = `Lead ${++told}`;
      const file = path.join(studio.home, "bots", LEAD, "bot.json");
      write(file, JSON.stringify({ ...readJSON(file), name, updated: new Date().toISOString() }));
      running = studio.start();
      main = studio.connect(await running.ready());
      await two.hears(name);
    },
    async hears(name) {
      let seen;
      await until(async () => (seen = await two.there()).some((row) => row.id === LEAD && row.name === name),
        () => `Lab never heard ${name}: ${JSON.stringify(seen)}\n${running.log().slice(-2000)}`, 60000, 100);
    },
    async hearsOf(id, why) {
      await until(async () => (await two.there()).some((row) => row.id === id), why, 60000, 100);
    },
  };
  const work = path.join(path.dirname(studio.home), "work");
  fs.mkdirSync(work, { recursive: true });
  /** Conversations of Studio's, from `from` to before `to`, each later than the quiet bot's own. */
  two.converse = (from, to, title = (n) => `Task ${n}`) => {
    for (let n = from; n < to; n++) {
      studio.agents.seed(`ses_task${String(n).padStart(4, "0")}`,
        { title: title(n), directory: work, created: START + 60_000 + n, updated: START + 60_000 + n });
    }
  };
  await two.hearsOf(QUIET, "Lab never heard of the quiet bot.");
  await two.record("at first");
  return two;
}

const both = { studio: [LEAD, QUIET], lab: [LEAD, QUIET] };

test("a quiet bot stays listed on another computer past 120 newer conversations, and leaves when it's deleted", { timeout: 300000 }, async t => {
  const two = await twoComputers(t);
  // (Every bot Studio has takes a place, one Kuvo made there too.)
  const room = TOLD - (await two.here()).length;
  await two.restarted(() => two.converse(0, room));
  await two.record("120 in all");
  await two.restarted(() => two.converse(room, room + 1));
  await two.record("one more");
  await two.restarted(() => two.converse(room + 1, room + 40));
  await two.record("40 more");
  // Its conversation is still there, and one turn in it makes it the latest.
  await two.studio.agents.holdTurn(session(QUIET));
  await two.hearsOf(QUIET, "A turn in its conversation didn't bring the quiet bot back.");
  await two.studio.agents.finishTurn(session(QUIET));
  await two.record("after a turn of its own");
  // Deleted on Studio: gone from both, and only it.
  const deleted = await two.main("DELETE", `kuvo/bots/${QUIET}`, undefined, app);
  assert.equal(deleted.status, 200, deleted.text);
  await until(async () => !(await two.there()).some((row) => row.id === QUIET), "Lab still lists the deleted bot.", 60000, 100);
  await two.record("deleted");
  await two.restarted(() => {});
  await two.record("restarted");
  assert.deepEqual(two.steps, {
    "at first": both, "120 in all": both, "one more": both, "40 more": both, "after a turn of its own": both,
    deleted: { studio: [LEAD], lab: [LEAD] },
    restarted: { studio: [LEAD], lab: [LEAD] },
  });
});

test("a quiet bot stays listed on another computer when its computer's list doesn't fit in a mail", { timeout: 300000 }, async t => {
  const two = await twoComputers(t);
  // (Fewer than 120, so only the mail's size cuts them.)
  await two.restarted(() => two.converse(0, 90, (n) => `Task ${n} ${"words ".repeat(170)}`));
  await two.record("90 long titles");
  assert.deepEqual(two.steps, { "at first": both, "90 long titles": both });
});

test("a committed delete keeps the bot off both lists across restarts while trash is unavailable", { timeout: 180000 }, async t => {
  const two = await twoComputers(t);
  const home = two.studio.home;
  // Fail the compatibility write after the deletion was saved, before the folder moved.
  const ledger = path.join(home, "bots", "deleted.json");
  write(ledger, "{");
  const result = await two.main("DELETE", `kuvo/bots/${QUIET}`, undefined, app);
  assert.equal(result.status, 503);
  const intent = readJSON(path.join(home, "run", "bots-deleting", QUIET + ".json"));
  assert.equal(intent.id, QUIET);
  assert.equal(intent.retired, false);
  const wake = "1700000000-Ab1-1d";
  await two.restarted(() => setWakes(home, QUIET, { wakes: { [wake]: "Due" } }));
  await two.record("pending");
  assert.deepEqual({ ...two.steps.pending, scheduled: wakesOf(home, QUIET).wakes.some(each => each.name === wake) },
    { studio: [LEAD], lab: [LEAD], scheduled: true });

  await two.restarted(() => write(ledger, JSON.stringify({ deleted: [] })));
  await two.record("finished");
  assert.deepEqual(two.steps.finished, { studio: [LEAD], lab: [LEAD] });
  const put = path.join(home, "trash", intent.trash, QUIET);
  await until(() => fs.existsSync(path.join(put, "wakes.json")) && carriedIn(put).wakes[0].name === wake && !wakesOf(home, QUIET).there,
    "The pending wake did not move to trash", 20000, 100);
});
