// Mail between computers counts once, by a number each carries (kuvo_peers/src/relay/door.rs). An earlier
// version numbers nothing: beside one, and with a computer that goes back to it and forward again, what
// each says still reaches the other. `KUVO_CONFORMANCE_BETA104_BOX_BIN`: a kuvo-box from before numbers.
import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { boxBinary, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { realRelay } from "./real-relay.mjs";

const app = { "x-kuvo-from": "app" };
const previous = process.env.KUVO_CONFORMANCE_BETA104_BOX_BIN;
const skip = !previous && "KUVO_CONFORMANCE_BETA104_BOX_BIN isn't set"
  || !fs.existsSync(fileURLToPath(new URL("../../relay/node_modules", import.meta.url))) && "npm ci in relay/ first";

test("two computers hear each other through an update of one, its way back and the next update", { timeout: 600000, skip }, async t => {
  const { computer, relay } = await bench(t, { agents: true, relay: data => realRelay({ data }) });
  const older = boxBinary(previous), newer = boxBinary();
  const studio = await computer("Studio"), lab = await computer("Lab", older);
  const main = await studio.start().ready(), ask = studio.connect(main);
  const setup = (await ask("GET", "kuvo/setup")).json, studioKey = setup.you.key;
  const code = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  await until(() => relay.lease(setup.setup), "the main never claimed its lease", 30000);
  const joined = await lab.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);

  let round = 0;
  for (const [version, name] of [[older, "before numbers"], [newer, "updated"], [older, "gone back"], [newer, "updated again"]]) {
    round += 1;
    lab.agents.seed(`ses_lab${round}`, { title: `Lab ${round}` });
    studio.agents.seed(`ses_studio${round}`, { title: `Studio ${round}` });
    const run = lab.start(version), other = lab.connect(await run.ready());
    const labKey = (await other("GET", "kuvo/setup")).json.you.key;
    // Each is told of the other's conversation, and a message sent there reaches its agent.
    for (const [from, to, key, session] of [[ask, lab, labKey, `ses_lab${round}`], [other, studio, studioKey, `ses_studio${round}`]]) {
      await until(async () => (await from("GET", `kuvo/peer-session/${key}/${session}/location`, undefined, app)).json?.place === "agents",
        `${name}: ${session} was never heard of on the other computer`, 90000);
      const text = `Round ${round} for ${session}`;
      const sent = await from("POST", `kuvo/sessions/${session}/delivery?computer=${key}`, { id: `msg_round${round}${from === ask ? "lab" : "studio"}`, text, message: {} }, app);
      assert.equal(sent.status, 202, `${name}: ${sent.text}`);
      await until(() => to.agents.prompts().filter(each => each.includes(text)).length === 1, `${name}: ${text} never reached its agent`, 90000);
    }
    await run.stop();
  }
});
