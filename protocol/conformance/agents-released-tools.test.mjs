// Every coding agent reaches Kuvo's tools on a box started as a released one is (`releasedStart`:
// its start's environment and its engine's tools setting): what each agent is given of Kuvo's
// tools answers a call, the way that agent makes it, and still does after the box restarts.
// 11-29: two releases' tools failed on every install while these passed on boxes started without it.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import { callKuvoTool, listKuvoTools, request, write } from "./adapter.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { result, scriptedClaude, streams } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { CURSOR_PROVIDER, resolveCursorBun, seedCursorAuth, scriptedCursor, writeStandInCursorSdk } from "./cursor.mjs";

const skip = process.platform === "win32" ? "A released start's environment is Unix's here." : false;

/** What an agent was given of Kuvo's tools, as `callKuvoTool` takes it. */
const fromEnv = (env) => Array.isArray(env) ? Object.fromEntries(env.map(({ name, value }) => [name, value])) : env ?? {};
const fromHeaders = (headers) => Array.isArray(headers) ? Object.fromEntries(headers.map(({ name, value }) => [name, value])) : headers ?? {};
function server(given, why, env) {
  assert.ok(given, why);
  if (given.url) return { url: given.url, headers: fromHeaders(given.headers ?? given.http_headers) };
  return { command: given.command, args: given.args ?? [], env: { ...env, ...fromEnv(given.env) } };
}

/** Its wake-ups, through Kuvo's tools as the agent was given them: answered, not failed. */
async function reaches(given, why, env) {
  const configured = server(given, why, env);
  const answer = await callKuvoTool(configured, "list_wake_ups");
  assert.equal(answer.isError, false, JSON.stringify(answer.said).slice(0, 600));
  assert.ok(answer.text.trim(), JSON.stringify(answer.said).slice(0, 600));
  // A fixture speaks the same MCP transport as its real agent would. Its
  // fallback tools must already be offered even with no integrations added.
  // This proves reachability, not whether the proprietary runner refreshes
  // the model's tool catalog when it receives list_changed.
  const offered = (await listKuvoTools(configured)).map(tool => tool.name);
  assert.ok(offered.includes("integration_list") && offered.includes("integration_call"), JSON.stringify(offered));
  assert.ok(offered.includes("run_in_background"), "run_in_background wasn't offered: " + JSON.stringify(offered));
  const list = await callKuvoTool(configured, "integration_list");
  assert.equal(list.isError, false, JSON.stringify(list.said));
  assert.deepEqual(JSON.parse(list.text), []);
  const call = await callKuvoTool(configured, "integration_call", { integration: "not-connected", tool: "read", arguments: {} });
  assert.equal(call.isError, true, JSON.stringify(call.said));
  assert.match(call.text, /isn't connected/);
}

/** One harness: a conversation's turn, then Kuvo's tools as given, again after a restart. */
async function released(open, turn, given) {
  const agent = await open();
  try {
    await agent.start();
    await turn(agent, 1);
    await reaches(given(agent), "It was never given Kuvo's tools.\n" + agent.log(), agent.env);
    await agent.stop();
    await agent.start();
    await turn(agent, 2);
    await reaches(given(agent), "After a restart it wasn't given Kuvo's tools.\n" + agent.log(), agent.env);
  } catch (error) {
    throw new Error([error.message, agent.log()].join("\n"), { cause: error });
  } finally {
    await agent.close();
  }
}

const folder = (home, id) => {
  const directory = path.join(home, "projects", id);
  fs.mkdirSync(directory, { recursive: true });
  return directory;
};

describe("Kuvo's tools for every agent, on a box started as a released one is", { skip }, () => {
  test("Claude Code", { timeout: 90000 }, async () => {
    const id = "ses_releasedClaude";
    await released(async () => {
      const claude = await scriptedClaude({ released: true });
      claude.seed(id, { directory: folder(claude.home, id), model: "default" });
      return claude;
    }, async (claude, count) => {
      claude.script(`go ${count}`, [...streams("$UUID", [{ type: "text", text: "Hi." }]), result(["$UUID"])]);
      await claude.prompt(id, `go ${count}`);
      await claude.idles(id, count);
    }, (claude) => claude.heard().filter((line) => line.request?.subtype === "mcp_set_servers").at(-1)?.request.servers["kuvo"]);
  });

  test("Codex", { timeout: 90000 }, async () => {
    const id = "ses_releasedCodex";
    await released(async () => {
      const codex = await scriptedCodex({ released: true });
      codex.seed(id, { directory: folder(codex.home, id) });
      return codex;
    }, async (codex, count) => {
      codex.script(`go ${count}`, [["item/completed", { item: { type: "agentMessage", id: `m${count}`, text: "Hi." } }]]);
      await codex.prompt(id, `go ${count}`);
      await codex.idles(id, count);
    }, (codex) => {
      const started = [...codex.sent("thread/start"), ...codex.sent("thread/resume")].at(-1);
      return started?.params.config?.["mcp_servers.kuvo"];
    });
  });

  for (const [name, kind] of [["Antigravity", "agy"]]) {
    test(name, { timeout: 90000 }, async () => {
      const id = `ses_released${kind}`;
      await released(async () => {
        const acp = await scriptedAcp({ released: true });
        acp.seed(id, providers[kind], { directory: folder(acp.home, id) });
        return acp;
      }, async (acp, count) => {
        acp.script(`go ${count}`, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Hi." } } }]);
        await acp.prompt(id, `go ${count}`);
        await acp.idles(id, count);
      }, (acp) => {
        const opened = [...acp.sent("session/new"), ...acp.sent("session/load"), ...acp.sent("session/resume")].at(-1);
        return opened?.params.mcpServers?.find((each) => each.name === "kuvo");
      });
    });
  }

  test("Cursor", { timeout: 90000 }, async () => {
    const id = "ses_releasedCursor";
    await released(async () => {
      const cursor = await scriptedCursor({ released: true });
      cursor.seed(id, { directory: folder(cursor.home, id) });
      return cursor;
    }, async (cursor, count) => {
      cursor.script(`go ${count}`, { steps: [{ type: "text-delta", text: "Hi." }], result: { status: "finished" } });
      await cursor.prompt(id, `go ${count}`);
      await cursor.idles(id, count);
    }, (cursor) => cursor.heard().filter((line) => line.op === "create" || line.op === "resume").at(-1)?.mcpServers?.["kuvo"]);
  });
});

test("an unreadable file credential never reaches an agent as an empty credential", { timeout: 90000, skip }, async () => {
  const claude = await scriptedClaude({ released: true });
  try {
    for (const [id, readable] of [["ses_missingFileCredential", false], ["ses_keptFileCredential", true]]) {
      const dir = folder(claude.home, id);
      fs.writeFileSync(path.join(dir, "opencode.json"), JSON.stringify({ mcp: { servers: {
        docs: { type: "remote", url: "https://docs.example.invalid/mcp", oauth: false, headers: { Authorization: "Bearer {file:token.txt}" } },
      } } }));
      if (readable) fs.writeFileSync(path.join(dir, "token.txt"), "fixture-token");
      claude.seed(id, { directory: dir, model: "default" });
    }
    await claude.start();
    for (const [id, readable] of [["ses_missingFileCredential", false], ["ses_keptFileCredential", true]]) {
      // (The project's servers are there once the person said yes to them.)
      const dir = folder(claude.home, id), headers = { "x-kuvo-from": "app" };
      const { entries } = (await request(claude.listener, "GET", `kuvo/project-starts?folder=${encodeURIComponent(dir)}`, undefined, headers)).json;
      const said = await request(claude.listener, "POST", "kuvo/project-starts", { folder: dir, answers: entries.map(({ digest }) => ({ digest, answer: "yes" })) }, headers);
      assert.equal(said.status, 200, said.text);
      const text = `go ${id}`;
      claude.script(text, [...streams("$UUID", [{ type: "text", text: "Hi." }]), result(["$UUID"])]);
      await claude.prompt(id, text);
      await claude.idles(id, 1);
      const heard = claude.heard();
      const user = heard.find(line => line.type === "user" && line.message?.content?.some(part => part.type === "text" && part.text.startsWith(text)));
      assert.ok(user, "Claude Code wasn't asked.");
      const told = heard.filter(line => line.pid === user.pid && line.request?.subtype === "mcp_set_servers").at(-1)?.request.servers;
      assert.ok(told?.["kuvo"]);
      assert.equal(Object.hasOwn(told, "docs"), readable, "The agent must only be given this server when its credential can be read.");
    }
  } finally {
    await claude.close();
  }
});

// Both adapters can keep the same conversation open after a model switch. Signing one out
// must not revoke the other's already-issued tools connection.
test("Signing Codex out leaves Cursor's tools working in the same conversation", { skip, timeout: 90000 }, async t => {
  const codex = await scriptedCodex({ released: true });
  t.after(() => codex.close());
  const id = "ses_sharedTools";
  codex.seed(id, { directory: folder(codex.home, id) });
  seedCursorAuth(codex.home);
  writeStandInCursorSdk(codex.home, codex.root);
  codex.env.KUVO_CURSOR_BUN = resolveCursorBun(path.join(codex.root, "bin"));
  codex.script("Codex turn", [["item/completed", { item: { type: "agentMessage", id: "first", text: "Hi." } }]]);
  write(path.join(codex.root, "cursor-script.json"), JSON.stringify({
    "Cursor turn": { steps: [{ type: "text-delta", text: "Hello." }], result: { status: "finished" } },
  }));
  await codex.start();
  await codex.prompt(id, "Codex turn");
  assert.equal((await codex.idles(id)).at(-1).outcome, "succeeded");
  await reaches(codex.sent("thread/start").at(-1)?.params.config?.["mcp_servers.kuvo"], "Codex did not receive tools", codex.env);
  const headers = { "x-kuvo-from": "app" };
  const selected = await request(codex.listener, "POST", codex.route(id) + "/model",
    { model: { providerID: CURSOR_PROVIDER, id: "composer-2" } }, headers);
  assert.equal(selected.status, 200, selected.text);
  await codex.prompt(id, "Cursor turn");
  assert.equal((await codex.idles(id, 2)).at(-1).outcome, "succeeded");
  const heard = fs.readFileSync(path.join(codex.root, "cursor-heard.jsonl"), "utf8")
    .trim().split("\n").map(JSON.parse);
  const tools = heard.filter(line => line.op === "create" || line.op === "resume").at(-1)?.mcpServers?.["kuvo"];
  await reaches(tools, "Cursor did not receive tools", codex.env);
  const out = await request(codex.listener, "POST", "kuvo/agents/api/integration/codex-cli/disconnect", {}, headers);
  assert.equal(out.status, 200, out.text);
  await reaches(tools, "Cursor's key was revoked when Codex signed out", codex.env);
});
