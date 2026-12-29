// Real Rust routes, real bot/skill/wake/settings/vault/notice stores; coding agent is the scripted fixture.
// All source data is invented and copied into a private account folder.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { bench } from "./bench.mjs";
import { request, until, write } from "./adapter.mjs";
import { makeZip } from "./stand-ins/browser-source-stand-in.mjs";
import { setWakes, wakesOf } from "./wakes.mjs";
import { saveSettings, settingsOf } from "./settings-store.mjs";

const fixtures = fileURLToPath(new URL("./fixtures/bot-import/", import.meta.url));
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);
const secret = "fixture-only-secret-92";
function options(preview, decision = "import") {
  return { token: preview.token, bots: preview.bots.map(bot => ({ key: bot.key, decision })) };
}
// Wait deterministically for the background run to reach state === "done".
async function waitRun(ask, initial) {
  let run = initial?.run ?? initial;
  for (let i = 0; i < 400; i++) {
    if (run && run.state === "done") return run;
    await new Promise(r => setTimeout(r, 25));
    const got = await ask("GET", "run");
    run = got.run;
  }
  throw new Error("Import run did not finish: " + JSON.stringify(run));
}
async function applyAndWait(ask, body) {
  const started = await ask("POST", "apply", body);
  assert.ok(started.run, JSON.stringify(started));
  return waitRun(ask, started);
}
// The bot's conversations (its work, as its page lists it), by title.
async function chats(call, bot) {
  const work = await call("GET", "kuvo/work?bot=" + bot);
  assert.equal(work.status, 200, work.text);
  return work.json.sessions.filter(row => row.title === "Watering plan").map(row => row.session);
}
async function lab(t) {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Import");
  write(path.join(lab.home, "bin", "bot-words.json"), fs.readFileSync(words));
  write(path.join(lab.home, "box", "opencode.json"), "{}\n");
  const account = path.join(path.dirname(lab.home), "account");
  let proc = lab.start();
  let ready = await proc.ready();
  const raw = (method, route, body, headers = { "x-kuvo-from": "app" }) => request(ready, method, "kuvo/bot-import/" + route, body, headers);
  const ask = async (method, route, body) => {
    const got = await raw(method, route, body);
    assert.equal(got.status, 200, got.text);
    return got.json;
  };
  const stop = async () => { await proc.stop(); };
  const start = async () => {
    proc = lab.start();
    ready = await proc.ready();
  };
  const restart = async () => {
    await stop();
    await start();
  };
  return {
    ...lab,
    account,
    ask,
    raw,
    restart,
    stop,
    start,
    call: (method, route, body) => request(ready, method, route, body, { "x-kuvo-from": "app" }),
    config: (method, body) => request(ready, method, "kuvo/config", body, { "x-kuvo-from": "app" }),
  };
}
function noSecret(dir) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, ent.name);
    if (ent.isDirectory()) noSecret(p);
    // (A file the running box let go of meanwhile, a database's journal, was never kept.)
    else if (ent.isFile() && fs.existsSync(p)) {
      let bytes;
      try { bytes = fs.readFileSync(p); } catch (e) { if (e.code === "ENOENT") continue; throw e; }
      assert.ok(!bytes.includes(secret), `Secret reached ${p}`);
    }
  }
}
const sources = [
  ["hermes", "hermes", ".hermes"], ["open-claw", "openclaw", ".openclaw"],
  ["open-maus-bot", "openmausbot", ".openmausbot"],
  ["open-bot", "openbot-transfer.zip", "transfer.zip"], ["grok-bot", "grok-bot.zip", "grok.zip"],
];
for (const [source, fixture, file] of sources) {
  test(`Import ${source}: preview with face, background run, persona, memory, skills, wake-ups, off integrations and no credentials`, { timeout: 90000 }, async t => {
    const { home, account, ask, call } = await lab(t);
    const selected = path.join(account, file);
    fs.cpSync(path.join(fixtures, fixture), selected, { recursive: true });
    if (source === "hermes") write(path.join(selected, ".env"), `GARDEN_TOKEN=${secret}\n`);
    const discovered = await ask("GET", "sources");
    if (file.startsWith(".")) assert.ok(discovered.sources.some(row => row.source === source && row.path === selected));
    else assert.equal(discovered.sources.length, 0);
    const before = await ask("POST", "preview", { source, ...(file.startsWith(".") ? {} : { path: selected }) });
    assert.equal(before.bots.length, 1);
    const previewLook = before.bots[0].look;
    assert.ok(previewLook?.color && previewLook?.shape && previewLook?.face, JSON.stringify(previewLook));
    const items = before.bots[0].items;
    const withChats = source === "open-bot";
    for (const kind of ["persona", "memory", "skill", "wake", "integration", "secret", withChats ? "chat" : "history"]) {
      assert.ok(items.some(i => i.kind === kind), JSON.stringify(items));
    }
    assert.ok(items.every(i => i.reason.length && ["ready", "skipped"].includes(i.state)));
    assert.equal(before.bots[0].state, "new");
    assert.equal(before.bots[0].selected, true);
    assert.equal(before.groups.length, 1);
    assert.equal(before.groups[0].title, `${before.sourceName} · 1 bot`);
    assert.equal(before.groups[0].history, withChats ? "Past chats come over as conversations."
      : `Past chats stay in ${before.sourceName}. Its memories keep what it learned.`);
    if (withChats) {
      assert.deepEqual(items.filter(i => i.kind === "chat").map(i => [i.name, i.state]),
        [["Watering plan", "ready"], ["Shed keys", "skipped"]]);
      assert.ok(before.bots[0].chips.includes("1 chat"), JSON.stringify(before.bots[0].chips));
    } else {
      assert.equal(items.find(i => i.kind === "history").state, "skipped");
    }
    if (source !== "open-maus-bot") assert.equal(items.find(i => i.kind === "channel").reason, "Channels don’t come over yet.");
    assert.ok(!JSON.stringify(before).includes(secret));
    assert.equal(items.find(i => i.kind === "integration").state, "ready");
    // Wake-ups and skills with scripts come over by default.
    assert.equal(items.find(i => i.kind === "wake").state, "ready");
    if (source === "hermes") assert.equal(items.find(i => i.name === "scripted").state, "ready");
    const done = await applyAndWait(ask, options(before));
    assert.equal(done.oneBot, true);
    assert.equal(done.bots[0].state, "imported", JSON.stringify(done));
    assert.deepEqual(done.bots[0].look, previewLook, "run keeps the previewed face");
    assert.ok(done.bots[0].session, "finished bot includes its chat session id");
    const listed = await call("GET", "kuvo/bots");
    assert.equal(listed.status, 200, listed.text);
    const createdBot = listed.json.bots.find(b => b.id === done.bots[0].botId);
    assert.deepEqual(createdBot.look, previewLook, "sidebar bot has the exact face picked at preview");
    const folder = path.join(home, "bots", done.bots[0].botId);
    assert.match(fs.readFileSync(path.join(folder, "job.json"), "utf8"), /Review garden notes/);
    assert.doesNotMatch(fs.readFileSync(path.join(folder, "job.json"), "utf8"), /skill/i, "the job says nothing of skills");
    assert.match(fs.readFileSync(path.join(folder, "MEMORY.md"), "utf8"), /memory\/kuvo-import.md/);
    const memory = fs.readFileSync(path.join(folder, "memory", "kuvo-import.md"), "utf8");
    assert.match(memory, /watered on Tuesdays/);
    if (source === "hermes") {
      assert.match(memory, /Prefers short summaries/);
      assert.equal(fs.readFileSync(path.join(folder, "skills", "garden-script", "scripts", "report.sh"), "utf8"), fs.readFileSync(path.join(selected, "skills", "scripted", "scripts", "report.sh"), "utf8"));
    }
    if (source === "open-claw" || source === "open-maus-bot") assert.match(memory, /2026-11-17.md/);
    assert.match(fs.readFileSync(path.join(folder, "skills", "garden-notes", "SKILL.md"), "utf8"), /Sort notes by plant/);
    // (Its new folder brings them, and they're taken in as the bot is looked at.)
    const [wake, ...more] = await until(() => { const { wakes } = wakesOf(home, done.bots[0].botId); return wakes.length && wakes; }, "It has no wake-up.");
    assert.equal(more.length, 0);
    assert.match(wake.name, /-1h$/);
    assert.match(wake.note, /Review garden notes each hour/);
    const config = settingsOf(home);
    const servers = Object.values(config.mcp.servers);
    assert.equal(servers.length, 1);
    assert.equal(servers[0].disabled, true);
    assert.deepEqual(servers[0].command, ["notes-mcp"]);
    if (withChats) {
      const [made] = await chats(call, done.bots[0].botId);
      assert.ok(made, "The chat never became a conversation.");
      const page = await call("GET", "kuvo/agents/api/session/" + made + "/message");
      assert.equal(page.status, 200, page.text);
      assert.match(page.text, /When should I water the tomatoes\?/);
      assert.match(page.text, /Tuesdays, early in the morning/);
      assert.ok(!page.text.includes("fixture-only-token"));
    }
    noSecret(home);
    // Done clears the run and returns to Choose.
    assert.deepEqual(await ask("POST", "run/done", {}), { ok: true });
    assert.equal((await ask("GET", "run")).run, null);

    const renamed = file.endsWith(".zip") ? path.join(account, "second-export.zip") : selected;
    if (renamed !== selected) fs.copyFileSync(selected, renamed);
    const again = await ask("POST", "preview", { source, path: renamed });
    assert.equal(again.bots[0].existingBot, done.bots[0].botId);
    assert.deepEqual(again.bots[0].look, previewLook, "re-preview keeps the bot's own face");
    // Brought over already with nothing new: up to date, not picked, no chips, folded, nothingNew.
    assert.deepEqual([again.bots[0].state, again.bots[0].selected, again.bots[0].chips],
      ["upToDate", false, []], JSON.stringify(again.bots[0]));
    assert.deepEqual([again.bots[0].badge, again.bots[0].status], ["Already in Kuvo", "Up to date"]);
    assert.equal(again.upToDate.count, 1);
    assert.equal(again.upToDate.label, "1 bot already in Kuvo");
    assert.match(again.nothingNew, /Nothing new to bring over/);
    const updated = await applyAndWait(ask, options(again, "update"));
    assert.equal(updated.bots[0].state, "updated", JSON.stringify(updated));
    assert.equal(updated.bots[0].botId, done.bots[0].botId);
    assert.equal(fs.readdirSync(path.join(home, "bots")).filter(n => n.startsWith("bot_")).length, 1);
    // An update replaces its own wake-up rather than adding a second; chats aren't brought twice.
    assert.equal(wakesOf(home, done.bots[0].botId).wakes.length, 1);
    if (source === "hermes") assert.ok(fs.existsSync(path.join(folder, "skills", "garden-script")));
    if (withChats) assert.equal((await chats(call, done.bots[0].botId)).length, 1);
  });
}

test("The Grok Bot export skill's example ZIP brings every routine over as the right wake-up", { timeout: 90000 }, async t => {
  const skill = fs.readFileSync(new URL("../../catalog/skills/kuvo-export/SKILL.md", import.meta.url), "utf8");
  const example = skill.match(/^```json\r?\n([\s\S]*?)^```/m)?.[1];
  assert.ok(example, "Show a complete kuvo-import.json in the export skill.");
  const [bot] = JSON.parse(example).agents;
  const { home, account, ask } = await lab(t);
  const zip = path.join(account, "kuvo-bots-2026-12-28.zip");
  write(zip, makeZip([{ name: "kuvo-import.json", data: example }]));
  const preview = await ask("POST", "preview", { source: "file", path: zip });
  const done = await applyAndWait(ask, options(preview));
  assert.equal(done.bots[0].state, "imported", JSON.stringify(done));
  const wakes = await until(() => {
    const { wakes } = wakesOf(home, done.bots[0].botId);
    return wakes.length && wakes;
  }, "The example bot has no wake-ups.");
  assert.equal(wakes.length, bot.routines.length);
  const byName = Object.fromEntries(bot.routines.map(({ name, instruction }) => {
    const wake = wakes.find(w => w.note === instruction);
    assert.ok(wake, name);
    return [name, wake];
  }));
  assert.equal(byName.Weekdays?.repeat, "weekdays@0900", "The weekday round should arrive at 9.");
  // The test computer uses UTC. Day intervals keep the clock time of their first wake-up.
  const time = new Date(byName.Days.due * 1000).toISOString().slice(11, 16).replace(":", "");
  assert.deepEqual(Object.fromEntries(Object.entries(byName).map(([name, w]) => [name, w.repeat])), {
    Minutes: "15m", Hours: "2h", Days: "3d@" + time,
    Daily: "1d@0700", Weekdays: "weekdays@0900", Weekly: "1w@Wed1605",
    "Cron minutes": "20m", "Cron hours": "6h", "Cron daily": "1d@1000",
    "Cron weekdays": "weekdays@0800", "Cron weekly": "1w@Sun1445",
  });
  // Cron steps start on a clock boundary, unlike free-running intervals.
  assert.equal(byName["Cron minutes"].due % (20 * 60), 0);
  assert.equal(byName["Cron hours"].due % (6 * 3600), 0);
  const items = preview.bots[0].items;
  assert.deepEqual(items.filter(i => i.kind === "channel" && i.state === "skipped").map(i => i.name),
    bot.channels.map(c => c.name));
  assert.deepEqual(items.filter(i => i.kind === "secret").map(i => i.name), bot.secretNames);
  const servers = Object.values(settingsOf(home).mcp.servers);
  assert.equal(servers.length, bot.mcpServers.length);
  assert.ok(servers.every(s => s.disabled));
  assert.deepEqual(servers.find(s => s.type === "local").command, [bot.mcpServers[0].command]);
  assert.equal(servers.find(s => s.type === "remote").url, bot.mcpServers[1].url);
});

function exportBots(account, agents, openBot = false, settings = {}) {
  const name = openBot ? "openbot-transfer.json" : "kuvo-import.json";
  const format = openBot ? "openbot-instance-transfer" : "kuvo-bot-import";
  const file = path.join(account, "bots.zip");
  write(file, makeZip([{ name, data: JSON.stringify({ format, version: 1, sourceId: "test", agents, settings }) }]));
  return { source: "file", path: file };
}

for (const source of ["Grok Bot", "OpenBot"]) {
  test("Imported memories from " + source + " share a title and keep complete entries on update", async t => {
    const { account, ask, home, call } = await lab(t);
    const preview = memories => ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden", memories }], source === "OpenBot"));
    const original = ["Uses Claude Code", "Water early\nBefore breakfast", "Notes\n\n## Seeds\n\n- Peas"];
    const made = await applyAndWait(ask, options(await preview(original)));
    const id = made.bots[0].botId;
    const folder = path.join(home, "bots", id);
    const file = path.join(folder, "memory/kuvo-import.md");
    const heading = "Brought over from " + source;
    const expected = "## " + heading + "\n\n- Uses Claude Code\n- Water early\n  Before breakfast\n- Notes\n\n  ## Seeds\n\n  - Peas\n";
    assert.equal(fs.readFileSync(file, "utf8"), expected);
    const page = await call("GET", "kuvo/bots/" + id + "/memory");
    assert.equal(page.json.notes.find(n => n.file === "memory/kuvo-import.md").title, heading);
    const main = fs.readFileSync(path.join(folder, "MEMORY.md"), "utf8");
    assert.doesNotMatch(main, /Nothing yet\./);
    assert.match(main, /memory\/kuvo-import.md/);
    assert.equal((await preview(original)).bots[0].state, "upToDate");
    const mine = "\n## My notes\n\n- Water the roses\n";
    fs.appendFileSync(file, mine);
    const more = [...original, "Uses Claude", "Water early", "Notes", "Peas"];
    const change = await preview(more);
    assert.deepEqual(change.bots[0].chips, ["+4 memories"]);
    assert.equal((await applyAndWait(ask, options(change, "update"))).bots[0].state, "updated");
    assert.equal(fs.readFileSync(file, "utf8"), expected + "- Uses Claude\n- Water early\n- Notes\n- Peas\n" + mine);
    assert.equal((await preview(more)).bots[0].state, "upToDate");
    const edited = fs.readFileSync(file, "utf8").replace("\n\n- Uses", "\n\n\n- Uses")
      .replace("\n- Water early\n  Before", "\n\nKeep the hose here.\n\n- Water early\n  Before");
    write(file, edited);
    assert.equal((await preview(more)).bots[0].state, "upToDate");
    const again = await preview([...more, "Feed peas"]);
    assert.deepEqual(again.bots[0].chips, ["+1 memory"]);
    await applyAndWait(ask, options(again, "update"));
    assert.equal(fs.readFileSync(file, "utf8"), edited.replace(mine, "- Feed peas\n" + mine));
  });
}

test("Imported memories written by older versions count once alongside personal notes", async t => {
  const { account, ask, home } = await lab(t);
  const preview = memories => ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden", memories }]));
  const original = ["Uses Claude Code", "Water early\nBefore breakfast", "Notes\n\n## Seeds\n\n- Peas"];
  const made = await applyAndWait(ask, options(await preview(original)));
  const folder = path.join(home, "bots", made.bots[0].botId);
  const file = path.join(folder, "memory/kuvo-import.md");
  const mine = "## My notes\n\nKeep this edit.\n";
  const legacy = original.map(text => "## Memory\n\n" + text + "\n\n").join("") + mine;
  const header = "\uFEFF---\ndescription: Keep this summary\n---\n\n";
  write(file, header + legacy);
  assert.equal((await preview(original)).bots[0].state, "upToDate");
  assert.equal(fs.readFileSync(file, "utf8"), header + legacy, "preview never rewrites old notes");
  const more = [original[0], original[2], "Uses Claude", "Water early", "Notes"];
  const change = await preview(more);
  assert.deepEqual(change.bots[0].chips, ["+3 memories"]);
  fs.appendFileSync(file, "\nWritten after preview.\n");
  assert.equal((await applyAndWait(ask, options(change, "update"))).bots[0].state, "updated");
  const after = fs.readFileSync(file, "utf8");
  assert.ok(after.startsWith(header + "## Brought over from Grok Bot\n"));
  assert.ok(after.includes(mine + "\nWritten after preview.\n") && after.includes("Before breakfast"), after);
  assert.equal(after.match(/Uses Claude Code/g)?.length, 1);
  assert.equal(after.match(/## Seeds/g)?.length, 1);
  assert.equal((await preview(more)).bots[0].state, "upToDate");
  assert.equal((await preview(original)).bots[0].state, "upToDate");
});

test("Imported memories keep named files separate and an unrelated update leaves the notes alone", async t => {
  const { account, ask, home } = await lab(t);
  const preview = (title, memories) => {
    const file = path.join(account, "garden.zip");
    write(file, makeZip([
      { name: "kuvo-import.json", data: JSON.stringify({ format: "kuvo-bot-import", version: 1, sourceId: "test",
        agents: [{ key: "one", name: "Garden", title, memories }] }) },
      { name: "agents/one/MEMORY.md", data: "My garden" },
      { name: "agents/one/memory/monday.md", data: "Plant peas" },
    ]));
    return ask("POST", "preview", { source: "file", path: file });
  };
  const made = await applyAndWait(ask, options(await preview("Water", ["Check soil"])));
  const folder = path.join(home, "bots", made.bots[0].botId);
  const file = path.join(folder, "memory/kuvo-import.md");
  const main = path.join(folder, "MEMORY.md");
  const named = "\n## MEMORY.md\n\nMy garden\n\n## monday.md\n\nPlant peas\n\n";
  const initial = "## Brought over from Grok Bot\n\n- Check soil\n" + named;
  assert.equal(fs.readFileSync(file, "utf8"), initial);
  fs.appendFileSync(main, "\nMy own words. Nothing yet.\n");
  const change = await preview("Water", ["Check soil", "Fertilize"]);
  assert.deepEqual(change.bots[0].chips, ["+1 memory"]);
  await applyAndWait(ask, options(change, "update"));
  assert.equal(fs.readFileSync(file, "utf8"), initial.replace(named, "- Fertilize\n" + named));
  assert.ok(fs.readFileSync(main, "utf8").endsWith("My own words. Nothing yet.\n"));
  const before = [file, main].map(p => fs.statSync(p).ino);
  const update = await preview("Water and feed", []);
  assert.equal((await applyAndWait(ask, options(update, "update"))).bots[0].state, "updated");
  assert.deepEqual([file, main].map(p => fs.statSync(p).ino), before);
});

test("Daily cron runs at the hour as well as after it, alongside an hourly step", async t => {
  const { account, ask, home } = await lab(t);
  const routines = ["0 9 * * *", "15 9 * * *", "0 */2 * * *"].map(schedule => ({ instruction: schedule, schedule }));
  const preview = await ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden", routines }]));
  const done = await applyAndWait(ask, options(preview));
  const wakes = await until(() => {
    const { wakes } = wakesOf(home, done.bots[0].botId);
    return wakes.length && wakes;
  }, "The cron schedules never arrived.");
  assert.deepEqual(Object.fromEntries(wakes.map(w => [w.note, w.repeat])), {
    "0 9 * * *": "1d@0900", "15 9 * * *": "1d@0915", "0 */2 * * *": "2h",
  });
});

for (const source of ["Grok Bot", "OpenBot"]) {
  test(`${source} key reminders include only that bot's own and shared names while filtering the whole ZIP`, async t => {
    const { account, ask, home } = await lab(t);
    const agents = [
      { key: "a", name: "First", secretNames: ["FIRST"], memories: [secret, "other-made-up-value"] },
      { key: "b", name: "Second", preferences: { apiKeyNames: ["SECOND"] },
        mcpServers: [{ name: "Notes", command: "notes", env: { NOTES: secret }, key: "other-made-up-value" }] },
    ];
    const settings = { mcpServers: [{ name: "Garden", command: "garden", envPassthrough: ["SHARED"] }] };
    const preview = await ask("POST", "preview", exportBots(account, agents, source === "OpenBot", settings));
    const names = items => items.map(i => i.name).sort();
    const expected = { First: ["FIRST", "SHARED"], Second: ["NOTES", "SECOND", "SHARED", "key"] };
    const first = preview.bots.find(b => b.name === "First");
    assert.deepEqual(first.items.filter(i => i.kind === "memory").map(i => i.state), ["skipped", "skipped"]);
    assert.deepEqual(Object.fromEntries(preview.bots.map(b => [b.name, names(b.items.filter(i => i.kind === "secret"))])), expected);
    const done = await applyAndWait(ask, options(preview));
    assert.deepEqual(Object.fromEntries(done.bots.map(b => [b.name, names(b.needs)])), expected);
    await ask("POST", "run/done", {});
    const { reminders } = await ask("GET", "reminders");
    assert.deepEqual(Object.fromEntries(reminders.map(b => [b.name, names(b.items)])), expected);
    for (const b of reminders) for (const item of b.items) {
      assert.deepEqual(names(item.bots), item.name === "SHARED" ? ["First", "Second"] : [b.name]);
    }
    noSecret(home);
  });
}

test("Reimport notices a changed time, keeps the wake-up and ignores its advancing due date", async t => {
  const { account, ask, home } = await lab(t);
  const preview = time => ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden",
    routines: [{ name: "Round", instruction: "Check plants", schedule: { kind: "weekdays", time } }] }]));
  const made = await applyAndWait(ask, options(await preview("09:00")));
  const id = made.bots[0].botId;
  const first = await until(() => wakesOf(home, id).wakes[0], "Missing weekday wake-up.");
  const later = first.due + 7 * 86400;
  setWakes(home, id, { wakes: { [later + "-" + first.letters + "-" + first.repeat]: first.note } });
  assert.equal((await preview("09:00")).bots[0].state, "upToDate");
  const changed = await preview("11:00");
  assert.equal(changed.bots[0].state, "update");
  assert.equal((await applyAndWait(ask, options(changed, "update"))).bots[0].state, "updated");
  assert.deepEqual(wakesOf(home, id).wakes.map(w => [w.letters, w.repeat]), [[first.letters, "weekdays@1100"]]);
  assert.equal((await preview("11:00")).bots[0].state, "upToDate");
});

test("Reimport keeps the person's edited wake-up even when another item changes", async t => {
  const { account, ask, home } = await lab(t);
  const preview = (time, memories) => ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden", memories,
    routines: [{ key: "round", instruction: "Check plants", schedule: { kind: "daily", time } }] }]));
  const made = await applyAndWait(ask, options(await preview("09:00", [])));
  const id = made.bots[0].botId;
  const first = await until(() => wakesOf(home, id).wakes[0], "Missing daily wake-up.");
  setWakes(home, id, { wakes: { [(first.due + 3600) + "-" + first.letters + "-1d@1000"]: "Keep this edit" } });
  const edited = wakesOf(home, id).wakes;
  assert.equal((await preview("09:00", [])).bots[0].state, "upToDate");
  for (const time of ["09:00", "11:00"]) {
    const next = await preview(time, [time]);
    assert.equal(next.bots[0].state, "update");
    assert.equal((await applyAndWait(ask, options(next, "update"))).bots[0].state, "updated");
    assert.deepEqual(wakesOf(home, id).wakes, edited);
  }
});

test("Reimport asks before replacing an older schedule and learns an exact match without resetting it", async t => {
  const { account, ask, home } = await lab(t);
  const preview = (hour, memories = []) => ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden", memories,
    routines: [{ name: "Round", instruction: "Check plants", schedule: `15 ${hour} * * *` }] }]));
  const made = await applyAndWait(ask, options(await preview(9)));
  const id = made.bots[0].botId;
  const first = await until(() => wakesOf(home, id).wakes[0], "Missing daily wake-up.");
  const file = path.join(home, "bots", id, "import-link.json");
  const old = JSON.parse(fs.readFileSync(file));
  delete old.wake_stamps;
  write(file, JSON.stringify(old));
  const changed = await preview(11);
  assert.equal(changed.bots[0].state, "update");
  assert.equal(changed.bots[0].selected, false);
  assert.match(changed.bots[0].note, /replace/i);
  const same = await preview(9, ["New memory"]);
  assert.equal((await applyAndWait(ask, options(same, "update"))).bots[0].state, "updated");
  assert.deepEqual(wakesOf(home, id).wakes, [first]);
  const later = await preview(11, ["New memory"]);
  assert.equal(later.bots[0].selected, true);
  assert.equal((await applyAndWait(ask, options(later, "update"))).bots[0].state, "updated");
  assert.deepEqual(wakesOf(home, id).wakes.map(w => [w.letters, w.repeat]), [[first.letters, "1d@1115"]]);
});

test("Reimport distinguishes routines with the same name and protects an edit after preview", async t => {
  const { account, ask, home } = await lab(t);
  const preview = rows => ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden",
    routines: rows.map(([instruction, hour]) => ({ name: "Round", instruction, schedule: `15 ${hour} * * *` })) }]));
  const made = await applyAndWait(ask, options(await preview([["A", 9], ["B", 10]])));
  const id = made.bots[0].botId;
  const wakes = await until(() => {
    const list = wakesOf(home, id).wakes;
    return list.length === 2 && list;
  }, "Missing a round.");
  // Reverse the database order, so the first changed time belongs to the second wake.
  const [one, two] = wakes;
  const changed = [[two.note, 11], [one.note, 12]];
  const earlier = await preview(changed);
  setWakes(home, id, { wakes: { [one.name]: "Edited locally" } });
  assert.equal((await applyAndWait(ask, options(earlier, "update"))).bots[0].state, "failed");
  const fresh = await preview(changed);
  assert.equal((await applyAndWait(ask, options(fresh, "update"))).bots[0].state, "updated");
  assert.deepEqual(wakesOf(home, id).wakes.map(w => [w.letters, w.note, w.repeat]),
    [[one.letters, "Edited locally", one.repeat], [two.letters, two.note, "1d@1115"]]);
});

test("Named time zones convert exactly or explain why the schedule stayed behind", async t => {
  const { account, ask, home } = await lab(t);
  // The importing computer uses UTC. Tokyo is nine hours ahead all year.
  const routines = [
    { name: "Round", instruction: "Morning", timezone: "Asia/Tokyo", schedule: { kind: "weekly", weekday: 1, time: "04:00" } },
    { name: "Seasonal", instruction: "Later", schedule: { kind: "daily", time: "09:00", tz: "America/New_York" } },
    { name: "Unknown", instruction: "Early", timeZone: "Not/AZone", schedule: "15 8 * * *" },
    { name: "Shift", instruction: "Days", timezone: "Asia/Tokyo", schedule: "15 6 * * 1-5" },
  ];
  const preview = await ask("POST", "preview", exportBots(account, [{ key: "one", name: "Garden", routines }], true));
  const items = preview.bots[0].items.filter(i => i.kind === "wake");
  assert.match(items[0].detail, /Sunday at 19:00/);
  for (const item of items.slice(1)) {
    assert.equal(item.state, "skipped", item.name);
    assert.match(item.reason, /time zone/i);
  }
  const done = await applyAndWait(ask, options(preview));
  const id = done.bots[0].botId;
  await until(() => wakesOf(home, id).wakes.length, "Missing converted wake-up.");
  assert.deepEqual(wakesOf(home, id).wakes.map(w => w.repeat), ["1w@Sun1900"]);
});

test("Import a local OpenBot database without changing it or copying chat history", { timeout: 90000 }, async t => {
  const { home, account, ask } = await lab(t);
  const selected = path.join(account, "OpenBot");
  fs.mkdirSync(selected);
  const file = path.join(selected, "openbot.db");
  const db = new DatabaseSync(file);
  db.exec(`CREATE TABLE projection_agents(agent_id TEXT,agent_json TEXT,sort_order INTEGER);
    CREATE TABLE projection_agent_memories(agent_id TEXT,text TEXT);
    CREATE TABLE projection_agent_routines(routine_id TEXT,agent_id TEXT,name TEXT,instruction TEXT,active INTEGER);
    CREATE TABLE projection_routine_triggers(routine_id TEXT,schedule_json TEXT);
    CREATE TABLE projection_mcp_servers(name TEXT,command TEXT,url TEXT,env_json TEXT,headers_json TEXT,args_json TEXT,env_passthrough_json TEXT);
    CREATE TABLE projection_channels(channel_json TEXT);
    CREATE TABLE projection_thread_messages(text TEXT);
    INSERT INTO projection_thread_messages VALUES ('CHAT MUST STAY BEHIND');`);
  const workspace = path.join(selected, "workspace");
  write(path.join(workspace, ".agents", "skills", "garden-notes", "SKILL.md"), "---\nname: garden-notes\ndescription: Garden notes\n---\nSort notes by plant.");
  db.prepare("INSERT INTO projection_agents VALUES (?,?,?)").run("openbot-one", JSON.stringify({ name: "Local Garden", description: "Review garden notes.", workspacePath: workspace }), 1);
  db.prepare("INSERT INTO projection_agent_routines VALUES (?,?,?,?,?)").run("r-one", "openbot-one", "Garden round", "Review garden notes each hour.", 1);
  db.prepare("INSERT INTO projection_routine_triggers VALUES (?,?)").run("r-one", JSON.stringify({ kind: "interval", amount: 1, unit: "hours" }));
  db.prepare("INSERT INTO projection_mcp_servers VALUES (?,?,?,?,?,?,?)").run("garden", "notes-mcp", "", JSON.stringify([{ key: "GARDEN_TOKEN", value: secret }]), "[]", "[]", "[]");
  db.prepare("INSERT INTO projection_channels VALUES (?)").run(JSON.stringify({ name: "Garden chat" }));
  db.prepare("INSERT INTO projection_agent_memories VALUES (?,?)").run("openbot-one", "The garden is watered on Tuesdays.");
  db.close();
  const before = fs.readFileSync(file);
  const preview = await ask("POST", "preview", { source: "open-bot", path: selected });
  const made = await applyAndWait(ask, options(preview));
  assert.equal(made.bots[0].state, "imported", JSON.stringify(made));
  assert.deepEqual(fs.readFileSync(file), before);
  assert.deepEqual(fs.readdirSync(selected).sort(), ["openbot.db", "workspace"]);
  const folder = path.join(home, "bots", made.bots[0].botId);
  assert.equal(fs.readFileSync(path.join(folder, "memory", "kuvo-import.md"), "utf8"), "## Brought over from OpenBot\n\n- The garden is watered on Tuesdays.\n");
  assert.ok(!fs.readFileSync(path.join(folder, "memory", "kuvo-import.md"), "utf8").includes("CHAT MUST STAY BEHIND"));
  assert.ok(fs.existsSync(path.join(folder, "skills", "garden-notes", "SKILL.md")));
  await until(() => wakesOf(home, made.bots[0].botId).wakes.length === 1, "It has no wake-up.");
  assert.equal(preview.bots[0].items.find(i => i.kind === "channel").state, "skipped");
  assert.equal(Object.values(settingsOf(home).mcp.servers)[0].disabled, true);
  assert.ok(preview.bots[0].items.some(i => i.kind === "secret" && i.name === "GARDEN_TOKEN"));
  noSecret(home);

  // Older projections above have no zone column. A newer one may supply it alongside the trigger.
  const zoned = new DatabaseSync(file);
  zoned.exec("ALTER TABLE projection_routine_triggers ADD COLUMN timezone TEXT");
  zoned.prepare("UPDATE projection_routine_triggers SET schedule_json=?, timezone=?")
    .run(JSON.stringify({ kind: "daily", time: "09:30" }), "Asia/Tokyo");
  zoned.close();
  const again = await ask("POST", "preview", { source: "open-bot", path: selected });
  assert.match(again.bots[0].items.find(i => i.kind === "wake").detail, /00:30/);
});

test("One bot failing leaves the others, and Try Again brings only that bot", { timeout: 90000 }, async t => {
  const { home, account, ask, call } = await lab(t);
  const root = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), root, { recursive: true });
  const jobsPath = path.join(root, "cron", "jobs.json");
  const origJobs = JSON.parse(fs.readFileSync(jobsPath, "utf8"));
  const badJobs = { ...origJobs, jobs: Array.from({ length: 51 }, (_, i) => ({ ...origJobs.jobs[0], id: "routine-" + i, name: "Round " + i })) };
  write(jobsPath, JSON.stringify(badJobs));
  write(path.join(root, "profiles", "good", "SOUL.md"), "Review garden notes.");
  const before = await ask("POST", "preview", { source: "hermes", path: root });
  const done = await applyAndWait(ask, options(before));
  assert.deepEqual(done.bots.map(b => b.state), ["failed", "imported"], JSON.stringify(done));
  assert.equal(done.title, "1 of 2 bots are in Kuvo");
  assert.equal(fs.readdirSync(path.join(home, "bots")).filter(n => n.startsWith("bot_")).length, 1);
  const goodId = done.bots[1].botId;
  noSecret(home);
  assert.deepEqual(settingsOf(home)?.mcp?.servers ?? {}, {});

  // Bell announced the partial finish once (no watcher was connected). (It's told just after the
  // run is saved as done, so it's waited for; once there, it's there once.)
  const told = async () => {
    const notices = await call("GET", "kuvo/notices");
    assert.equal(notices.status, 200, notices.text);
    return notices.json.notices.filter(n => n.notice.category === "bot-import");
  };
  await until(async () => (await told()).length > 0, "the bell should say the import finished", 10000);
  const bellNotices = await told();
  assert.equal(bellNotices.length, 1, JSON.stringify(bellNotices));
  assert.equal(bellNotices[0].notice.title, "1 of 2 bots are in Kuvo");
  assert.equal(bellNotices[0].notice.data.open, "bot-import");

  // Fix the failing profile and Try Again for ONLY that bot.
  write(jobsPath, JSON.stringify(origJobs));
  const retried = await waitRun(ask, await ask("POST", "run/retry", { key: done.bots[0].key }));
  assert.deepEqual(retried.bots.map(b => b.state), ["imported", "imported"], JSON.stringify(retried));
  assert.equal(retried.title, "All 2 bots are in Kuvo");
  assert.equal(retried.bots[1].botId, goodId, "the already-finished bot is untouched");
  assert.equal(fs.readdirSync(path.join(home, "bots")).filter(n => n.startsWith("bot_")).length, 2);
});

test("A box that stopped between a finished import and its notice tells the bell after it starts", { timeout: 90000 }, async t => {
  const { home, account, ask, call, stop, start } = await lab(t);
  const root = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), root, { recursive: true });
  const preview = await ask("POST", "preview", { source: "hermes", path: root });
  const done = await applyAndWait(ask, options(preview));
  assert.equal(done.state, "done");
  const told = async () => {
    const notices = await call("GET", "kuvo/notices");
    assert.equal(notices.status, 200, notices.text);
    return notices.json.notices.filter(n => n.notice.category === "bot-import");
  };
  await until(async () => (await told()).length === 1, "the first import should tell the bell", 10000);
  await stop();

  // Rewind to the stop between saving the finished run and telling the bell.
  const runFile = path.join(home, "run", "bot-import", "run.json");
  const saved = JSON.parse(fs.readFileSync(runFile, "utf8"));
  assert.equal(saved.state, "done");
  saved.notified = false;
  saved.seen = false;
  saved.firstRun = false;
  write(runFile, JSON.stringify(saved));
  fs.rmSync(path.join(home, "run", "notices", "told.json"), { force: true });
  await start();

  let restarted = [];
  for (let i = 0; i < 400 && restarted.length === 0; i++) {
    restarted = await told();
    if (!restarted.length) await new Promise(r => setTimeout(r, 25));
  }
  assert.equal(restarted.length, 1, JSON.stringify(restarted));
  assert.equal(restarted[0].notice.title, done.title);
  assert.equal(restarted[0].notice.data.open, "bot-import");
  assert.equal(restarted[0].notice.data.run, saved.id);
  for (let i = 0; i < 400 && JSON.parse(fs.readFileSync(runFile, "utf8")).notified !== true; i++) {
    await new Promise(r => setTimeout(r, 25));
  }
  assert.equal(JSON.parse(fs.readFileSync(runFile, "utf8")).notified, true, "the restart keeps it told");

  // If it stops after telling the bell but before saving that, starting again doesn't tell it twice.
  await stop();
  const again = JSON.parse(fs.readFileSync(runFile, "utf8"));
  again.notified = false;
  again.seen = false;
  write(runFile, JSON.stringify(again));
  await start();
  for (let i = 0; i < 400 && JSON.parse(fs.readFileSync(runFile, "utf8")).notified !== true; i++) {
    await new Promise(r => setTimeout(r, 25));
  }
  assert.equal(JSON.parse(fs.readFileSync(runFile, "utf8")).notified, true);
  assert.equal((await told()).length, 1, "the bell keeps one notice for the run");
});

test("A second start is refused while a run is going, and opening fresh after seen starts at Choose", { timeout: 90000 }, async t => {
  const { account, ask, raw } = await lab(t);
  const root = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), root, { recursive: true });
  for (const name of ["two", "three", "four", "five", "six"]) {
    write(path.join(root, "profiles", name, "SOUL.md"), `Instructions for ${name}.`);
  }
  const first = await ask("POST", "preview", { source: "hermes", path: root });
  const started = await ask("POST", "apply", options(first));
  assert.equal(started.run.state, "running");
  // While the run is working, a second apply is refused 409 immediately (before preview check).
  const conflict = await raw("POST", "apply", { token: "any", bots: [] });
  assert.equal(conflict.status, 409, conflict.text);
  const finished = await waitRun(ask, started);
  assert.equal(finished.state, "done");
  // First fresh open (?open=1) sees the finished run and marks it seen.
  const openedOnce = await ask("GET", "run?open=1");
  assert.equal(openedOnce.run?.id, finished.id);
  // Plain refresh while on the page still shows it.
  const refreshed = await ask("GET", "run");
  assert.equal(refreshed.run?.id, finished.id);
  // Second fresh open (?open=1) after it ended and was seen clears it and returns null (Choose).
  const openedAgain = await ask("GET", "run?open=1");
  assert.equal(openedAgain.run, null);
});

test("A box restart in the middle leaves finished bots finished, cleans half-made ones, and lets the rest be tried again", { timeout: 90000 }, async t => {
  const { home, account, ask, restart } = await lab(t);
  const root = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), root, { recursive: true });
  write(path.join(root, "profiles", "second", "SOUL.md"), "Second bot instructions.");
  write(path.join(root, "profiles", "third", "SOUL.md"), "Third bot instructions.");

  // Import all 3 bots once so run.json holds their exact real records, then remove bot 2's folder
  // and rewind run.json to simulate a crash right after bot 1 finished and before bot 2 started.
  const preview = await ask("POST", "preview", { source: "hermes", path: root });
  assert.equal(preview.bots.length, 3);
  const initial = await applyAndWait(ask, options(preview));
  const bot1 = initial.bots[1];
  const bot2 = initial.bots[2];
  fs.rmSync(path.join(home, "bots", bot2.botId), { recursive: true, force: true });
  const runFile = path.join(home, "run", "bot-import", "run.json");
  const saved = JSON.parse(fs.readFileSync(runFile, "utf8"));

  // Plant a half-made bot folder (.making without bot.json) as if crashed mid-make.
  write(path.join(home, "bots", "bot_halfmade99", ".making"), JSON.stringify({ by: "bot_oldprocess", session: null }));

  // Rewind run.json to simulate a crash mid-run:
  // - bot 0 was already imported
  // - bot 1 was "working" right after bot.json finished writing (must recover as imported, never doubled!)
  // - bot 2 was "waiting" (must become failed and retryable!)
  const bot2Key = bot2.key;
  saved.state = "running";
  saved.seen = false;
  saved.bots[0].state = "imported";
  saved.bots[1].state = "working";
  saved.bots[1].botId = null;
  saved.bots[1].session = null;
  saved.bots[2].state = "waiting";
  saved.bots[2].botId = null;
  saved.bots[2].session = null;
  saved.bots[2].reason = null;
  write(runFile, JSON.stringify(saved));

  // Restart the box!
  await restart();

  // Wait briefly for clear_unmade at startup to remove bot_halfmade99.
  for (let i = 0; i < 80 && fs.existsSync(path.join(home, "bots", "bot_halfmade99")); i++) {
    await new Promise(r => setTimeout(r, 25));
  }
  assert.ok(!fs.existsSync(path.join(home, "bots", "bot_halfmade99")), "half-made bot was cleared on restart");

  const recovered = (await ask("GET", "run")).run;
  assert.equal(recovered.state, "done");
  assert.equal(recovered.bots[0].state, "imported");
  assert.equal(recovered.bots[1].state, "imported", "finished bot before crash stays finished and is not doubled");
  assert.equal(recovered.bots[1].botId, bot1.botId);
  assert.equal(recovered.bots[2].state, "failed");
  assert.match(recovered.bots[2].reason, /restarted/i);

  // Try Again brings only the third bot over.
  const finished = await waitRun(ask, await ask("POST", "run/retry", { key: bot2Key }));
  assert.deepEqual(finished.bots.map(b => b.state), ["imported", "imported", "imported"], JSON.stringify(finished));
  const dirs = fs.readdirSync(path.join(home, "bots")).filter(n => n.startsWith("bot_"));
  assert.equal(dirs.length, 3, `no doubled bots: dirs=${JSON.stringify(dirs)} ids=${JSON.stringify(finished.bots.map(b => b.botId))}`);
});

test("A preview is read-only and single-use, updates are on by default, and an update keeps what the person added", { timeout: 90000 }, async t => {
  const { home, account, ask, raw, config } = await lab(t);
  const root = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), root, { recursive: true });
  assert.equal((await raw("GET", "sources", undefined, { "x-kuvo-from": "agent" })).status, 403);
  const before = await ask("POST", "preview", { source: "hermes" });
  assert.equal(before.bots[0].items.find(i => i.name === "scripted").state, "ready");
  assert.ok(!fs.existsSync(path.join(home, "bots")) || fs.readdirSync(path.join(home, "bots")).every(n => !n.startsWith("bot_")));
  assert.deepEqual(settingsOf(home)?.mcp?.servers ?? {}, {});
  // Input changes after preview do not change what was approved.
  write(path.join(root, "SOUL.md"), "Different instructions after preview.");
  const made = await applyAndWait(ask, options(before));
  assert.equal(made.bots[0].state, "imported", JSON.stringify(made));
  assert.equal((await raw("POST", "apply", options(before))).status, 400);
  const folder = path.join(home, "bots", made.bots[0].botId);
  assert.match(fs.readFileSync(path.join(folder, "job.json"), "utf8"), /Review garden notes/);
  assert.ok(fs.existsSync(path.join(folder, "skills", "garden-script", "scripts", "report.sh")));
  await until(() => wakesOf(home, made.bots[0].botId).wakes.length === 1, "It has no wake-up.");
  // Update replaces only imported data; a note and skill added locally stay.
  write(path.join(folder, "MEMORY.md"), fs.readFileSync(path.join(folder, "MEMORY.md"), "utf8") + "\nMy own memory.\n");
  write(path.join(folder, "skills", "local-skill", "SKILL.md"), "Local skill");
  const server = Object.keys((await config("GET")).json.mcp.servers)[0];
  const patched = await config("PATCH", { changes: [{ path: ["mcp", "servers", server, "command"], value: ["notes-mcp", "--chosen-by-user"] }] });
  assert.equal(patched.status, 200, patched.text);
  const next = await ask("POST", "preview", { source: "hermes" });
  // Only what's missing: the changed persona, and updates are ON by default!
  assert.deepEqual([next.bots[0].state, next.bots[0].selected, next.bots[0].chips], ["update", true, ["New persona"]], JSON.stringify(next.bots[0]));
  const updated = await applyAndWait(ask, options(next, "update"));
  assert.equal(updated.bots[0].state, "updated", JSON.stringify(updated));
  assert.match(fs.readFileSync(path.join(folder, "job.json"), "utf8"), /Different instructions after preview/);
  assert.match(fs.readFileSync(path.join(folder, "MEMORY.md"), "utf8"), /My own memory/);
  assert.equal(fs.readFileSync(path.join(folder, "skills", "local-skill", "SKILL.md"), "utf8"), "Local skill");
  assert.deepEqual((await config("GET")).json.mcp.servers[server].command, ["notes-mcp", "--chosen-by-user"]);
});

test("An invalid archive and unrelated folder are refused before a preview", { timeout: 90000 }, async t => {
  const { home, account, raw } = await lab(t);
  const bad = path.join(account, "invalid.zip");
  fs.copyFileSync(path.join(fixtures, "invalid-path.zip"), bad);
  const refused = await raw("POST", "preview", { source: "grok-bot", path: bad });
  assert.equal(refused.status, 400);
  assert.match(refused.json.message, /unsafe or repeated path/);
  const unrelated = path.join(account, "unrelated");
  fs.mkdirSync(unrelated);
  const noBots = await raw("POST", "preview", { source: "open-claw", path: unrelated });
  assert.equal(noBots.status, 400);
  assert.match(noBots.json.message, /No bots were found/);
  assert.ok(!fs.existsSync(path.join(account, "outside.txt")));
  assert.ok(!fs.existsSync(path.join(home, "bots")) || fs.readdirSync(path.join(home, "bots")).every(n => !n.startsWith("bot_")));
});

test("A remote integration brings only its public origin and its key names, turned off", { timeout: 90000 }, async t => {
  const { home, account, ask } = await lab(t);
  const root = path.join(account, ".openclaw");
  write(path.join(root, "openclaw.json"), JSON.stringify({
    mcpServers: {
      garden: { url: "https://fixture.example/private-path-secret?token=" + secret, headers: { Authorization: "Bearer " + secret } }
    }
  }));
  write(path.join(root, "workspace", "SOUL.md"), "Review garden notes.");
  write(path.join(root, "workspace", "MEMORY.md"), "Do not keep " + secret);
  const preview = await ask("POST", "preview", { source: "open-claw" });
  assert.ok(preview.bots[0].items.some(i => i.kind === "secret" && i.name === "Authorization"));
  assert.ok(preview.bots[0].items.some(i => i.kind === "secret" && i.name === "token"));
  assert.equal(preview.bots[0].items.find(i => i.kind === "memory").state, "skipped");
  const made = await applyAndWait(ask, options(preview));
  assert.equal(made.bots[0].state, "imported", JSON.stringify(made));
  const servers = Object.values(settingsOf(home).mcp.servers);
  assert.deepEqual(servers, [{ type: "remote", url: "https://fixture.example", disabled: true, codemode: false }]);
  noSecret(home);
});

test("Starting Kuvo clears abandoned import integrations but keeps ones the person has changed", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Interrupted import");
  const { home } = lab;
  const id = "a".repeat(64), prefix = "import-" + id.slice(0, 16) + "-";
  const original = { type: "local", command: ["notes-mcp"], disabled: true };
  const changed = { ...original, command: ["notes-mcp", "--chosen-by-user"] };
  saveSettings(home, { mcp: { servers: { [prefix + "lost"]: original, [prefix + "changed"]: changed } } });
  write(path.join(home, "run", "bot-import", id + ".json"), JSON.stringify({ [prefix + "lost"]: original, [prefix + "changed"]: original }));
  const ready = await lab.start().ready();
  const config = await request(ready, "GET", "kuvo/config", undefined, { "x-kuvo-from": "app" });
  assert.equal(config.status, 200, config.text);
  assert.deepEqual(config.json.mcp.servers, { [prefix + "changed"]: { ...changed, codemode: false } });
  assert.ok(!fs.existsSync(path.join(home, "run", "bot-import", id + ".json")));
});

test("Adding a shared Vault key clears it on both bots in the run and in reminders, and todo route is gone", { timeout: 90000 }, async t => {
  const { account, ask, raw, call, config } = await lab(t);
  // Still to do route is gone (404).
  assert.equal((await raw("GET", "todo")).status, 404);

  const hermes = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), hermes, { recursive: true });
  write(path.join(hermes, ".env"), `GARDEN_TOKEN=${secret}\n`);
  const zip = path.join(account, "export.zip");
  fs.copyFileSync(path.join(fixtures, "grok-bot.zip"), zip);

  const first = await ask("POST", "preview", {
    sources: [{ source: "hermes" }, { source: "file", path: zip }],
  });
  assert.equal(first.bots.length, 2);
  // A second preview replaces the first: its token is refused with previewExpired.
  const second = await ask("POST", "preview", {
    sources: [{ source: "hermes" }, { source: "file", path: zip }],
  });
  const old = await raw("POST", "apply", options(first));
  assert.equal(old.status, 400, old.text);
  assert.equal(old.json.reason, "previewExpired");

  const done = await applyAndWait(ask, options(second));
  assert.deepEqual(done.bots.map(b => b.state), ["imported", "imported"]);
  // Both bots need GARDEN_TOKEN (and no channel buttons); each row's need names both bots with their IDs!
  for (const bot of done.bots) {
    assert.ok(bot.needs.every(n => n.kind === "key"), "no channel Connect needs");
    const keyNeed = bot.needs.find(n => n.kind === "key" && n.name === "GARDEN_TOKEN");
    assert.ok(keyNeed, JSON.stringify(bot.needs));
    assert.equal(keyNeed.label, "Add GARDEN_TOKEN");
    assert.equal(keyNeed.bots.length, 2, "shared key names both bots");
    assert.ok(keyNeed.bots.every(b => typeof b.id === "string" && b.id.startsWith("bot_")), JSON.stringify(keyNeed.bots));
  }

  // Add GARDEN_TOKEN to Vault: clears immediately on BOTH bots in run AND reminders!
  const added = await call("POST", "kuvo/vault/items", { kind: "key", name: "GARDEN_TOKEN", values: { value: "fixture-vault-value" } });
  assert.equal(added.status, 200, added.text);
  const afterKey = (await ask("GET", "run")).run;
  assert.ok(afterKey.bots.every(b => b.needs.length === 0), "shared key cleared on every bot");
  assert.deepEqual((await ask("GET", "reminders")).reminders, [], "reminders clear once key is added");

  const unknown = await raw("POST", "preview", { source: "file", path: path.join(fixtures, "invalid-path.zip") });
  assert.equal(unknown.status, 400, unknown.text);
});

test("A key a bot brought over earlier still needs is named on a later run's row too, so adding it there gives it to both", { timeout: 90000 }, async t => {
  const { account, ask } = await lab(t);
  const zip = path.join(account, "export.zip");
  fs.copyFileSync(path.join(fixtures, "grok-bot.zip"), zip);
  const earlier = await applyAndWait(ask, options(await ask("POST", "preview", { sources: [{ source: "file", path: zip }] })));
  const [first] = earlier.bots;
  assert.ok(first.needs.some(n => n.name === "GARDEN_TOKEN"), JSON.stringify(first.needs));
  assert.deepEqual(await ask("POST", "run/done", {}), { ok: true });

  const hermes = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), hermes, { recursive: true });
  write(path.join(hermes, ".env"), `GARDEN_TOKEN=${secret}\n`);
  const later = await applyAndWait(ask, options(await ask("POST", "preview", { sources: [{ source: "hermes" }] })));
  const [second] = later.bots;
  const need = second.needs.find(n => n.name === "GARDEN_TOKEN");
  assert.ok(need, JSON.stringify(second.needs));
  assert.deepEqual(need.bots.map(b => b.id).sort(), [first.botId, second.botId].sort(), "the earlier bot is named beside this run's");
});

test("Several sources preview together, grouped by app, new bots first; one that can't be read says why", { timeout: 90000 }, async t => {
  const { account, ask } = await lab(t);
  const hermes = path.join(account, ".hermes");
  fs.cpSync(path.join(fixtures, "hermes"), hermes, { recursive: true });
  const claw = path.join(account, ".openclaw");
  fs.cpSync(path.join(fixtures, "openclaw"), claw, { recursive: true });
  const once = await ask("POST", "preview", { source: "open-claw" });
  assert.equal((await applyAndWait(ask, options(once))).bots[0].state, "imported");
  const broken = path.join(account, "empty");
  fs.mkdirSync(broken);
  const both = await ask("POST", "preview", {
    sources: [
      { source: "hermes" }, { source: "open-claw" }, { source: "open-maus-bot", path: broken },
    ],
  });
  assert.deepEqual(both.groups.map(g => [g.source, g.title, g.bots.map(b => b.state)]), [
    ["hermes", "Hermes Agent · 1 bot", ["new"]],
    ["open-claw", "OpenClaw · 1 bot", ["upToDate"]],
    ["open-maus-bot", "OpenMausBot", []],
  ]);
  assert.match(both.groups[2].problem, /No bots were found/);
  assert.equal(both.source, undefined);
  assert.deepEqual(both.bots.map(b => b.key), both.groups.flatMap(g => g.bots.map(b => b.key)));
  assert.equal(new Set(both.bots.map(b => b.key)).size, both.bots.length);
  assert.equal(both.upToDate.count, 1);
});
