// What can't answer now (`kuvo/work/unanswering`), from a coding agent's conversations: a session a
// lead started pauses at its account's limit, its lead hears why, and the account is held back from
// the sessions the lead starts; once the account changes it's no longer held back.
import assert from "node:assert/strict";
import test from "node:test";
import { request, until } from "./adapter.mjs";
import { seedGrokAuth } from "./acp.mjs";
import { bench } from "./bench.mjs";
import { headers } from "./claude.mjs";


test("a lead's session that pauses at its account's limit holds the account back until it changes", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab");
  const work = { startedBy: "ses_lead", wake: ["finished"] };
  lab.agents.seed("ses_lead", { title: "Lead", directory: lab.home });
  lab.agents.seed("ses_step", { title: "Step", directory: lab.home, metadata: { kuvo: work } });
  const listener = await lab.start().ready();
  const ask = (method, route, body) => request(listener, method, route, body, headers, 30000);
  const task = "[Message from Lead · ses_lead] (To answer, use send_message to ses_lead.)\n\nBuild it.";
  lab.agents.script("Build it.", [{ error: { code: -32003, message: "You've hit your usage limit." } }]);
  // (The lead takes in what it hears and keeps at it: no turn on the account answers meanwhile.)
  lab.agents.script("[Session paused]", ["hang"]);
  const sent = await ask("POST", "kuvo/agents/api/session/ses_step/prompt", { id: "msg_heldstep", text: task });
  assert.equal(sent.status, 200, sent.text);
  let held;
  await until(async () => {
    held = (await ask("GET", "kuvo/work/unanswering")).json?.held ?? [];
    return held.some(each => each.provider === "grok-cli");
  }, () => `Grok's account was never held back: ${JSON.stringify(held)}`, 30000, 200);
  const notice = await until(async () => (await lab.agents.rows(listener, "ses_lead"))
    .find(row => row.type === "user" && row.text?.includes("ses_step")), "The lead never heard about its session.", 30000);
  assert.ok(notice.text.startsWith("[Session paused]"), notice.text);
  const { limit } = (await ask("GET", "kuvo/sessions/ses_step/queue")).json;
  assert.equal(limit.goesOn, "check", JSON.stringify(limit));
  assert.ok((await ask("GET", "kuvo/work/unanswering")).json.held.some(each => each.provider === "grok-cli"), "still held back");
  // The account changes (here, you sign out of it, to sign in again): it's no longer held back.
  const out = await ask("POST", "kuvo/agents/api/integration/grok-cli/disconnect", {});
  assert.equal(out.status, 200, out.text);
  // Signed in again: its models are offered, and none is held back.
  seedGrokAuth(lab.env.GROK_HOME);
  await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(model => model.providerID === "grok-cli"),
    "Grok's models never came back.", 30000, 250);
  held = (await ask("GET", "kuvo/work/unanswering")).json?.held ?? [];
  assert.deepEqual(held.filter(each => each.provider === "grok-cli"), [], "held back after its account changed");
});
