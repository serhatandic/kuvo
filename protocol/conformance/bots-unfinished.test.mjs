// A bot whose making never finished (#5227): a folder in `bots/` with no description (`bot.json`),
// as one an earlier Kuvo left on a computer of the user's (its memory, conversation, folder and time
// zone, empty wake-ups and workspace, no `bot.json` and no `job.json`). `kuvo/bots` lists it as
// unfinished, and Delete takes it whole: its folder to Kuvo's trash, its conversation, and its place
// in the list. And a making a stopped box cut short is cleared as the next one starts, a bot made
// whole kept. Stand-in: Codex.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { provider, scriptedCodex } from "./codex.mjs";

const headers = { "x-kuvo-from": "app" };

/** A conversation of the coding agents' in `directory`, titled `title`, as a bot's is kept. */
function conversation(home, id, directory, title, bot) {
  write(path.join(home, "agents/sessions", id, "session.json"), JSON.stringify({
    id, title, projectID: "fixture", agent: "build", location: { directory }, model: { providerID: provider, id: "gpt-test" },
    metadata: { kuvo: { bot } }, time: { created: 1, updated: 2 }, cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
  }));
}

/** The layout found on the user's computer: everything a making writes before its description. */
function unfinished(home, id, session, name) {
  const folder = path.join(home, "bots", id);
  fs.mkdirSync(path.join(folder, "wakes"), { recursive: true });
  fs.mkdirSync(path.join(folder, "workspace"), { recursive: true });
  write(path.join(folder, "MEMORY.md"), `# ${name}'s memory\n\nWhat I keep between conversations.\n`);
  write(path.join(folder, "directory"), path.join(folder, "workspace"));
  write(path.join(folder, "session"), session);
  write(path.join(folder, "timezone"), "Europe/Istanbul");
  write(path.join(folder, "zoneinfo"), "TZif2");
  conversation(home, session, path.join(folder, "workspace"), name, id);
  return folder;
}

async function withBox(prepare, check) {
  const codex = await scriptedCodex();
  try {
    prepare(codex.home);
    await codex.start();
    await check(codex.home, (method, route, body) => request(codex.listener, method, route, body, headers, 30000));
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
  }
}

test("startup retires only the exact backup test folder and keeps other unfinished bots", async t => {
  const { computer } = await bench(t);
  const box = await computer("Restore");
  const bots = path.join(box.home, "bots");
  const folder = path.join(bots, "bot_fixture");
  const note = path.join(folder, "notes.md");
  const marker = "Notes kept by the bot.";
  const other = path.join(bots, "bot_other", "notes.md");
  write(other, marker);
  write(note, marker);
  async function listed() {
    const proc = box.start();
    try {
      const ask = box.connect(await proc.ready());
      const result = await ask("GET", "kuvo/bots", undefined, headers);
      assert.equal(result.status, 200, result.text);
      return result.json.bots.map(b => b.id).sort();
    } finally {
      await proc.stop();
    }
  }
  const both = ["bot_fixture", "bot_other"];
  write(path.join(folder, "session"), "ses_real");
  assert.deepEqual(await listed(), both);
  assert.equal(fs.readFileSync(path.join(folder, "session"), "utf8"), "ses_real");
  fs.unlinkSync(path.join(folder, "session"));
  write(note, marker + "\n");
  assert.deepEqual(await listed(), both);
  assert.equal(fs.readFileSync(note, "utf8"), marker + "\n");
  if (process.platform !== "win32") {
    fs.unlinkSync(note);
    fs.symlinkSync(other, note);
    assert.deepEqual(await listed(), both);
    fs.unlinkSync(note);
    fs.rmdirSync(folder);
    fs.symlinkSync(path.dirname(other), folder);
    await listed();
    assert.ok(fs.lstatSync(folder).isSymbolicLink());
    fs.unlinkSync(folder);
  }
  write(note, marker);
  assert.deepEqual(await listed(), ["bot_other"]);
  assert.ok(!fs.existsSync(folder));
  assert.deepEqual(await listed(), ["bot_other"]);
  assert.equal(fs.readFileSync(path.join(box.home, "trash/backup-test/bot_fixture/notes.md"), "utf8"), marker);
  assert.equal(fs.readFileSync(other, "utf8"), marker);
});

test("a bot folder its making left without a description is listed as unfinished, and Delete takes it whole", { timeout: 60000 }, () => {
  const [id, session] = ["bot_1gsvs4vlas", "ses_15a1becbc001YqNDhk8yGy5IYu"];
  return withBox((home) => unfinished(home, id, session, "testbot"), async (home, ask) => {
    const listed = await ask("GET", "kuvo/bots");
    assert.equal(listed.status, 200, listed.text);
    const bot = listed.json.bots.find((each) => each.id === id);
    assert.ok(bot, `It isn't listed: ${listed.text}`);
    assert.deepEqual([bot.name, bot.session, bot.unfinished], ["testbot", session, true]);
    assert.ok(bot.deletes.length > 0, "Its Delete says what it takes.");
    // (Listing it writes nothing in its folder: no description, no job.)
    assert.ok(!fs.existsSync(path.join(home, "bots", id, "bot.json")) && !fs.existsSync(path.join(home, "bots", id, "job.json")));
    assert.equal((await ask("GET", `kuvo/agents/api/session/${session}`)).status, 200);

    const deleted = await ask("DELETE", `kuvo/bots/${id}`, undefined, headers);
    assert.equal(deleted.status, 200, deleted.text);
    assert.ok(!fs.existsSync(path.join(home, "bots", id)), "Its folder stayed.");
    const trashed = fs.readdirSync(path.join(home, "trash")).some((when) => fs.existsSync(path.join(home, "trash", when, id, "MEMORY.md")));
    assert.ok(trashed, "Its folder isn't in Kuvo's trash.");
    await until(async () => (await ask("GET", `kuvo/agents/api/session/${session}`)).status === 404, "Its conversation stayed.");
    const after = await ask("GET", "kuvo/bots");
    assert.ok(!after.json.bots.some((each) => each.id === id), after.text);
    await until(async () => {
      const list = (await ask("GET", "kuvo/sessions/list")).text;
      return !list.includes(session);
    }, "Its conversation stayed on the list.");
  });
});

test("a making a stopped box cut short is cleared as the next one starts; a bot made whole keeps everything", { timeout: 60000 }, () => {
  const cut = ["bot_cutshort1", "ses_cutshort1"];
  const whole = ["bot_madewhole1", "ses_madewhole1"];
  return withBox((home) => {
    // Cut short after its conversation was made, by a box that's gone.
    const folder = unfinished(home, cut[0], cut[1], "Half");
    write(path.join(folder, ".making"), JSON.stringify({ by: "a box that stopped", session: cut[1] }));
    // Whole, its marker left behind as its box stopped right after.
    const made = path.join(home, "bots", whole[0]);
    fs.mkdirSync(path.join(made, "workspace"), { recursive: true });
    write(path.join(made, "session"), whole[1]);
    write(path.join(made, "bot.json"), JSON.stringify({ kuvo: 1, id: whole[0], name: "Whole", look: { color: "sky", shape: "gem", face: "happy" }, job: "", created: "2026-11-30T09:00:00Z" }));
    write(path.join(made, ".making"), JSON.stringify({ by: "a box that stopped", session: whole[1] }));
    conversation(home, whole[1], path.join(made, "workspace"), "Whole", whole[0]);
  }, async (home, ask) => {
    await until(() => !fs.existsSync(path.join(home, "bots", cut[0])), "What the cut-short making left stayed.");
    await until(async () => (await ask("GET", `kuvo/agents/api/session/${cut[1]}`)).status === 404, "Its conversation stayed.");
    await until(() => !fs.existsSync(path.join(home, "bots", whole[0], ".making")), "The whole one's marker stayed.");
    assert.equal(readJSON(path.join(home, "bots", whole[0], "bot.json")).name, "Whole");
    assert.equal((await ask("GET", `kuvo/agents/api/session/${whole[1]}`)).status, 200);
    const listed = (await ask("GET", "kuvo/bots")).json.bots;
    assert.deepEqual(listed.map((bot) => [bot.id, bot.unfinished ?? false]), [[whole[0], false]]);
  });
});

test("your other computer lists it as unfinished too, and its Delete there takes it whole here", { timeout: 300000 }, async (t) => {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  // On Lab, as on the user's computer: everything but its description.
  const [id, session] = ["bot_halfmade1", "ses_halfmade1"];
  const folder = path.join(lab.home, "bots", id);
  fs.mkdirSync(path.join(folder, "wakes"), { recursive: true });
  fs.mkdirSync(path.join(folder, "workspace"), { recursive: true });
  write(path.join(folder, "MEMORY.md"), "# testbot's memory\n");
  write(path.join(folder, "session"), session);
  lab.agents.seed(session, { title: "testbot", directory: path.join(folder, "workspace") });
  lab.connect(await lab.start().ready());

  // (As the app asks: what only reaches the box's port can't hold an edit as you.)
  const app = (method, route, body) => main(method, route, body, { "x-kuvo-from": "app" });
  let seen = [];
  await until(async () => (seen = (await app("GET", "kuvo/bots")).json?.elsewhere ?? []).some((each) => each.id === id),
    () => `Studio never listed it: ${JSON.stringify(seen)}`, 90000, 500);
  const there = seen.find((each) => each.id === id);
  assert.deepEqual([there.name, there.computer, there.unfinished], ["testbot", "Lab", true]);

  const deleting = await app("DELETE", `kuvo/bots/${id}`);
  assert.equal(deleting.status, 202, deleting.text);
  await until(() => !fs.existsSync(folder), "Lab kept its folder.", 90000, 500);
  await until(async () => {
    const now = (await app("GET", "kuvo/bots")).json;
    return !(now.elsewhere ?? []).some((each) => each.id === id) && !(now.held ?? []).length && !(now.refused ?? []).length && now;
  }, async () => `Studio still lists it: ${(await app("GET", "kuvo/bots")).text}`, 90000, 500);
});
