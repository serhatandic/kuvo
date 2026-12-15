// Kuvo's own skills reach each native agent through its real configuration
// boundary. The vendor CLIs/SDK are stand-ins; routes and holders run for real.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, write } from "./adapter.mjs";
import { result, scriptedClaude, streams } from "./claude.mjs";
import { scriptedCursor } from "./cursor.mjs";
import { providers, scriptedAcp } from "./acp.mjs";

const headers = { "x-kuvo-from": "app" };
const words = (name, version) => `---\nname: ${name}\ndescription: Test skill\n---\n${version}\n`;
function skill(root, name, version) {
  write(path.join(root, name, "SKILL.md"), words(name, version));
  write(path.join(root, name, "scripts", "helper.txt"), `helper: ${version}`);
}
function setup(harness) {
  const root = path.join(harness.home, "config", "opencode", "skills");
  skill(root, "enabled-proof", "one");
  skill(root, "disabled-proof", "two");
  skill(path.join(harness.env.HOME, ".claude", "skills"), "outside-proof", "untouched");
  return root;
}
async function toggle(harness, name, on) {
  const answer = await request(harness.listener, "POST", `kuvo/marketplace/skills/${name}/enabled`, { on }, headers);
  assert.equal(answer.status, 200, answer.text);
}
function delivered(folder, enabled, disabled, version) {
  assert.ok(folder, "The native agent received no skills folder.");
  assert.equal(fs.readFileSync(path.join(folder, enabled, "SKILL.md"), "utf8"), words(enabled, version));
  assert.equal(fs.readFileSync(path.join(folder, enabled, "scripts", "helper.txt"), "utf8"), `helper: ${version}`);
  assert.equal(fs.existsSync(path.join(folder, disabled)), false);
  assert.equal(fs.existsSync(path.join(folder, "outside-proof")), false);
}
function plugin(start, name) {
  const flag = start?.argv?.indexOf("--plugin-dir") ?? -1;
  assert.ok(flag >= 0, JSON.stringify(start));
  const root = start.argv[flag + 1];
  assert.equal(JSON.parse(fs.readFileSync(path.join(root, ".claude-plugin", "plugin.json"), "utf8")).name, name);
  return path.join(root, "skills");
}
async function turns(harness, id, read, root, onProfile = false) {
  if (onProfile) skill(root, "edited-proof", "before");
  await harness.start();
  await toggle(harness, "disabled-proof", false);
  await harness.prompt(id, "First");
  await harness.idles(id);
  const first = read();
  delivered(first.folder, "enabled-proof", "disabled-proof", "one");
  const edit = "A local edit of the generated copy.";
  if (onProfile) {
    const file = path.join(first.folder, "edited-proof", "SKILL.md");
    assert.equal(fs.readFileSync(file, "utf8"), words("edited-proof", "before"));
    write(file, edit);
    await toggle(harness, "edited-proof", false);
  }
  // The global switch changes the next launch, not the folder referenced by
  // an already started plugin. Antigravity has a native shared profile.
  await toggle(harness, "enabled-proof", false);
  await toggle(harness, "disabled-proof", true);
  skill(root, "disabled-proof", "edited");
  await harness.prompt(id, "Second");
  await harness.idles(id, 2);
  const next = read();
  delivered(next.folder, "disabled-proof", "enabled-proof", "edited");
  if (onProfile) assert.equal(fs.readFileSync(path.join(next.folder, "edited-proof", "SKILL.md"), "utf8"), edit);
  assert.notEqual(first.started, next.started);
  if (!onProfile) delivered(first.folder, "enabled-proof", "disabled-proof", "one");
  assert.equal(fs.readFileSync(path.join(harness.env.HOME, ".claude", "skills", "outside-proof", "SKILL.md"), "utf8"), words("outside-proof", "untouched"));
}

test("Claude Code receives enabled Kuvo skills as a plugin; the switch updates the next turn", { timeout: 90000 }, async () => {
  const h = await scriptedClaude();
  const id = "ses_kuvoSkillClaude";
  try {
    const root = setup(h);
    h.seed(id, { model: "default" });
    for (const text of ["First", "Second"]) h.script(text, [...streams("$UUID", [{ type: "text", text: "Done." }]), result(["$UUID"])]);
    await turns(h, id, () => {
      const heard = h.heard();
      const user = heard.filter(row => row.type === "user").at(-1);
      const start = heard.find(row => row.argv && row.pid === user?.pid);
      return { folder: plugin(start, "kuvo"), started: start.pid };
    }, root);
  } finally { await h.close(); }
});

test("Cursor receives enabled Kuvo skills in its extra workspace; the switch updates the next turn", { timeout: 90000 }, async () => {
  const h = await scriptedCursor();
  const id = "ses_kuvoSkillCursor";
  try {
    const root = setup(h);
    h.seed(id, { model: "composer-2" });
    for (const text of ["First", "Second"]) h.script(text, { steps: [{ type: "text-delta", text: "Done." }] });
    await turns(h, id, () => {
      const starts = h.heard().filter(row => row.op === "create" || row.op === "resume");
      const extra = starts.at(-1)?.dirs?.[0];
      assert.ok(extra, JSON.stringify(starts));
      return { folder: path.join(extra, ".cursor", "skills"), started: starts.length };
    }, root);
  } finally { await h.close(); }
});

test("Grok receives enabled Kuvo skills as a plugin; the switch updates the next turn", { timeout: 90000 }, async () => {
  const h = await scriptedAcp({ names: ["grok"], agy: false });
  const id = "ses_kuvoSkillGrok";
  try {
    const root = setup(h);
    h.seed(id, providers.grok);
    for (const text of ["First", "Second"]) h.script(text, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } } }]);
    await turns(h, id, () => {
      const start = h.started("grok").at(-1);
      return { folder: plugin(start, "kuvo-code"), started: start.pid };
    }, root);
  } finally { await h.close(); }
});

test("Antigravity receives only enabled Kuvo skills in its managed profile and leaves its own skills alone", { timeout: 90000 }, async () => {
  const h = await scriptedAcp({ names: ["agy"], grok: false });
  const id = "ses_kuvoSkillAgy";
  try {
    const root = setup(h);
    // An earlier release's copy record. It lists folders it copied and ones it found and left, so
    // neither is claimed, also with the same files as the source.
    const oldProfile = path.join(h.home, "agents", "antigravity", "profile", "config", "skills");
    const listed = path.join(h.env.HOME, ".claude", "skills", "synced");
    skill(listed, "listed-proof", "same");
    skill(oldProfile, "listed-proof", "same");
    write(path.join(oldProfile, "listed-proof", ".env"), "KEY=made-up");
    skill(oldProfile, "native-proof", "mine");
    const record = JSON.stringify({
      "listed-proof": path.join(listed, "listed-proof") + "\0" + "2:72:1",
      "native-proof": path.join(root, "disabled-proof") + "\0" + "2:90:1",
    });
    write(path.join(oldProfile, ".kuvo-code"), record);
    h.seed(id, providers.agy);
    for (const text of ["First", "Second"]) h.script(text, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Done." } } }]);
    let own;
    await turns(h, id, () => {
      const start = h.started("agy").at(-1);
      const folder = path.join(start.env.GEMINI_HOME, "config", "skills");
      if (!own) own = path.join(folder, "native-proof");
      assert.equal(fs.readFileSync(path.join(own, "SKILL.md"), "utf8"), words("native-proof", "mine"));
      const same = path.join(folder, "listed-proof");
      assert.equal(fs.readFileSync(path.join(same, "SKILL.md"), "utf8"), words("listed-proof", "same"));
      assert.deepEqual(fs.readdirSync(same).sort(), [".env", "SKILL.md", "scripts"]);
      assert.equal(fs.readFileSync(path.join(folder, ".kuvo-code"), "utf8"), record);
      return { folder, started: start.pid };
    }, root, true);
    // A conversation with its own restrictive rules (such as the skill
    // editor's drafting turn) must not empty the shared account profile.
    const restricted = "ses_kuvoSkillRestrictedAgy";
    h.seed(restricted, providers.agy, {permissions:[{action:"*",resource:"*",effect:"deny"}]});
    h.script("Restricted turn", [{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Done."}}}]);
    await h.prompt(restricted,"Restricted turn");
    await h.idles(restricted);
    delivered(path.dirname(own),"disabled-proof","enabled-proof","edited");
    // It's told it has them, with its first message (their names are in its own list).
    const first = h.sent("session/prompt").find((message) => message.params.prompt[0].text.endsWith("First"));
    assert.match(first.params.prompt[0].text, /The user added skills in Kuvo Code for work like this/);
  } finally { await h.close(); }
});

test("A cached Claude plugin never follows a linked folder or completion file", { skip: process.platform === "win32" && "Creating links can require Windows developer mode.", timeout: 90000 }, async () => {
  const h = await scriptedClaude();
  const id = "ses_kuvoSkillCacheLinks";
  try {
    setup(h);
    h.seed(id, { model: "default" });
    for (const text of ["First", "Second", "Third"]) h.script(text, [...streams("$UUID", [{ type: "text", text: "Done." }]), result(["$UUID"])]);
    await h.start();
    await h.prompt(id, "First");
    await h.idles(id);
    const heard = h.heard();
    const user = heard.filter(row => row.type === "user").at(-1);
    const start = heard.find(row => row.argv && row.pid === user?.pid);
    const root = path.dirname(plugin(start, "kuvo"));
    const outside = path.join(h.env.HOME, ".claude", "skills", "outside-proof");
    const outsideMarker = path.join(outside, ".complete");
    fs.writeFileSync(outsideMarker, "");
    fs.utimesSync(outsideMarker, new Date(1000), new Date(1000));
    const before = fs.statSync(outsideMarker).mtimeMs;
    const saved = root + "-saved";
    fs.renameSync(root, saved);
    fs.symlinkSync(outside, root, "dir");
    await h.prompt(id, "Second");
    const second = await h.idles(id, 2);
    assert.equal(second.filter(row => row.type === "idle").at(-1).outcome, "failed");
    assert.equal(fs.statSync(outsideMarker).mtimeMs, before);
    fs.unlinkSync(root);
    fs.renameSync(saved, root);
    fs.unlinkSync(path.join(root, ".complete"));
    fs.symlinkSync(outsideMarker, path.join(root, ".complete"), "file");
    await h.prompt(id, "Third");
    const third = await h.idles(id, 3);
    assert.equal(third.filter(row => row.type === "idle").at(-1).outcome, "failed");
    assert.equal(fs.statSync(outsideMarker).mtimeMs, before);
    assert.equal(fs.readFileSync(path.join(outside, "SKILL.md"), "utf8"), words("outside-proof", "untouched"));
  } finally { await h.close(); }
});
