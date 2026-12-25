// What Settings › Permissions never allows is refused whatever else is allowed, before it or after,
// in Ask First and in Full Access, for each agent that asks Kuvo (scripted stand-ins of them). So is
// what you never allow from now on, at once: in a conversation that's open, and in a turn that runs.
// What you allow from now on holds there too. One of your rules that can't be read holds back what it
// names, and none of the others. What the conversation's own lead never allows holds beside yours.
// OpenCode, which is given rules of its own, has its own scenario (agents-opencode-long-settings).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { answerSessionAsk, canUse, headers, hook, result, scriptedClaude, sessionAsks } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedAcp } from "./acp.mjs";
import { saveSettings } from "./settings-store.mjs";

const rule = (resource, effect) => ({ action: "shell", resource, effect });
const permissions = [rule("touch never*", "deny"), rule("touch *", "allow"), rule("mkdir *", "allow"), rule("mkdir never*", "deny"), rule("rm *", "ask")];
// (By hand, or by a newer Kuvo: neither takes the others with it.)
const unreadable = [{ action: "read", effect: "deny" }, rule("chown *", "")];
const commands = [["touch never-this", false], ["touch fine", true], ["mkdir never-that", false], ["mkdir fine-too", true], ["mkdir fine && touch never-hidden", false], ["rm asked", true], ["chown odd", false], ["touch late", false], ["chmod now", true], ["touch brought-along", false]];
// What you're asked about, and what you say.
const answers = { "rm asked": "once", "chown odd": "reject" };
const options = [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }];

const agents = {
  "Claude Code": {
    // (The stand-in's answers are found by their conversation's "go".)
    words: id => `go ${id}`, next: id => `next ${id}`, ends: [result(["$UUID"])], make: scriptedClaude, model: { providerID: "claude-code", id: "default" },
    // (Told to ask by its hook, it asks with a request of its own.)
    steps: [...commands.flatMap(([command], at) => [
      hook(`h${at}`, "Bash", { command }, `toolu_${at}`), { reply: `h${at}` },
      ...answers[command] ? [canUse(`c${at}`, "Bash", { command }, `toolu_${at}`), { reply: `c${at}` }] : [],
    ]), result(["$UUID"])],
    // (Where nothing is refused, its hook says nothing or "allow".)
    allowed: async (box, id, at) => {
      const decision = (await box.answered(id, `h${at}`)).response.hookSpecificOutput?.permissionDecision ?? "allow";
      return decision === "ask" ? (await box.answered(id, `c${at}`)).response.behavior === "allow" : decision === "allow";
    },
  },
  Codex: {
    make: scriptedCodex, model: { providerID: "codex-cli", id: "gpt-test" },
    steps: commands.map(([command], at) => ({ ask: ["item/commandExecution/requestApproval", { itemId: `c${at}`, command }] })),
    allowed: async (box, id, at) => (await box.answeredFor(`c${at}`)).result.decision === "accept",
    // (It asks before every command that changes something, in Full Access too.)
    asks: box => box.sent("turn/start").at(-1).params.approvalPolicy === "untrusted",
  },
  Antigravity: {
    make: scriptedAcp, model: { providerID: "antigravity", id: "acp-test" },
    steps: commands.flatMap(([command], at) => [
      { update: { sessionUpdate: "tool_call", toolCallId: `t${at}`, kind: "execute", title: `Run \`${command}\``, status: "pending", rawInput: { command } } },
      { ask: ["session/request_permission", { toolCall: { toolCallId: `t${at}` }, options }] },
    ]),
    allowed: async (box, id, at) => (await box.answered("session/request_permission", at)).result.outcome.optionId === "yes",
    asks: box => box.sent("session/set_config_option").filter(message => message.params.configId === "mode").at(-1)?.params.value !== "yolo",
  },
};

for (const [name, agent] of Object.entries(agents)) for (const approval of ["askFirst", "fullAccess"]) for (const open of [false, true]) {
  test(`${name} is refused what you never allow${open ? " from now on" : ""}, whatever comes after it: ${approval}`, { timeout: 90000 }, async () => {
    const box = await agent.make();
    try {
      const settings = permissions => saveSettings(box.home, { permissions });
      settings(open ? [] : [...unreadable, ...permissions]);
      write(path.join(box.home, "box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
      const folder = path.join(box.home, "projects", "work");
      fs.mkdirSync(folder, { recursive: true });
      await box.start();
      const call = (method, route, body) => request(box.listener, method, route, body, headers, 60000);
      const made = await call("POST", "kuvo/sessions", { folder, model: agent.model, approval });
      assert.equal(made.status, 200, made.text);
      const id = made.json.info?.id ?? made.json.id;
      // (What its lead never allows is kept with it, on top of yours.)
      const kept = path.join(box.home, "agents/sessions", id, "session.json"), header = JSON.parse(fs.readFileSync(kept, "utf8"));
      header.metadata.kuvo.held = [rule("touch brought*", "deny")];
      write(kept, JSON.stringify(header));
      let turns = 0;
      const send = async words => { const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: `msg_${++turns}`, words, delivery: "steer" }); assert.equal(sent.status, 200, sent.text); };
      const ended = () => until(async () => (await box.rows(id)).filter(row => row.type === "idle").length >= turns, () => `The turn never ended.\n${box.log()}`, 30000);
      const first = agent.words?.(id) ?? "Say hello", all = open ? agent.next?.(id) ?? "Do them all" : first;
      if (open) {
        if (agent.ends) box.script(first, agent.ends);
        await send(first);
        await ended();
        settings(permissions);
      }
      box.script(all, agent.steps);
      await send(all);
      for (const [at, [command, fine]] of commands.entries()) {
        if (answers[command]) {
          const [ask] = await until(async () => { const asks = await sessionAsks(box.listener, id); return asks.length && asks; }, () => `Nothing was asked.\n${box.log()}`, 30000);
          settings([...permissions, ...unreadable, rule("touch late*", "deny"), rule("chmod now*", "allow")]);
          await answerSessionAsk(box.listener, id, ask.id, { answer: answers[command] });
        }
        assert.equal(await agent.allowed(box, id, at), fine, `${command}\n${box.log()}`);
      }
      if (agent.asks) assert.ok(agent.asks(box), "it was started to ask nothing");
      await ended();
      assert.deepEqual(await sessionAsks(box.listener, id), []);
    } finally {
      await box.close();
    }
  });
}
