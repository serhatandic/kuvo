// A computer with a conversation whose agent uses Kuvo's tools, and the person's answers to what it
// asks on cards. Real: the box and its tool program. Stand-ins: the agent (scripted, on full
// access) and the relay.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

export const app = { "x-kuvo-from": "app" };
export const SESSION = "ses_writer";
/** One like it that asks before each step. */
export const CAREFUL = "ses_careful";
export const ASKS = `kuvo/sessions/${SESSION}/asks`;

/** A computer with conversations that may use every tool without asking, and one that asks first. */
export async function desk(t, env = {}) {
  const { computer, leases } = await bench(t, { agents: true, presenceEvents: true });
  const box = await computer("Studio");
  write(path.join(box.home, "box/opencode.json"), "{}");
  const directory = path.join(box.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  for (const id of [SESSION, "ses_other"]) {
    box.agents.seed(id, { title: "Skill for our releases", directory, metadata: { kuvo: { approval: "fullAccess", applied: "fullAccess" } } });
  }
  box.agents.seed(CAREFUL, { title: "Asks first", directory, metadata: { kuvo: { approval: "askFirst", applied: "askFirst" } } });
  let resident, record, call, turns = 0;
  const desk = {
    box, computer, leases,
    folder: name => path.join(box.home, "config/opencode/skills", name),
    skill: name => fs.readFileSync(path.join(desk.folder(name), "SKILL.md"), "utf8"),
    call: (...args) => call(...args),
    /** How its box is reached now. */
    reached: () => record,
    async start() {
      resident = box.start(undefined, env);
      record = await resident.ready();
      call = box.connect(record);
    },
    async restart() {
      await resident.stop();
      await desk.start();
    },
    /** One turn in which the agent runs these tools through its own tool server, and what each said. */
    async agent(calls, session = SESSION, message, earlierSteps = []) {
      turns++;
      const text = message ?? `turn ${turns}.`;
      const before = box.agents.heard().filter(line => line.mcp).length;
      box.agents.script(text, [...earlierSteps, ...calls.flatMap(([name, args], at) => {
        // (A connected service's are called as they are.)
        const direct = name.startsWith("integration_");
        const through = direct ? args : { name, arguments: args };
        const tool = direct ? name : "call_tool";
        const toolCallId = `call_${turns}_${at}`;
        return [
          { update: { sessionUpdate: "tool_call", toolCallId, kind: "other", title: `mcp__kuvo__${tool}`, status: "in_progress", rawInput: through } },
          { mcp: { name: tool, arguments: through } },
          { update: { sessionUpdate: "tool_call_update", toolCallId, status: "completed", rawOutput: "Done." } },
        ];
      })]);
      const id = `msg_turn${String(turns).padStart(4, "0")}`;
      const sent = await request(record, "POST", `kuvo/agents/api/session/${session}/prompt`, { id, text }, app, 45000);
      assert.equal(sent.status, 200, sent.text);
      const said = await until(() => {
        const heard = box.agents.heard().filter(line => line.mcp).slice(before);
        return heard.length >= calls.length && heard.map(line => line.mcp);
      }, () => "The agent's tools never answered. " + resident.log().slice(-2000), 30000);
      await until(async () => {
        const rows = await box.agents.rows(record, session);
        return rows.slice(rows.findIndex(row => row.id === id)).some(row => row.type === "idle");
      }, "The turn never ended.", 30000);
      if (message) box.agents.forget(text);
      return said;
    },
    rows: () => box.agents.rows(record, SESSION),
    async cards(session = SESSION) {
      const said = await call("GET", `kuvo/sessions/${session}/asks`, undefined, app);
      assert.equal(said.status, 200, said.text);
      return said.json.asks;
    },
    async card() {
      const cards = await desk.cards();
      assert.equal(cards.length, 1, JSON.stringify(cards));
      return cards[0];
    },
    answer: (card, body, headers = app) => call("POST", `${ASKS}/${card.id}`, body, headers),
    /** The conversation's record of the last answer, once it has it. */
    record: words => until(async () => (await desk.rows()).filter(row => row.type === "user" || row.type === "synthetic").map(row => row.metadata?.kuvo?.proposal)
      .filter(Boolean).findLast(kept => kept.words.startsWith(words)), `The conversation never kept "${words}".`, 30000),
  };
  await desk.start();
  return desk;
}
