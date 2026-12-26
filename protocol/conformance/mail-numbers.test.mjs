// Mail between computers counts once, by a number each carries (kuvo_peers/src/relay/door.rs). An earlier
// version numbers nothing: beside one, and with a computer that goes back to it and forward again, what
// each says still reaches the other. Both releases are required, even when only this area runs.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { boxBinary, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { realRelay } from "./real-relay.mjs";

const app = { "x-kuvo-from": "app" };
const releases = [
  [103, "KUVO_CONFORMANCE_BETA103_BOX_BIN"],
  [104, "KUVO_CONFORMANCE_BETA104_BOX_BIN"],
];

for (const [beta, variable] of releases) test(`two computers hear each other through an update from beta.${beta}, rollback and another update`, { timeout: 600000 }, async t => {
  const previous = process.env[variable];
  assert.ok(previous, `Set ${variable} to the kuvo-box from 0.8.0-beta.${beta}.`);
  assert.ok(fs.existsSync(fileURLToPath(new URL("../../relay/node_modules", import.meta.url))), "Run npm ci in relay/ first.");
  const older = boxBinary(previous), newer = boxBinary();
  assert.notEqual(older.file, newer.file, `${variable} must name the earlier release.`);
  for (const [other, key] of releases) {
    if (other !== beta && process.env[key]) assert.notEqual(older.file, boxBinary(process.env[key]).file, "Supply distinct beta.103 and beta.104 programs.");
  }
  const { computer, relay } = await bench(t, { agents: true, relay: data => realRelay({ data }) });
  const studio = await computer("Studio"), lab = await computer("Lab", older);
  const main = await studio.start().ready(), ask = studio.connect(main);
  const setup = (await ask("GET", "kuvo/setup")).json, studioKey = setup.you.key;
  const code = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  await until(() => relay.lease(setup.setup), "the main never claimed its lease", 30000);
  // The test relay's full invitation is understood only by debug installers.
  // The earlier program runs Lab from its first start.
  const joined = await lab.join(code.json.code, { joinWith: newer });
  assert.equal(joined.code, 0, joined.log);

  let round = 0;
  for (const [version, name] of [[older, "before numbers"], [newer, "updated"], [older, "gone back"], [newer, "updated again"]]) {
    round += 1;
    lab.agents.seed(`ses_lab${round}`, { title: `Lab ${round}` });
    studio.agents.seed(`ses_studio${round}`, { title: `Studio ${round}` });
    // Only the first update can still go back to the old setup format.
    const trial = path.join(lab.home, "run/test-storage-trial");
    if (round === 2) fs.writeFileSync(trial, "earlier");
    if (round === 3) fs.unlinkSync(trial);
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
