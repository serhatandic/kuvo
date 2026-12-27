// A computer with 22,000 conversations, more than one list could carry (#6896). Real: both boxes and
// their link. Stand-ins: the relay, which counts what each computer sends, and the agents' saved
// conversations. With KUVO_CONFORMANCE_PREVIOUS_BOX_BIN, also read by a computer on that release.
import assert from "node:assert/strict";
import { test } from "node:test";
import { boxBinary, openLine, request, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const app = { "x-kuvo-from": "app" };
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
const MOST = 22_000;
const id = n => "ses_madeUp" + String(n).padStart(16, "0");

async function setup(t, reader) {
  const { computer, relay } = await bench(t, { agents: true });
  const [studio, lab] = [await computer("Studio"), await computer("Lab")];
  const { main } = seedPeerSetup(studio.home, relay.url, 1);
  seedPeerSetup(lab.home, relay.url, 2);
  const seed = (from, to) => {
    for (let n = from; n < to; n++) {
      studio.agents.seed(id(n), { directory: studio.home, title: `Fix the sign-in page and its tests for customers, part ${n}`, created: 1.7e12 + n * 1000, updated: 1.7e12 + n * 1000 });
    }
  };
  let record;
  /** The conversations Lab's own window lists, once they're as `is` wants them. */
  const listed = async is => {
    // (Asked again while that computer only just started and says it isn't ready, as an app does.)
    const line = await until(async () => {
      const line = await openLine(record, "", "kuvo/setup/sessions/list/events", app, 120000);
      if (line.status !== 503) return line;
      line.close();
    }, "Its list was never ready.", 30000);
    assert.equal(line.status, 200);
    let count = 0;
    try {
      for await (const frame of line.frames()) {
        count = Object.keys(frame.sessions ?? {}).length;
        if (frame.sessions && is(frame.sessions)) return frame.sessions;
      }
      throw new Error("The list's line ended");
    } catch (error) { throw new Error(`${error.message}: it lists ${count}`); } finally { line.close(); }
  };
  return {
    studio, seed, listed,
    join: async () => { const b = lab.start(reader ? boxBinary(reader) : undefined); record = await b.ready(90000); return b; },
    sent: () => relay.carried(Buffer.from(main.address, "base64url")).bytes,
  };
}

test("a computer that joins lists all 22,000 conversations of another, and a new title costs about its own size", { timeout: 300000 }, async t => {
  const { studio, seed, listed, join, sent } = await setup(t);
  seed(0, MOST);
  const a = studio.start(), onStudio = await a.ready(120000);
  await join();
  await listed(sessions => Object.keys(sessions).length === MOST);
  // (Until it's quiet: what else the two say to each other as they meet.)
  let before;
  await until(() => { const now = sent(), quiet = now === before; before = now; return quiet; }, "They never fell quiet.", 60000, 3000);
  const renamed = await request(onStudio, "POST", `kuvo/sessions/${id(5)}/rename`, { title: "Its new title" }, app, 60000);
  assert.equal(renamed.status, 200, renamed.text);
  await listed(sessions => sessions[id(5)]?.title === "Its new title");
  const cost = sent() - before;
  assert.ok(cost < 20_000, `A new title cost ${cost} bytes over the relay.`);
});

test("a list that grows past what went before goes on being current elsewhere", { timeout: 300000 }, async t => {
  const { studio, seed, listed, join } = await setup(t);
  seed(0, 16_000);
  let a = studio.start();
  await a.ready(120000);
  await join();
  await listed(sessions => Object.keys(sessions).length === 16_000);
  await a.stop();
  seed(16_000, MOST);
  a = studio.start();
  await a.ready(120000);
  const now = await listed(sessions => Object.keys(sessions).length === MOST);
  assert.ok(now[id(MOST - 1)]);
});

test("a computer on the release before lists all 22,000 conversations of another", {
  timeout: 300000, skip: !previous && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
}, async t => {
  const { studio, seed, listed, join } = await setup(t, previous);
  seed(0, MOST);
  await studio.start().ready(120000);
  await join();
  await listed(sessions => Object.keys(sessions).length === MOST);
});
