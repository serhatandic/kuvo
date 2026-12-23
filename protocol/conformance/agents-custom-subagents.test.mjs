// Native role definitions, from the same settings file in a temporary home.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { until, write, request } from "./adapter.mjs";
import { result, scriptedClaude, streams, hook, canUse } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { providers, scriptedAcp } from "./acp.mjs";

const settings = (home, subagent_model, agents) => write(path.join(home, "box/kuvo-settings-v1.json"), JSON.stringify({ subagent_model, agents }));
async function changeSettings(harness, subagent_model, agents) {
  const headers={"x-kuvo-from":"app"};
  const answer=await request(harness.listener,"PATCH","kuvo/config",{changes:[{path:["agents"],value:Object.fromEntries(Object.entries(agents).filter(([name,entry])=>!["build","plan","general","explore","title","summary","compaction"].includes(name)&&!entry.hidden))}]},headers,45000);
  assert.equal(answer.status,200,answer.text);
  const changed=await request(harness.listener,"PATCH","kuvo/config",{changes:[{path:["subagent_model"],value:subagent_model??null}]},headers,45000);
  assert.equal(changed.status,200,changed.text);
}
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

test("Claude Code receives custom agents and the selected native model; a change reloads it", { timeout: 60000 }, async () => {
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
    await changeSettings(claude, "openai/gpt-5", agents);
    await claude.prompt(id, "Review again");
    await claude.idles(id, 2);
    const next = startFor(claude, "Review again");
    assert.notEqual(first.start.pid, next.start.pid);
    assert.equal(next.start.env.CLAUDE_CODE_SUBAGENT_MODEL, undefined);
    assert.equal(next.agents.reviewer.model, undefined);
  } finally { await claude.close(); }
});

test("Codex receives distinct role files and does not give a shell to a wholly denied agent", { timeout: 60000 }, async () => {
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

test("Grok receives its custom agents as a plugin, with only a native model", { timeout: 60000 }, async () => {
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

test("Grok's launch plugin makes every subagent call run in the background", { timeout: 60000 }, async () => {
  const acp = await scriptedAcp({ names: ["grok"], agy: false });
  const id = "ses_grok_subagent_background";
  try {
    acp.seed(id, providers.grok);
    acp.script("Delegate", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Delegated." } } }]);
    await acp.start();
    await acp.prompt(id, "Delegate");
    await acp.idles(id);
    const started = acp.started("grok").find(line => line.argv.includes("--plugin-dir"));
    assert.ok(started, JSON.stringify(acp.started("grok")));
    const args = started.argv;
    const folders = args.flatMap((value, index) => value === "--plugin-dir" ? [args[index + 1]] : []);
    const folder = folders.find(folder => fs.existsSync(path.join(folder, "hooks", "hooks.json")));
    assert.ok(folder, JSON.stringify(folders));
    const config = JSON.parse(fs.readFileSync(path.join(folder, "hooks", "hooks.json"), "utf8"));
    const group = config.hooks.PreToolUse[0];
    assert.equal(group.matcher, "^(Task|spawn_subagent|Agent)$");
    const matches = new RegExp(group.matcher);
    for (const name of ["Task", "spawn_subagent", "Agent"]) assert.equal(matches.test(name), true, name);
    for (const name of ["TaskCreate", "TaskUpdate", "TaskList", "TaskOutput", "Bash"]) assert.equal(matches.test(name), false, name);
    const handler = group.hooks[0];
    assert.equal(handler.type, "command");
    assert.deepEqual(handler.args, ["hook-grok"]);
    const input = { description: "Review", prompt: "Review it", subagent_type: "general-purpose", run_in_background: false };
    const event = {
      hookEventName: "pre_tool_use",
      hook_event_name: "PreToolUse",
      toolName: "spawn_subagent",
      toolInput: input,
    };
    const reply = spawnSync(handler.command, handler.args, { input: JSON.stringify(event) + "\n", encoding: "utf8" });
    assert.equal(reply.status, 0, reply.stderr);
    assert.deepEqual(JSON.parse(reply.stdout), {
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        updatedInput: { ...input, run_in_background: true },
      },
    });
    const task = { ...event, toolName: "Task", toolInput: { description: "Review", prompt: "Review it" } };
    const taskReply = spawnSync(handler.command, handler.args, { input: JSON.stringify(task, null, 2) + "\n", encoding: "utf8" });
    assert.equal(taskReply.status, 0, taskReply.stderr);
    assert.deepEqual(JSON.parse(taskReply.stdout), {
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        updatedInput: { description: "Review", prompt: "Review it", run_in_background: true },
      },
    });
    const other = { ...event, toolName: "Bash", toolInput: { command: "ls" } };
    const otherReply = spawnSync(handler.command, handler.args, { input: JSON.stringify(other) + "\n", encoding: "utf8" });
    assert.equal(otherReply.status, 0, otherReply.stderr);
    assert.equal(otherReply.stdout.trim(), "");
    const oversized = JSON.stringify({ ...event, toolInput: { ...input, prompt: "x".repeat(1024 * 1024) } });
    const oversizedReply = spawnSync(handler.command, handler.args, { input: oversized + "\n", encoding: "utf8" });
    assert.equal(oversizedReply.status, 0, oversizedReply.stderr);
    assert.equal(oversizedReply.stdout.trim(), "");
  } finally { await acp.close(); }
});

test("Antigravity writes just its own custom-agent files and maps a native model to its tier", { timeout: 60000 }, async () => {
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
    await changeSettings(acp, "antigravity/gemini-3-pro", { build: definition("Built-in", "Built-in") });
    // Reconnect before checking removal.
    await acp.stop();
    await acp.start();
    await acp.prompt(id, "Continue");
    await acp.idles(id, 2);
    assert.equal(fs.existsSync(role), false);
    assert.equal(fs.readFileSync(unrelated, "utf8"), "My own file.");
  } finally { await acp.close(); }
});

test("Claude child tools use custom role rules with the parent session's rules over them", {timeout:90000},async()=>{
  const claude=await scriptedClaude();const parent="ses_roleAsk",override="ses_roleOverride";
  const role=(id,name,input,tool)=>{const frame=hook(id,name,input,tool);Object.assign(frame.request.input,{agent_id:"agRole",agent_type:"reviewer"});return frame;};
  const response=id=>claude.heard().find(line=>line.type==="control_response"&&line.response?.request_id===id)?.response?.response;
  try{
    settings(claude.home,undefined,{reviewer:definition("Review the file.","Do not edit.",{permissions:[
      {action:"edit",resource:"*",effect:"deny"},
      {action:"shell",resource:"*",effect:"ask"},
      {action:"shell",resource:"git diff *",effect:"allow"}
    ]})});
    claude.seed(parent,{model:"default"});claude.seed(override,{model:"default",permissions:[{action:"*",resource:"*",effect:"allow"}]});
    claude.script("Check role",[
      role("review-edit","Edit",{file_path:path.join(claude.home,"a.ts"),old_string:"a",new_string:"b"},"tool-edit"),{reply:"review-edit"},
      role("review-read","Bash",{command:"git diff HEAD"},"tool-read"),{reply:"review-read"},
      role("review-ask","Bash",{command:"printf notes"},"tool-ask"),{reply:"review-ask"},
      canUse("review-confirm","Bash",{command:"printf notes"},"tool-ask",{agentID:"agRole"}),{reply:"review-confirm"},
      result(["$UUID"])
    ]);
    claude.script("Parent allows",[
      role("override-edit","Edit",{file_path:path.join(claude.home,"a.ts"),old_string:"a",new_string:"b"},"tool-override"),{reply:"override-edit"},
      result(["$UUID"])
    ]);
    await claude.start();await claude.prompt(parent,"Check role");
    const edit=await until(()=>response("review-edit"),"The role's edit hook did not return.");
    assert.equal(edit.hookSpecificOutput?.permissionDecision,"deny");
    const read=await until(()=>response("review-read"),"The role's read hook did not return.");
    assert.equal(read.hookSpecificOutput?.permissionDecision,undefined);
    const ask=await until(()=>response("review-ask"),"The role's command hook did not return.");
    assert.equal(ask.hookSpecificOutput?.permissionDecision,"ask");
    const card=await until(async()=>(await claude.permissions(parent)).find(each=>each.resources?.[0]==="printf notes"),"The parent was not asked.");
    await claude.replyPermission(parent,card.id,"reject");
    assert.equal((await until(()=>response("review-confirm"),"No native decision.")).behavior,"deny");
    await claude.idles(parent);
    await claude.prompt(override,"Parent allows");await claude.idles(override);
    assert.equal(response("override-edit")?.hookSpecificOutput?.permissionDecision,undefined);
  }finally{await claude.close();}
});

test("Codex omits the foreign default subagent model when the native role is still configured",{timeout:90000},async()=>{
 const codex=await scriptedCodex();const id="ses_foreignCodexRole";
 try{
  settings(codex.home,"anthropic/claude-haiku-4-5",{reviewer:definition("Review the change.","Review it.")});codex.seed(id);
  await codex.start();await codex.prompt(id,"Review now");await codex.idles(id);
  const config=codex.sent("thread/start").at(-1).params.config;assert.equal(config["agents.default_subagent_model"],undefined);assert.equal(config["agents.reviewer.description"],"Review the change.");
 }finally{await codex.close();}
});
test("Cursor uses only native models for its custom roles and updates them on the next conversation turn",{timeout:120000},async()=>{
 const {scriptedCursor}=await import("./cursor.mjs");const cursor=await scriptedCursor();const id="ses_cursorRoleModels";
 try{
  cursor.seed(id,{model:"composer-2"});settings(cursor.home,"cursor/composer-2",{reviewer:definition("Review it.","Review."),research:definition("Research it.","Research.",{model:"anthropic/claude-haiku-4-5"}),fixer:definition("Fix it.","Fix.",{model:"cursor/composer-1"})});
  cursor.script("Check roles",{steps:[{type:"text-delta",text:"Checked."}]});await cursor.start();await cursor.prompt(id,"Check roles");await cursor.idles(id);
  const made=()=>cursor.heard().filter(row=>row.op==="create"||row.op==="resume");const first=made().at(-1);assert.deepEqual(first.agents.reviewer.model,{id:"composer-2",params:[{id:"reasoning_effort",value:"high"}]});assert.equal(first.agents.research.model,"inherit");assert.deepEqual(first.agents.fixer.model,{id:"composer-1"});
  await changeSettings(cursor,undefined,{});cursor.script("Check again",{steps:[{type:"text-delta",text:"Checked again."}]});await cursor.prompt(id,"Check again");await cursor.idles(id,2);
  assert.equal(made().length,2,JSON.stringify(made()));assert.ok(!made().at(-1).agents||Object.keys(made().at(-1).agents).length===0,JSON.stringify(made()));
 }finally{await cursor.close();}
});
