// What Settings › Permissions never allows is refused whatever else is allowed, before it or after,
// in Ask First and in Full Access, for each agent that asks Kuvo (scripted stand-ins of them).
// OpenCode, which is given rules of its own, has its own scenario (agents-opencode-long-settings).
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { headers, hook, result, scriptedClaude, sessionAsks } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { scriptedAcp } from "./acp.mjs";

const rule = (resource, effect) => ({ action: "shell", resource, effect });
const permissions = [rule("touch never*", "deny"), rule("touch *", "allow"), rule("mkdir *", "allow"), rule("mkdir never*", "deny")];
const commands = [["touch never-this", false], ["touch fine", true], ["mkdir never-that", false], ["mkdir fine-too", true], ["mkdir fine && touch never-hidden", false]];
const options = [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }];

const agents = {
  "Claude Code": {
    // (The stand-in's answers are found by their conversation's "go".)
    words: id => `go ${id}`, make: scriptedClaude, model: { providerID: "claude-code", id: "default" },
    steps: [...commands.flatMap(([command], at) => [hook(`h${at}`, "Bash", { command }, `toolu_${at}`), { reply: `h${at}` }]), result(["$UUID"])],
    // (Where nothing is refused, its hook says nothing or "allow".)
    allowed: async (box, id, at) => ((await box.answered(id, `h${at}`)).response.hookSpecificOutput?.permissionDecision ?? "allow") === "allow",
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
    asks: box => !box.sent("session/set_config_option").some(message => message.params.configId === "mode" && message.params.value === "yolo"),
  },
};

for (const [name, agent] of Object.entries(agents)) for (const approval of ["askFirst", "fullAccess"]) {
  test(`${name} is refused what you never allow, whatever comes after it: ${approval}`, { timeout: 90000 }, async () => {
    const box = await agent.make();
    try {
      write(path.join(box.home, "box/kuvo-settings-v1.json"), JSON.stringify({ permissions }));
      write(path.join(box.home, "box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
      const folder = path.join(box.home, "projects", "work");
      fs.mkdirSync(folder, { recursive: true });
      box.script(agent.words ? "go …" : "Do them all", agent.steps);
      await box.start();
      const call = (method, route, body) => request(box.listener, method, route, body, headers, 60000);
      const made = await call("POST", "kuvo/sessions", { folder, model: agent.model, approval });
      assert.equal(made.status, 200, made.text);
      const id = made.json.info?.id ?? made.json.id;
      const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: "msg_all", words: agent.words?.(id) ?? "Do them all", delivery: "steer" });
      assert.equal(sent.status, 200, sent.text);
      for (const [at, [command, fine]] of commands.entries()) assert.equal(await agent.allowed(box, id, at), fine, `${command}\n${box.log()}`);
      if (agent.asks) assert.ok(agent.asks(box), "it was started to ask nothing");
      await until(async () => (await box.rows(id)).some(row => row.type === "idle"), () => `The turn never ended.\n${box.log()}`, 30000);
      assert.deepEqual(await sessionAsks(box.listener, id), []);
    } finally {
      await box.close();
    }
  });
}
