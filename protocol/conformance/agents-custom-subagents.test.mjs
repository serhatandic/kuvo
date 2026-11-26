// Native role definitions, from the same settings file in a temporary home.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, write } from "./adapter.mjs";
import { result, scriptedClaude, streams } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { providers, scriptedAcp } from "./acp.mjs";

const skip = boxBinary().typescript && process.platform === "win32" ? "The reference bridge runs on Unix." : false;
const settings = (home, subagent_model, agents) => write(path.join(home, "box/opencode.json"), JSON.stringify({ subagent_model, agents }));
const definition = (description, system, extra = {}) => ({ mode: "subagent", description, system, ...extra });

function startFor(claude, text) {
  const heard = claude.heard();
  const prompt = heard.find(line => line.type === "user" && line.message.content.some(part => part.type === "text" && part.text.startsWith(text)));
  assert.ok(prompt, JSON.stringify(heard.slice(-4)));
  const start = heard.find(line => line.argv && line.pid === prompt.pid);
  const initialize = heard.find(line => line.request?.subtype === "initialize" && line.pid === prompt.pid);
  const flag = start.argv.indexOf("--agents");
  const agents = initialize?.request?.agents ?? (flag >= 0 ? JSON.parse(start.argv[flag + 1]) : {});
  return { start, agents };
}

test("Claude Code receives custom agents and the selected native model; a change reloads it", { skip, timeout: 60000 }, async () => {
  const claude = await scriptedClaude();
  const id = "ses_custom_claude";
  const agents = {
    reviewer: definition("Reviews a finished change.", "Review without editing.", { permissions: [{ action: "edit", resource: "*", effect: "deny" }] }),
    "Keyword Research": definition("Finds keywords.", "Research keywords.", { model: "openai/gpt-5" }),
    hidden: definition("Hidden", "Hidden", { hidden: true }),
    build: definition("Built-in", "Built-in"),
  };
  try {
    settings(claude.home, "claude-code/haiku", agents);
    claude.seed(id, { model: "default" });
    for (const text of ["Review this", "Review again"]) claude.script(text, [...streams("$UUID", [{ type: "text", text: "Reviewed." }]), result(["$UUID"])]);
    await claude.start();
    await claude.prompt(id, "Review this");
    await claude.idles(id);
    const first = startFor(claude, "Review this");
    assert.equal(first.start.env.CLAUDE_CODE_SUBAGENT_MODEL, "haiku");
    assert.deepEqual(Object.keys(first.agents).sort(), ["Keyword Research", "reviewer"]);
    assert.deepEqual(first.agents.reviewer, { description: "Reviews a finished change.", prompt: "Review without editing.", model: "haiku", disallowedTools: ["Edit", "MultiEdit", "Write", "NotebookEdit"] });
    assert.deepEqual(first.agents["Keyword Research"], { description: "Finds keywords.", prompt: "Research keywords." });
    settings(claude.home, "openai/gpt-5", agents);
    await claude.prompt(id, "Review again");
    await claude.idles(id, 2);
    const next = startFor(claude, "Review again");
    assert.notEqual(first.start.pid, next.start.pid);
    assert.equal(next.start.env.CLAUDE_CODE_SUBAGENT_MODEL, undefined);
    assert.equal(next.agents.reviewer.model, undefined);
  } finally { await claude.close(); }
});

test("Codex receives distinct role files and does not give a shell to a wholly denied agent", { skip, timeout: 60000 }, async () => {
  const codex = await scriptedCodex();
  const id = "ses_custom_codex";
  try {
    settings(codex.home, "codex-cli/gpt-5", {
      "Bug Hunter": definition("Find bugs", "Find the bugs.", { permissions: [{ action: "shell", resource: "*", effect: "deny" }] }),
      "bug-hunter": definition("Other bugs", "Find other bugs."),
      enabled: definition("A reserved name", "Do the work."),
    });
    codex.seed(id, { model: "default" });
    codex.script("Review", [["item/completed", { item: { type: "agentMessage", id: "a", text: "Reviewed." } }]]);
    await codex.start();
    await codex.prompt(id, "Review");
    await codex.idles(id);
    const config = codex.sent("thread/start").at(-1).params.config;
    assert.equal(config["agents.default_subagent_model"], "gpt-5");
    assert.equal(config["agents.bug_hunter.description"], "Find bugs");
    assert.equal(config["agents.bug_hunter_2.description"], "Other bugs");
    assert.equal(config["agents.enabled_agent.description"], "A reserved name");
    assert.match(fs.readFileSync(config["agents.bug_hunter.config_file"], "utf8"), /shell_tool = false/);
    assert.doesNotMatch(fs.readFileSync(config["agents.bug_hunter_2.config_file"], "utf8"), /shell_tool/);
  } finally { await codex.close(); }
});

test("Grok receives its custom agents as a plugin, with only a native model", { skip, timeout: 60000 }, async () => {
  const acp = await scriptedAcp({ names: ["grok"], agy: false });
  const id = "ses_custom_grok";
  try {
    settings(acp.home, "grok-cli/grok-4", { reviewer: definition("Review", "Review it.") });
    acp.seed(id, providers.grok);
    acp.script("Review", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Reviewed." } } }]);
    await acp.start();
    await acp.prompt(id, "Review");
    await acp.idles(id);
    const started = acp.started("grok").find(line => line.argv.includes("--plugin-dir"));
    assert.ok(started, JSON.stringify(acp.started("grok")));
    const args = started.argv;
    const folders = args.flatMap((value, index) => value === "--plugin-dir" ? [args[index + 1]] : []);
    const folder = folders.find(folder => fs.existsSync(path.join(folder, "agents", "reviewer.md")));
    assert.ok(folder, JSON.stringify(folders));
    const role = fs.readFileSync(path.join(folder, "agents", "reviewer.md"), "utf8");
    assert.match(role, /model: "grok-4"/);
    assert.match(role, /Review it\./);
  } finally { await acp.close(); }
});

test("Antigravity writes just its own custom-agent files and maps a native model to its tier", { skip, timeout: 60000 }, async () => {
  const acp = await scriptedAcp({ names: ["agy"], grok: false });
  const id = "ses_custom_agy";
  try {
    settings(acp.home, "antigravity/gemini-3-flash", { reviewer: definition("Review", "Review it.") });
    acp.seed(id, providers.agy);
    for (const text of ["Review", "Continue"]) acp.script(text, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Reviewed." } } }]);
    await acp.start();
    await acp.prompt(id, "Review");
    await acp.idles(id);
    const started = acp.started("agy").at(-1);
    assert.ok(started?.env?.GEMINI_HOME, JSON.stringify(started));
    const folder = path.join(started.env.GEMINI_HOME, "config", "agents");
    const role = path.join(folder, "reviewer.md");
    assert.match(fs.readFileSync(role, "utf8"), /model: "flash"/);
    assert.match(fs.readFileSync(role, "utf8"), /subagent: true/);
    const unrelated = path.join(folder, "mine.md");
    fs.writeFileSync(unrelated, "My own file.");
    settings(acp.home, "antigravity/gemini-3-pro", { build: definition("Built-in", "Built-in") });
    // The reference's engine list is cached; reconnect before checking removal.
    await acp.stop();
    await acp.start();
    await acp.prompt(id, "Continue");
    await acp.idles(id, 2);
    assert.equal(fs.existsSync(role), false);
    assert.equal(fs.readFileSync(unrelated, "utf8"), "My own file.");
  } finally { await acp.close(); }
});
