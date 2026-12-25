// How long finding words in a very long conversation takes, and what it sends, on the computer that
// has it and from another one 50 ms away. By hand, on a release build made with
// CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true (another one refuses a made-up join code):
//   KUVO_BOX_BIN=… node protocol/conformance/find-times.mjs [--rows 93000] [--before]
// (`--before`: how it was, every page read until the start: on a box from before too.)
import fs from "node:fs";
import { parseArgs } from "node:util";
import path from "node:path";
import assert from "node:assert/strict";
import { readJSON, relayAddress, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { SOME, seedLongConversation } from "./long-conversation.mjs";

const { values } = parseArgs({ options: { rows: { type: "string", default: "93000" }, before: { type: "boolean", default: false } } });
const rows = Number(values.rows), bytes = 213e6 * rows / 93_000;
const ROUND_TRIP = 50;
const app = { "x-kuvo-from": "app" };

const cleanups = [];
const t = { after: fn => cleanups.push(fn), passed: true, name: "find" };
try {
  const setup = await bench(t, { agents: true });
  const { computer, relay, leases } = setup;
  const near = await computer("Near"), far = await computer("Far");
  const main = near.connect(await near.start().ready());
  const ours = (await main("GET", "kuvo/setup")).json;
  const code = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  await until(() => leases.leaseFor(ours.setup), "the main never claimed its lease");
  const joined = await far.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  for (const [id, bot] of [["ses_long"], ["ses_longbot", "bot_archivist"]]) console.error(id, seedLongConversation(far.home, id, { rows, bytes, bot }).bytes, "bytes");
  const run = far.start(), there = far.connect(await run.ready(120_000));
  const key = (await there("GET", "kuvo/setup")).json.you.key;
  for (const id of ["ses_long", "ses_longbot"]) await until(async () => (await main("GET", `kuvo/peer-session/${key}/${id}/location`, undefined, app)).json?.place === "agents", "never heard of it", 60_000);
  const address = relayAddress(Buffer.from(readJSON(path.join(far.home, "run/link.json")).secret, "base64url"));
  // (Half the way there and half the way back, in order.)
  const nearby = relayAddress(Buffer.from(readJSON(path.join(near.home, "run/link.json")).secret, "base64url"));
  for (const to of [address, nearby]) relay.intercept(null, to, packet => { setTimeout(() => relay.replay(packet), ROUND_TRIP / 2); return true; });
  const memory = () => Number(/VmRSS:\s+(\d+)/.exec(fs.existsSync(`/proc/${run.child.pid}/status`) ? fs.readFileSync(`/proc/${run.child.pid}/status`, "utf8") : "")?.[1] ?? 0) / 1024;
  const timed = async work => {
    const sent = relay.carried(address).bytes, at = performance.now(), result = await work();
    return { result, ms: Math.round(performance.now() - at), sent: relay.carried(address).bytes - sent };
  };
  const table = [];
  for (const id of ["ses_long", "ses_longbot"]) {
    for (const [where, ask, base] of [["here", there, `kuvo/agents/api/session/${id}/message`], ["50 ms away", main, `kuvo/peer-session/${key}/${id}/messages`]]) {
      const get = async query => { const answer = await ask("GET", `${base}?${query}`, undefined, app, 600_000); assert.equal(answer.status, 200, answer.text); return answer.json; };
      const row = (what, { ms, sent }, more) => { console.error(id, where, what, ms, "ms"); table.push({ conversation: id, where, what, ms, "KB sent": Math.round(sent / 1024), ...more }); };
      await get("limit=1&order=desc");
      if (values.before) {
        const done = await timed(async () => { let cursor, pages = 0; do { const page = await get(`limit=100&order=desc${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`); cursor = page.cursor.next; pages += 1; } while (cursor); return pages; });
        row("read to the start", done, { found: `${done.result} pages` });
        continue;
      }
      const find = (words, from = 0) => get(`cursor=find&by=times&from=${from}&find=${encodeURIComponent(words)}`);
      for (const [what, words] of [["some", "activity mon"], ["one more letter", "activity moni"], ["only in the first message", "zanzibar lighthouse"], ["none", "quagmire xylophone"], ["only in quiet work", "quiet pelican"], ["one letter", "e"], ["two letters", "ea"]]) {
        const done = await timed(() => find(words));
        row(`find ${what} (“${words}”)`, done, { found: `${done.result.found.matches} in ${done.result.found.messages}`, "box MB": Math.round(memory()) });
        const { places } = done.result.found;
        if (what === "some" && id === "ses_long") assert.equal(done.result.found.matches, SOME);
        if (["some", "only in the first message"].includes(what)) for (const [which, place] of [["newest", places[0]], ["oldest", places.at(-1)]]) {
          const went = await timed(() => get(`limit=60&cursor=${encodeURIComponent("desc:" + place.id)}&around=${place.id}`));
          assert.ok(went.result.data.some(each => each.id === place.id));
          row(`go to its ${which}`, went, { found: `${went.result.data.length} rows` });
        }
      }
    }
  }
  console.table(table);
} finally {
  for (const cleanup of cleanups.reverse()) await cleanup();
}
process.exit(0);
