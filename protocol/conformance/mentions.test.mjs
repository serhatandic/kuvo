// A conversation's @ suggestions and the file list for older clients; the source
// conversation inventory and project files are fixtures, not mocked route replies.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { request, until, write } from "./adapter.mjs";
import { offShape } from "./match.mjs";

const headers = { "x-kuvo-from": "app" };
test("a conversation suggests its project's files and other named conversations in order", async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("mention-files");
  const app = path.join(here.home, "app"), api = path.join(here.home, "api");
  for (const [file, at] of [["app/App.swift", 10], ["app/src/App.swift", 40], ["app/src/AppDelegate.swift", 30], ["app/docs/app-notes.md", 20], ["app/lib/map.ts", 50], ["api/README.md", 60]]) {
    const full = path.join(here.home, file);
    write(full, "");
    fs.utimesSync(full, at, at);
  }
  write(path.join(here.home, "box/projects.json"), JSON.stringify({ version: 1, projects: [{ directory: app, folders: [api], name: "App" }, { directory: path.join(here.home, "fixes"), name: "Fixes" }] }));
  for (const [id, title, updated] of [["ses_here", "Here", 100], ["ses_fix", "Fix login", 90], ["ses_fixture", "Fixture cleanup", 80], ["ses_word", "Login fix", 70], ["ses_prefix", "Prefix tests", 60], ["ses_cafe", "Café menu", 50]]) {
    here.agents.seed(id, { title, directory: app, created: updated, updated });
  }
  const fixes = path.join(here.home, "fixes");
  fs.mkdirSync(fixes);
  here.agents.seed("ses_docs", { title: "Docs", directory: fixes, created: 40, updated: 40 });
  const record = await here.start().ready();
  await until(async () => {
    try {
      const answer = await request(record, "GET", "kuvo/sessions/list", undefined, headers);
      return answer.status === 200 && answer.json.sessions?.ses_here;
    } catch { return false; }
  }, "The conversation list has not arrived");
  const route = "kuvo/sessions/ses_here/mentions";
  const suggest = async query => {
    const answer = await request(record, "GET", `${route}?${query}`, undefined, headers);
    assert.equal(answer.status, 200, answer.text);
    assert.equal(offShape("GET", route, answer), null);
    return answer.json.mentions;
  };
  assert.deepEqual((await suggest("for=files&q=app")).map(each => each.text), ["@app/", "@App.swift", "@src/App.swift", "@docs/app-notes.md", "@src/AppDelegate.swift", "@lib/map.ts"]);
  assert.deepEqual((await suggest("for=files&q=readme"))[0], { text: "@api/README.md", title: "README.md", detail: "api", kind: "file", session: null });
  assert.equal((await suggest("for=files&q=swift&limit=2")).length, 2);
  assert.deepEqual((await suggest("for=files&q=")).map(each => each.text), ["@app/", "@api/", "@api/README.md", "@lib/map.ts", "@src/App.swift", "@src/AppDelegate.swift", "@docs/app-notes.md", "@App.swift"]);
  assert.deepEqual((await suggest("for=agents&q=FIX")).map(each => each.title), ["Fix login", "Fixture cleanup", "Login fix", "Prefix tests", "Docs"]);
  assert.deepEqual((await suggest("for=agents&q=fix%20l")).map(each => each.title), ["Fix login"]);
  assert.deepEqual((await suggest("for=agents&q=&limit=3")).map(each => each.session), ["ses_fix", "ses_fixture", "ses_word"]);
  assert.deepEqual((await suggest("for=agents&q=cafe"))[0], { text: "@Café menu", title: "Café menu", detail: "App", kind: "session", session: "ses_cafe" });
  const first = await request(record, "GET", "kuvo/sessions/new/mentions?for=agents&q=cafe", undefined, headers);
  assert.equal(first.json.mentions[0].session, "ses_cafe");
  assert.equal((await request(record, "GET", `${route}?q=a`, undefined, headers)).status, 400);
  assert.equal((await request(record, "GET", "kuvo/sessions/ses_none/mentions?for=files", undefined, headers)).status, 404);
});

test("a bot picked from another computer keeps its face and session on send", async t => {
  const { seedPeerSetup } = await import("./peer-fixture.mjs");
  const { computer, relay } = await bench(t, { agents: true, presenceEvents: true });
  const here = await computer("Host");
  const { member, save } = seedPeerSetup(here.home, relay.url);
  const look = { color: "sky", shape: "gem", face: "happy" };
  const bot = { session: "ses_ben", id: "bot_ben", kind: "bot", name: "Ben", look };
  const now = Date.now();
  save("run/peer-agents.json", { [member.key]: { at: now, heard: now, kind: member.kind, features: ["moves"], list: [bot] } });
  here.agents.seed("ses_here", { title: "Here" });
  const record = await here.start().ready();
  const route = "kuvo/sessions/ses_here";
  const picked = await until(async () => {
    const reply = await request(record, "GET", route + "/mentions?for=agents&q=ben", undefined, headers);
    return reply.json?.mentions?.find(row => row.session === bot.session);
  }, "The remote bot never appeared");
  assert.deepEqual(picked.bot, { id: bot.id, look });
  const id = "msg_peer";
  const sent = await request(record, "POST", route + "/send", { id, words: picked.text, named: [picked.session] }, headers);
  assert.equal(sent.status, 200, sent.text);
  const stored = await until(async () => (await here.agents.rows(record, "ses_here")).find(row => row.id === id), "The message never arrived");
  assert.deepEqual(stored.metadata.kuvo.parts.agents.map(agent => agent.session), [bot.session]);
});
