// The way everyone with Kuvo Code 0.7.2 on a Mac comes back: its app is replaced by the new one, which
// moves its folder and starts Kuvo, and that Kuvo is asked for everything that was there. 0.7.2's own
// code wrote the folder; `mac-installer.mjs` says what else is real. (Sparkle putting the new app in the
// old one's place, and the Keychain, are stand-ins.) The conversations open with the pinned OpenCode.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { earlierMac, everything, mac, onMac } from "./mac-installer.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const date = "2026-10-01T10:00:00Z";
const sessions = {
  ses_e1f290557ffeEzeWbOYhplyf1n: "git edit",
  ses_e1f2902d8ffecmgtpdgKfSv9dT: "chat",
  ses_e1f290231ffem8O3cbwyLckp1C: "chat (fork #1)",
  ses_e1f290212ffejK1oLIGU04GqkK: "in worktree",
  ses_e1f290128ffeFZrAVqV9A0yaZp: "plain",
};
const botSession = "ses_e1f290128ffeFZrAVqV9A0yaZp";

/** What a person had in 0.7.2 beside its sessions, each file as 0.7.2 wrote it. */
function used(before) {
  const json = (name, value) => write(path.join(before.S, name), JSON.stringify(value, null, 2));
  const folder = path.join(before.S, "bots/bot_a1");
  write(path.join(folder, "MEMORY.md"), "## Job\nStay watchful\n\n## Notes\nThe build is on Fridays.\n");
  write(path.join(folder, "workspace/notes.md"), "bot work");
  json("bots.json", [{
    id: "bot_a1", name: "Scout", job: "Stay watchful", instructions: "Stay watchful", jobInMemory: true,
    look: { color: "mint", shape: "round", face: "happy" }, folder, sessionID: botSession, created: date,
  }]);
  json("groups.json", [{
    id: "grp_team", name: "Release", purpose: "Plan each week’s release", members: ["bot_a1"],
    seats: {}, heard: { bot_a1: "gm_2" }, created: date, viewed: date,
  }]);
  json("groups/grp_team.json", [
    { id: "gm_1", text: "What’s left?", time: date, kind: "message" },
    { id: "gm_2", author: "bot_a1", text: "Only the notes.", time: "2026-10-01T10:01:00Z", kind: "message" },
  ]);
  json("personalities.json", [{ id: "custom.keep", name: "Keep", description: "Be precise.", symbol: "star" }]);
  json("agent-messages.json", [{
    from: "ses_e1f290557ffeEzeWbOYhplyf1n", name: "git edit", to: "ses_far", machine: "fixture-machine", text: "Is the build green?",
  }]);
  const data = value => `<data>${Buffer.from(JSON.stringify(value)).toString("base64")}</data>`;
  write(before.preferences, `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>
    <key>projectFolders</key><array><string>${before.repository}</string></array>
    <key>projectSettings</key>${data({ [before.repository]: { name: "Shop", folders: [], run: "make dev" } })}
    <key>git.branchPrefix</key><string>carried/</string>
    <key>toolApproval</key><string>askFirst</string>
    <key>favoriteModels</key><string>anthropic/claude-opus-4-8</string>
  </dict></plist>`);
  assert.equal(spawnSync("/usr/bin/plutil", ["-convert", "binary1", before.preferences]).status, 0);
}

test("Kuvo Code 0.7.2 becomes the new Kuvo with everything that was in it", onMac, async t => {
  const here = await mac(t, { earlier: earlierMac });
  const { before } = here;
  used(before);
  if (pinned) {
    const program = path.join(here.account, ".opencode/bin/opencode");
    fs.mkdirSync(path.dirname(program), { recursive: true });
    fs.symlinkSync(fs.realpathSync(pinned), program);
    here.env.PATH = path.dirname(program) + ":" + here.env.PATH;
  }
  const folder = everything(before.S), preferences = fs.readFileSync(before.preferences);

  assert.deepEqual(here.open(), { verdict: "app-07", ran: "move" });
  const listener = await here.answers();
  const ask = async (route, method = "GET", body) => {
    const answer = await request(listener, method, route, body, { "x-kuvo-from": "app" }, 60000);
    assert.equal(answer.status, 200, `${route}: ${answer.text}`);
    return answer.json;
  };

  await t.test("its folder and preferences stay as they were", () => {
    assert.deepEqual(everything(before.S), folder);
    assert.deepEqual(fs.readFileSync(before.preferences), preferences);
  });

  await t.test("its sessions", async () => {
    let list;
    await until(async () => (list = (await ask("kuvo/sessions/list")).sessions)[botSession]?.title,
      () => `Not listed: ${JSON.stringify(list).slice(0, 2000)}`, 30000, 250);
    assert.deepEqual(Object.fromEntries(Object.entries(list).map(([id, each]) => [id, each.title])), sessions);
    assert.equal(list.ses_e1f290557ffeEzeWbOYhplyf1n.directory, before.repository);
    assert.equal(list.ses_e1f2902d8ffecmgtpdgKfSv9dT.directory, path.join(here.home, "chats/c1"));
  });

  await t.test("a session opens with its messages", { skip: !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode." }, async () => {
    const rows = await ask("kuvo/agents/api/session/ses_e1f290557ffeEzeWbOYhplyf1n/message?limit=50&order=asc");
    const said = JSON.stringify(rows.data ?? rows);
    assert.match(said, /In a\.txt, replace line two\./);
    assert.match(said, /Done, as /);
  });

  await t.test("its bot, with its conversation and memory", async () => {
    const { bots } = await ask("kuvo/bots");
    assert.deepEqual(bots.map(({ id, name, session }) => ({ id, name, session })), [{ id: "bot_a1", name: "Scout", session: botSession }]);
    assert.deepEqual([bots[0].look.color, bots[0].look.shape], ["mint", "round"]);
    assert.match(fs.readFileSync(path.join(here.home, "bots/bot_a1/MEMORY.md"), "utf8"), /The build is on Fridays\./);
    assert.equal(fs.readFileSync(path.join(here.home, "bots/bot_a1/workspace/notes.md"), "utf8"), "bot work");
  });

  await t.test("its group chat, with what was said", async () => {
    let chats;
    await until(async () => (chats = await ask("kuvo/group_chats")) && chats.groupChats.some(chat => chat.name === "Release"),
      () => `No group chat: ${JSON.stringify(chats)}`, 30000, 250);
    const { id, host } = chats.groupChats.find(chat => chat.name === "Release").groupChat;
    const said = JSON.stringify(await ask(`kuvo/group_chats/${id}?host=${encodeURIComponent(host)}`));
    assert.match(said, /What’s left\?/);
    assert.match(said, /Only the notes\./);
  });

  await t.test("its project, with its name and Run command", async () => {
    const { projects } = await ask("kuvo/projects");
    const project = projects.find(each => each.directory === before.repository);
    assert.deepEqual([project?.name, project?.run], ["Shop", "make dev"], JSON.stringify(projects));
  });

  await t.test("its settings", async () => {
    assert.match(JSON.stringify(await ask("kuvo/personalities")), /Be precise\./);
    assert.match(fs.readFileSync(path.join(here.home, "config/opencode/opencode.json"), "utf8"), /"branch_prefix": ?"carried\/"/);
    assert.match(JSON.stringify(await ask("kuvo/settings/permissions")), /askFirst/);
  });

  await t.test("a message still waiting for another computer's agent", async () => {
    const waiting = path.join(here.home, "run/outbox/sending");
    const kept = fs.existsSync(waiting) ? fs.readdirSync(waiting).map(name => fs.readFileSync(path.join(waiting, name), "utf8")) : [];
    assert.match(kept.join(), /Is the build green\?/, JSON.stringify((await ask("kuvo/box/rehome")).dropped));
  });

  await t.test("the next start only opens it", async () => {
    assert.deepEqual(here.open(), { verdict: "ours" });
    assert.equal((await here.answers()).pid, listener.pid);
  });
});
