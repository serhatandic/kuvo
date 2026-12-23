// What the retired Grok agent (`grok-cli`) left behind, on a computer updated past it: its
// conversations open and go on with another model, a bot set to it asks for one, and its accounts,
// sign-in and program are neither listed nor touched.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { readJSON, request, write } from "./adapter.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { headers, idles, texts } from "./claude.mjs";

const GROK = "grok-cli";
const picked = { providerID: providers.agy, id: "acp-test" };
const words = (text) => ({ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } });
const told = (acp) => acp.sent("session/prompt").map((message) =>
  message.params.prompt.filter((part) => part.type === "text").map((part) => part.text).join("\n"));

test("an old Grok conversation opens, says to choose a model, and goes on with the one chosen", { timeout: 90000 }, async (t) => {
  const acp = await scriptedAcp();
  t.after(() => acp.close());
  const id = "ses_oldGrok", bot = "ses_oldGrokBot", work = "ses_oldGrokWork";
  const messages = [
    { type: "user", text: "Which colour did we choose?" },
    { type: "assistant", content: [{ type: "text", text: "Teal, for the harbour sign." }] },
  ];
  acp.seed(id, GROK, { model: "grok-5", messages, state: { acpSession: "native-grok" } });
  acp.seed(bot, GROK, { model: "grok-5", metadata: { kuvo: { bot: "bot_oldGrok" } } });
  acp.seed(work, `${GROK}@work`, { model: "grok-5", messages });
  // Its own sign-in and program, and an account added to it.
  const signIn = path.join(acp.root, ".grok", "auth.json");
  const program = path.join(acp.root, ".local", "bin", "grok");
  write(signIn, '{"fixture":{"key":"fixture"}}');
  write(program, "#!/bin/sh\ntouch \"$0-ran\"\n", { mode: 0o755 });
  write(path.join(acp.home, "agents", "accounts.json"),
    JSON.stringify([{ formatVersion: 1 }, { kind: "grok", id: "work", label: "Work" }, { kind: "codex", id: "work", label: "Work" }]));
  await acp.start();
  const ask = (method, route, body) => request(acp.listener, method, route, body, headers, 45000);

  // Accounts and the picker: no Grok, and the account beside it is as it was.
  const accounts = (await ask("GET", "kuvo/agents/api/integration?fresh=1")).json.data.map((row) => row.id);
  assert.ok(accounts.includes("codex-cli@work"), accounts.join());
  assert.ok(!accounts.some((row) => row.startsWith(GROK)), accounts.join());
  const offered = (await ask("GET", "kuvo/models/offered?refresh=1")).json.models;
  assert.ok(!offered.some((model) => model.providerID.startsWith(GROK)));

  // Each opens whole, and its composer is told to choose another model.
  for (const session of [id, work]) {
    assert.deepEqual(texts(await acp.rows(session)), ["Teal, for the harbour sign."]);
  }
  const ready = await ask("GET", `kuvo/sessions/models?sessions=${id},${bot},${work}`);
  assert.equal(ready.status, 200, ready.text);
  for (const session of [id, bot, work]) {
    const said = ready.json.sessions[session];
    assert.equal(said.runs, false, ready.text);
    assert.match(said.refusal, /is no longer available: choose another model\.$/);
    assert.equal(said.choose, true);
  }

  // A message to one all the same (a bot's, a wake-up's) is kept, with why it went nowhere.
  const ended = idles(await acp.rows(id)).length;
  const sent = await ask("POST", `${acp.route(id)}/prompt`, { id: "msg_toOldGrok", text: "And the letters?" });
  if (sent.status === 200) {
    const end = idles(await acp.idles(id, ended + 1)).at(-1);
    assert.equal(end.outcome, "failed");
    assert.match(end.error.message, /no longer runs Grok’s command line\. Choose another model/);
  } else assert.match(sent.text, /no longer runs Grok’s command line\. Choose another model/);
  assert.equal(told(acp).length, 0);

  // Another model chosen: it goes on, knowing what was said.
  const chosen = await ask("POST", `${acp.route(id)}/model`, { model: picked });
  assert.equal(chosen.status, 200, chosen.text);
  acp.script("Carry on", [words("White letters on teal.")]);
  const before = idles(await acp.rows(id)).length;
  await acp.prompt(id, "Carry on");
  const rows = await acp.idles(id, before + 1);
  assert.equal(idles(rows).at(-1).outcome, "succeeded", JSON.stringify(idles(rows).at(-1)));
  assert.equal(texts(rows).at(-1), "White letters on teal.");
  assert.ok(told(acp).join("\n").includes("Teal, for the harbour sign."), told(acp).join("\n"));
  assert.equal((await ask("GET", `kuvo/sessions/models?sessions=${id}`)).json.sessions[id].runs, true);

  assert.equal(fs.existsSync(signIn), true);
  assert.equal(fs.existsSync(program), true);
  assert.equal(fs.existsSync(`${program}-ran`), false, "Grok's program was run");
  assert.equal(readJSON(path.join(acp.home, "agents/sessions", bot, "session.json")).model.providerID, GROK, "a bot's model isn't changed for it");
});
