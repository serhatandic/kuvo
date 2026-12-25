// Bots on a coding agent's model (PROTOCOL.md, `kuvo/bots`): made with that agent, its conversation
// kept as a bot's (its rules, its notes), told what it is, and greeting you; changed, brought here,
// told again, woken and deleted through it; and Add Agent in the Marketplace makes one the same way.
// Claude Code and Codex, each with its stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { keptRows, openLine, readJSON, request, until, write } from "./adapter.mjs";
import { canUse, provider as claude, result, scriptedClaude, toolResult } from "./claude.mjs";
import { provider as codex, scriptedCodex } from "./codex.mjs";
import { fixtureAgent, seedCatalog } from "./marketplace-fixture.mjs";
import { setWakes, wakesOf } from "./wakes.mjs";

const headers = { "x-kuvo-from": "app" };
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

const agents = [
  ["Claude Code", claude, "opus", scriptedClaude],
  ["Codex", codex, "gpt-test", scriptedCodex],
];

for (const [name, providerID, id, scripted] of agents) {
  test(`a bot on ${name}'s model is made, changed, told again, woken and deleted with it; Add Agent makes one too`, { timeout: 120000 }, async () => {
    const harness = await scripted({});
    try {
      seedCatalog(harness.home);
      write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
      write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
      // (Codex's own cached catalog, which the picker reads without starting it.)
      if (providerID === codex) write(path.join(harness.root, ".codex", "models_cache.json"), JSON.stringify({ models: [{ slug: id, display_name: "GPT Test", visibility: "list", priority: 0 }] }));
      const listener = await harness.start();
      const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
      const model = { providerID, id };
      await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(each => each.providerID === providerID && each.id === id),
        `${name}'s model was never offered.`, 45000, 250);

      const made = await ask("POST", "kuvo/bots", { name: "Scout", model, request: `agents-bot-${providerID}-request` });
      assert.equal(made.status, 201, made.text);
      const { bot } = made.json;
      assert.equal(bot.name, "Scout");
      assert.equal(bot.agents, true, "it runs with the coding agents");
      assert.equal(bot.model.providerID, providerID);
      const folder = path.join(harness.home, "bots", bot.id);
      assert.equal(fs.readFileSync(path.join(folder, "via"), "utf8"), "bridge");
      // Made whole: nothing says it's still being made.
      assert.ok(!fs.existsSync(path.join(folder, ".making")), "its making's marker stayed");
      const session = fs.readFileSync(path.join(folder, "session"), "utf8").trim();
      assert.equal(session, bot.session);
      // Its conversation: a bot's, with its rules for its folder.
      const saved = readJSON(path.join(harness.home, "agents", "sessions", session, "session.json"));
      assert.equal(saved.metadata.kuvo.bot, bot.id);
      assert.equal(typeof saved.metadata.kuvo.approval, "string");
      assert.ok(saved.permissions.some(rule => rule.action === "external_directory" && rule.resource === path.join(folder, "*") && rule.effect === "allow"), JSON.stringify(saved.permissions));
      // Told what it is, as its agent is told Kuvo Code's instructions.
      const agent = readJSON(path.join(harness.home, "agents", "sessions", session, "agent.json"));
      assert.match(agent.kuvoInstructions["kuvo.bot"], /Scout/);
      // It writes first: its greeting starts its turn.
      await until(async () => {
        const rows = keptRows(harness.home, session);
        return rows.some(row => row.type === "synthetic") && rows.some(row => row.type === "idle");
      }, "It never greeted you.", 45000, 250);
      // (Its agent was told what it is as its turn started.)
      const heard = JSON.stringify(providerID === codex ? harness.sent("thread/start") : harness.heard());
      assert.match(heard, /Scout/, "its agent wasn't told what it is");

      // Changed: renamed and given a job, its conversation renamed and told so.
      const changed = await ask("PATCH", `kuvo/bots/${bot.id}`, { name: "Scout Two", jobLine: "Watch the build" });
      assert.equal(changed.status, 200, changed.text);
      assert.equal(changed.json.bot.name, "Scout Two");
      // A 0.7 Mac reads the job's line in the bot's description; the job itself is its own file.
      assert.equal(readJSON(path.join(folder, "bot.json")).job, "Watch the build");
      assert.equal(readJSON(path.join(folder, "job.json")).line, "Watch the build");
      assert.equal(readJSON(path.join(harness.home, "agents", "sessions", session, "session.json")).title, "Scout Two");
      const told = () => readJSON(path.join(harness.home, "agents", "sessions", session, "agent.json")).kuvoInstructions["kuvo.bot"];
      assert.match(told(), /Scout Two/);
      assert.match(told(), /Watch the build/);
      // Its limits changed, alone or with another change: its work changed, for the bar over its
      // composer to read again.
      const work = await openLine(listener, "", "kuvo/work/events", headers, 60000);
      try {
        const frames = work.frames();
        const changedAt = async () => {
          for (;;) {
            const { value, done } = await frames.next();
            assert.equal(done, false, "The work feed ended.");
            const at = value?.changed?.[bot.id] ?? value?.d?.changed?.[bot.id];
            if (typeof at === "number") return at;
          }
        };
        let last = await changedAt();
        for (const body of [{ work: { limits: { atOnce: 2 } } }, { name: "Scout Two", work: { limits: { atOnce: 3 } } }]) {
          assert.equal((await ask("PATCH", `kuvo/bots/${bot.id}`, body)).status, 200);
          const before = last;
          last = await until(async () => { const at = await changedAt(); return at > before && at; }, `Its work never changed after ${JSON.stringify(body)}.`, 20000, 0);
        }
      } finally {
        work.close?.();
      }
      // Its effort, one of its model's own, as its coding agent lists them.
      if (providerID === codex) {
        const effort = await ask("PATCH", `kuvo/bots/${bot.id}`, { effort: "high" });
        assert.equal(effort.status, 200, effort.text);
        assert.deepEqual(effort.json.bot.model, { providerID, id, variant: "high" });
        assert.equal((await ask("PATCH", `kuvo/bots/${bot.id}`, { effort: "max" })).status, 400, "not one of its efforts");
      }
      // The model is its conversation's: one picked in its chat is what its settings name and what
      // goes along to another computer, whatever was saved with the bot before.
      const savedBot = () => readJSON(path.join(folder, "bot.json"));
      const follows = async wanted => {
        let row;
        await until(async () => {
          row = (await ask("GET", "kuvo/bots")).json.bots.find(each => each.id === bot.id);
          return JSON.stringify([row.model, savedBot().model].map(each => [each.providerID, each.id, each.variant])) === JSON.stringify([wanted, wanted]) && row.modelWords;
        }, () => `The bot never followed its conversation: ${JSON.stringify([row, savedBot()])}`, 20000, 100);
        return row.modelWords;
      };
      if (providerID === codex) {
        const picked = await ask("POST", `kuvo/agents/api/session/${session}/model`, { model: { providerID, id, variant: "low" } });
        assert.ok(picked.status < 300, picked.text);
        assert.match(await follows([providerID, id, "low"]), /^GPT Test/);
        const again = await ask("PATCH", `kuvo/bots/${bot.id}`, { effort: "high" });
        assert.deepEqual(again.json.bot.model, { providerID, id, variant: "high" });
      }
      const runs = readJSON(path.join(harness.home, "agents", "sessions", session, "session.json")).model;
      const rightly = await follows([runs.providerID, runs.id, runs.variant]);
      // (Saved with an account that's gone since, as before accounts had names of their own.)
      write(path.join(folder, "bot.json"), JSON.stringify({ ...savedBot(), model: { providerID: `${providerID}@gone`, id } }));
      assert.equal((await ask("PATCH", `kuvo/bots/${bot.id}`, { work: { limits: { atOnce: 2 } } })).status, 200);
      assert.equal(await follows([runs.providerID, runs.id, runs.variant]), rightly);
      assert.notEqual(rightly, "Model unavailable");
      // Brought here (Move to Computer); and told again what it is as its words change (an update).
      const arrived = await ask("POST", `kuvo/bots/${bot.id}/arrived`, {});
      assert.equal(arrived.status, 200, arrived.text);
      const kit = JSON.parse(fs.readFileSync(words, "utf8"));
      kit.instructions = [...kit.instructions, "Words from an update."];
      write(path.join(harness.home, "bin", "bot-words.json"), JSON.stringify(kit));
      assert.equal((await ask("POST", "kuvo/bots/retell", {})).status, 200);
      await until(() => /Words from an update/.test(told()), "It wasn't told again what it is.", 15000, 100);
      // Its personality, one you made, changed in its words: it's told so, with nothing more asked.
      const careful = await ask("POST", "kuvo/personalities", { name: "Careful", description: "Checks twice before it acts." });
      assert.equal(careful.status, 200, careful.text);
      const personality = careful.json.id;
      assert.equal((await ask("PATCH", `kuvo/bots/${bot.id}`, { personality })).status, 200);
      await until(() => /Checks twice before it acts/.test(told()), "It wasn't told its personality.", 15000, 100);
      const reworded = await ask("PATCH", `kuvo/personalities/${encodeURIComponent(personality)}`, { description: "Asks before it changes anything." });
      assert.equal(reworded.status, 200, reworded.text);
      await until(() => /Asks before it changes anything/.test(told()), "It wasn't told its personality changed.", 15000, 100);

      // Its wake-ups reach its agent: one sent now (Wake Up Now), and one due, by the box's round.
      const agentHeard = () => JSON.stringify(providerID === codex ? harness.sent("turn/start") : harness.heard());
      const wakes = `kuvo/wakes/${encodeURIComponent(session)}`;
      const kept = await ask("POST", wakes, { due: Math.floor(Date.now() / 1000) + 3600, note: "Check the build" });
      assert.equal(kept.status, 200, kept.text);
      const wake = kept.json.wakes.find(each => each.note === "Check the build");
      const sent = await ask("POST", `${wakes}/now`, { wake: wake.id });
      assert.equal(sent.status, 200, sent.text);
      await until(() => agentHeard().includes("[Wake-up] Check the build"), "Wake Up Now never reached its agent.", 30000, 100);
      assert.deepEqual((await ask("GET", wakes)).json.wakes, [], "one that doesn't repeat goes once sent");
      setWakes(harness.home, bot.id, { wakes: { [`${Math.floor(Date.now() / 1000) + 2}-a1b2c3d4e5f60718`]: "Look at the logs" } });
      await until(() => agentHeard().includes("[Wake-up] Look at the logs"), "Its due wake-up never reached its agent.", 45000, 250);
      await until(() => wakesOf(harness.home, bot.id).wakes.length === 0, "Its due wake-up stayed.", 15000, 100);

      // Add Agent in the Marketplace, on the same model.
      const catalogAgent = `kuvo/marketplace/agents/${fixtureAgent.id}`;
      const details = await ask("GET", catalogAgent);
      assert.equal(details.status, 200, details.text);
      const here = details.json.computers[0].key;
      const options = await ask("GET", `${catalogAgent}/options?computer=${encodeURIComponent(here)}`);
      assert.ok(options.json.models.some(each => each.providerID === providerID && each.id === id), JSON.stringify(options.json.models));
      const added = await ask("POST", `${catalogAgent}/add`, { computer: here, version: fixtureAgent.version, request: `agents-add-${providerID}-request`, model });
      assert.equal(added.status, 201, added.text);
      assert.equal(added.json.bot.agents, true);
      assert.equal(added.json.bot.job, fixtureAgent.summary);
      const reviewer = readJSON(path.join(harness.home, "agents", "sessions", added.json.bot.session, "agent.json"));
      assert.ok(reviewer.kuvoInstructions["kuvo.bot"].includes(fixtureAgent.instructions));

      // Deleted: its conversation goes with it.
      const deleted = await ask("DELETE", `kuvo/bots/${bot.id}`);
      assert.equal(deleted.status, 200, deleted.text);
      // A beta.1 Mac lets it go too, as it next connects.
      assert.equal(readJSON(path.join(harness.home, "bots", "deleted.json")).deleted[0], bot.id);
      await until(() => !fs.existsSync(path.join(harness.home, "agents", "sessions", session)), "Its conversation stayed.", 15000, 100);
      const left = fs.existsSync(path.join(harness.home, "run", "bots-left.json")) ? readJSON(path.join(harness.home, "run", "bots-left.json")).left : [];
      assert.notEqual(left.find(each => each.id === bot.id)?.conversation, true, "its conversation isn't left to go later");
    } catch (error) {
      throw new Error([error.message, harness.log()].join("\n"), { cause: error });
    } finally {
      await harness.close();
    }
  });
}

// A bot brought over from another app keeps its skills for itself, whichever agent runs it.
for (const [name, providerID, id, scripted] of agents) {
  test(`bots brought over have their own skills on ${name}, told a line each`, { timeout: 120000 }, async () => {
    const harness = await scripted({});
    try {
      write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
      write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
      write(path.join(harness.home, "box", "opencode.json"), "{}\n");
      if (providerID === codex) write(path.join(harness.root, ".codex", "models_cache.json"), JSON.stringify({ models: [{ slug: id, display_name: "GPT Test", visibility: "list", priority: 0 }] }));
      // Two bots there with a skill of the same name but other words, and one of that name here.
      const skill = (description, body) => `---\nname: garden-notes\ndescription: ${description}\n---\n${body}`;
      const source = path.join(path.dirname(harness.home), "old-bots");
      fs.cpSync(new URL("./fixtures/bot-import/hermes", import.meta.url), source, { recursive: true });
      write(path.join(source, "profiles", "second", "SOUL.md"), "Look after the shed.");
      write(path.join(source, "profiles", "second", "skills", "garden-notes", "SKILL.md"), skill("Shed notes " + "x".repeat(400), "Sort by shelf."));
      const yours = path.join(harness.home, "config", "opencode", "skills", "garden-notes", "SKILL.md");
      write(yours, skill("Yours", "Your own words."));
      const listener = await harness.start();
      const ask = async (method, route, body) => {
        const answer = await request(listener, method, route, body, headers, 45000);
        assert.ok(answer.status < 300, `${route}: ${answer.text}`);
        return answer.json;
      };
      await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).models?.some(each => each.providerID === providerID && each.id === id),
        `${name}'s model was never offered.`, 45000, 250);
      const bring = async decision => {
        const preview = await ask("POST", "kuvo/bot-import/preview", { source: "hermes", path: source });
        await ask("POST", "kuvo/bot-import/apply", { token: preview.token, bots: preview.bots.map(bot => ({ key: bot.key, decision })) });
        const run = await until(async () => { const { run } = await ask("GET", "kuvo/bot-import/run"); return run?.state === "done" && run; }, "The import never ended.", 60000, 100);
        await ask("POST", "kuvo/bot-import/run/done", {});
        return run.bots;
      };
      const brought = await bring("import");
      assert.deepEqual(brought.map(bot => bot.state), ["imported", "imported"], JSON.stringify(brought));
      const bots = (await ask("GET", "kuvo/bots")).bots;
      const [first, second] = brought.map(row => {
        const bot = bots.find(bot => bot.id === row.botId);
        assert.equal(bot.model.providerID, providerID);
        return { ...bot, file: skill => path.join(harness.home, "bots", bot.id, "skills", skill, "SKILL.md") };
      });
      assert.match(fs.readFileSync(first.file("garden-notes"), "utf8"), /Sort notes by plant/);
      assert.match(fs.readFileSync(second.file("garden-notes"), "utf8"), /Sort by shelf/);
      assert.match(fs.readFileSync(yours, "utf8"), /Your own words/);

      // What its agent read for a message: its instructions with it.
      const told = async (bot, text) => {
        const [heard, turns] = [harness.heard().length, keptRows(harness.home, bot.session).filter(row => row.type === "idle").length];
        await harness.prompt(bot.session, text);
        await harness.idles(bot.session, turns + 1);
        return JSON.stringify(harness.heard().slice(heard));
      };
      const inside = text => JSON.stringify(text).slice(1, -1);
      const line = (bot, skill, about) => inside(`- ${skill}: ${about} (${bot.file(skill)})`);
      const one = await told(first, "Sort the notes");
      assert.ok(one.includes(line(first, "garden-notes", "Organize garden notes")), one.slice(0, 3000));
      assert.ok(one.includes(line(first, "garden-script", "Garden report")));
      assert.ok(!one.includes(inside(second.file("garden-notes"))), "it was told of the other bot's");
      const other = await told(second, "Sort the shed");
      assert.ok(other.includes(line(second, "garden-notes", "Shed notes " + "x".repeat(148) + "…")), other.slice(0, 3000));
      assert.ok(!other.includes(inside(first.file("garden-notes"))));

      if (providerID === claude) {
        // Asked before everything, it still reads its own.
        const saved = harness.saved(first.session);
        saved.permissions.push({ action: "read", resource: "*", effect: "ask" });
        write(path.join(harness.home, "agents", "sessions", first.session, "session.json"), JSON.stringify(saved));
        harness.script("Read your skill", [
          canUse("r1", "Read", { file_path: first.file("garden-notes") }, "toolu_1"), { reply: "r1" },
          toolResult("toolu_1", "Sort notes by plant."), result(["$UUID"]),
        ]);
        await told(first, "Read your skill");
        const answer = harness.heard().find(line => line.type === "control_response" && line.response?.request_id === "r1");
        assert.equal(answer?.response.response.behavior, "allow", "it was asked about");
        assert.deepEqual(await harness.permissions(first.session), []);
      }

      // One added by hand is told with the next message, and one that's gone no longer is.
      fs.rmSync(path.dirname(first.file("garden-script")), { recursive: true });
      write(first.file("compost"), "---\nname: compost\ndescription: Turn the heap\n---\nTurn it.");
      const next = await told(first, "And the compost");
      assert.ok(next.includes(line(first, "compost", "Turn the heap")), next.slice(0, 3000));
      assert.ok(!next.includes(inside(first.file("garden-script"))));

      // Brought over again: what it came with is as it is there now, what was added stays.
      write(path.join(source, "SOUL.md"), "Review garden notes twice.");
      write(path.join(source, "skills", "plain", "SKILL.md"), skill("Organize them again", "Sort notes by bed."));
      // (One that just ended its turn is refused until its work is seen to be over.)
      const again = await until(async () => { const rows = await bring("update"); return rows.every(bot => bot.state === "updated") && rows; }, "It never took the update.", 30000, 250);
      assert.deepEqual(again.map(bot => [bot.botId, bot.state]), brought.map(bot => [bot.botId, "updated"]), JSON.stringify(again));
      assert.match(fs.readFileSync(first.file("garden-notes"), "utf8"), /Sort notes by bed/);
      assert.ok(fs.existsSync(first.file("compost")) && fs.existsSync(first.file("garden-script")));
      assert.ok((await told(first, "Once more")).includes(line(first, "garden-notes", "Organize them again")));
    } catch (error) {
      throw new Error([error.message, harness.log()].join("\n"), { cause: error });
    } finally {
      await harness.close();
    }
  });
}

test("Create Bot starts the saved job once, even when retried", { timeout: 120000 }, async () => {
  const harness = await scriptedClaude({});
  try {
    write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    const listener = await harness.start();
    const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
    const make = body => ask("POST", "kuvo/bots", { model: { providerID: claude, id: "opus" }, startJob: true, ...body });
    const details = "Watch the build.\n\n" + "Check each failure and report the first failing step.\n".repeat(12).trim();
    const body = { name: "Scout", job: { details }, request: "create-scout" };
    const refused = await make({ ...body, name: "" });
    assert.equal(refused.status, 400);
    const [made, retry] = await Promise.all([make(body), make(body)]);
    assert.equal(made.status, 201, made.text);
    const { bot, firstMessage } = made.json;
    assert.equal(retry.json.bot.id, bot.id);
    assert.equal(bot.jobDetails, details);
    assert.equal(firstMessage, null);
    assert.equal((await make(body)).json.bot.id, bot.id);
    assert.equal(harness.saved(bot.session).metadata.kuvo.approval, "fullAccess");
    const rows = await harness.idles(bot.session);
    assert.deepEqual(rows.filter(row => ["user", "synthetic"].includes(row.type)).map(row => row.text), [details]);
    assert.equal(harness.heard().filter(row => row.type === "user" && JSON.stringify(row).includes("Watch the build.")).length, 1);

    const empty = await make({ name: "Blank", job: { details: "   " } });
    assert.equal(empty.status, 201, empty.text);
    assert.equal(empty.json.firstMessage, null);
    assert.equal(empty.json.bot.jobDetails, "");
    await harness.idles(empty.json.bot.session);
    assert.deepEqual(harness.kept(empty.json.bot.session).filter(row => ["user", "synthetic"].includes(row.type)).map(row => row.type), ["synthetic"]);
  } finally {
    await harness.close();
  }
});

// New Bot's name can be left out: it's called after its job, and asked to name itself until it does.
test("a bot made without a name is called after its job and asked to name itself", { timeout: 120000 }, async () => {
  const harness = await scriptedClaude({});
  try {
    seedCatalog(harness.home);
    write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    const listener = await harness.start();
    const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
    const model = { providerID: claude, id: "opus" };
    await until(async () => (await ask("GET", "kuvo/models/offered")).json?.models?.some(each => each.providerID === model.providerID && each.id === model.id),
      "Claude Code's model was never offered.", 45000);
    const { unnamed } = JSON.parse(fs.readFileSync(words, "utf8"));
    const told = bot => readJSON(path.join(harness.home, "agents", "sessions", bot.session, "agent.json")).kuvoInstructions["kuvo.bot"];
    const details = "Watch new bug reports in the website project";

    const made = await ask("POST", "kuvo/bots", { model, job: { details }, request: "nameless-one" });
    assert.equal(made.status, 201, made.text);
    const { bot, firstMessage } = made.json;
    assert.equal(bot.name, "Watch new bug reports");
    assert.equal(bot.jobDetails, details);
    assert.ok(firstMessage.startsWith(details), "its first message is the client's to send");
    assert.ok(told(bot).includes(unnamed));
    assert.deepEqual(harness.heard().filter(row => row.type === "user"), [], "it was told something already");
    assert.equal((await ask("POST", "kuvo/bots", { model, job: { details }, request: "nameless-one" })).json.bot.id, bot.id);
    // Another with the same words is told apart, and an empty name is still refused.
    const second = await ask("POST", "kuvo/bots", { model, job: { details } });
    assert.equal(second.json.bot.name, "Watch new bug reports 2");
    assert.equal((await ask("POST", "kuvo/bots", { name: "", model, job: { details } })).status, 400);
    // So are those made at the same moment.
    const atOnce = await Promise.all([1, 2, 3].map(() => ask("POST", "kuvo/bots", { model, job: { details: "Read the build logs" } })));
    assert.deepEqual(atOnce.map(each => each.json.bot?.name).sort(), ["Read the build logs", "Read the build logs 2", "Read the build logs 3"]);

    // One whose agent never gets to name itself (its first turn fails) keeps that name, after a
    // restart too, and is yours to rename.
    const silent = (await ask("POST", "kuvo/bots", { model, job: { details: "Sort the photos by year, then by place" } })).json.bot;
    harness.stopsAsItStarts("Claude Code couldn't reach its service", { repeat: true });
    await harness.prompt(silent.session, "Sort the photos by year, then by place");
    await harness.idles(silent.session);
    fs.rmSync(path.join(harness.env.HOME, "claude-start.json"), { force: true });
    const named = async id => (await ask("GET", "kuvo/bots")).json.bots.find(each => each.id === id)?.name;
    assert.equal(await named(silent.id), "Sort the photos by year");
    assert.ok(told(silent).includes(unnamed), "it's still asked, for its next turn");
    assert.equal((await ask("PATCH", `kuvo/bots/${silent.id}`, { name: "Photo sorter" })).status, 200);
    assert.equal(await named(silent.id), "Photo sorter");
    await until(() => !told(silent).includes(unnamed), "It's asked to name itself over your name.", 15000, 100);

    // An app from before always sends a name, and starts the job itself: nothing asks it for one.
    const before = await ask("POST", "kuvo/bots", { name: "Scout", model, startJob: true, job: { details } });
    assert.equal(before.status, 201, before.text);
    assert.deepEqual([before.json.bot.name, before.json.firstMessage], ["Scout", null]);
    assert.ok(!told(before.json.bot).includes(unnamed));

    // Once it has a name, it isn't asked again.
    assert.equal((await ask("PATCH", `kuvo/bots/${bot.id}`, { name: "Bug watch" })).status, 200);
    await until(() => told(bot).includes("Bug watch") && !told(bot).includes(unnamed), "It's still asked to name itself.", 15000, 100);

    // A suggestion has a name to be called by.
    const template = await ask("POST", "kuvo/bots", { model, template: fixtureAgent.id });
    assert.equal(template.status, 201, template.text);
    assert.equal(template.json.bot.name, fixtureAgent.title);
    assert.ok(!told(template.json.bot).includes(unnamed));
  } finally {
    await harness.close();
  }
});

// New Bot's typed field is authoritative even after a suggestion was picked.
test("New Bot saves the edited job and clears a suggestion's personality", {
  timeout: 120000
}, async () => {
  const harness = await scriptedClaude({});
  try {
    seedCatalog(harness.home);
    write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    const listener = await harness.start();
    const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
    const model = { providerID: claude, id: "opus" };
    const templates = await ask("GET", "kuvo/bots/templates");
    assert.equal(templates.status, 200, templates.text);
    const template = templates.json.templates.find(each => each.id === fixtureAgent.id);
    assert.equal(template.instructions, fixtureAgent.instructions);
    assert.equal(template.personality, fixtureAgent.personality);
    await until(async () => (await ask("GET", "kuvo/models/offered")).json?.models?.some(each => each.providerID === model.providerID && each.id === model.id),
      "Claude Code's model was never offered.", 45000);
    for (const job of [{ details: "x".repeat(8001) }, { line: "x".repeat(201) }]) {
      const refused = await ask("POST", "kuvo/bots", { name: "Too long", model, job });
      assert.equal(refused.status, 400, refused.text);
    }
    assert.ok(!(await ask("GET", "kuvo/bots")).json.bots.some(each => each.name === "Too long"));
    const details = "Watch the build.\nTell me when it fails.";
    const pick = { name: "Scout", model, template: template.id, personality: null, job: { details }, request: "scout-draft" };
    const made = await ask("POST", "kuvo/bots", pick);
    assert.equal(made.status, 201, made.text);
    const { bot, firstMessage } = made.json;
    assert.equal(bot.job, "Watch the build");
    assert.equal(bot.jobDetails, details);
    assert.equal(bot.personality, undefined);
    assert.ok(firstMessage.startsWith(details), firstMessage);
    assert.ok(!firstMessage.includes(template.instructions));
    const replay = await ask("POST", "kuvo/bots", pick);
    assert.equal(replay.json.bot.id, bot.id);
    assert.equal(replay.json.firstMessage, firstMessage);
    const listed = (await ask("GET", "kuvo/bots")).json.bots.find(each => each.id === bot.id);
    assert.equal(listed.jobDetails, details);
    assert.equal(listed.personality, undefined);
    const folder = path.join(harness.home, "bots", bot.id);
    assert.equal(readJSON(path.join(folder, "job.json")).details, details);
    assert.equal(readJSON(path.join(folder, "bot.json")).job, bot.job);
    const instructions = readJSON(path.join(harness.home, "agents", "sessions", bot.session, "agent.json")).kuvoInstructions["kuvo.bot"];
    assert.ok(instructions.includes(details));
    assert.ok(!instructions.includes(template.instructions));
    assert.ok(!instructions.includes("Your personality: Straight Shooter."));

    const inherited = await ask("POST", "kuvo/bots", { name: fixtureAgent.title, model, template: template.id });
    assert.equal(inherited.status, 201, inherited.text);
    assert.equal(inherited.json.bot.personality, template.personality);
    assert.ok(inherited.json.firstMessage.includes(template.instructions));

    const plain = await ask("POST", "kuvo/bots", { name: "Reader", model, job: "Read the build logs." });
    assert.equal(plain.status, 201, plain.text);
    assert.equal(plain.json.bot.jobDetails, "Read the build logs.");
    assert.ok(plain.json.firstMessage.startsWith("Read the build logs."));

    const cleared = await ask("POST", "kuvo/bots", { name: "Blank", model, template: template.id, job: { details: "" } });
    assert.equal(cleared.status, 201, cleared.text);
    assert.equal(cleared.json.bot.job, "");
    assert.equal(cleared.json.bot.jobDetails, "");
    assert.equal(cleared.json.firstMessage, null);
  } finally {
    await harness.close();
  }
});

// New Bot's effort: the bot is made at one of its model's own, and its first turn runs at it.
test("Create Bot starts its first turn at the effort picked, and none its model lacks", { timeout: 120000 }, async () => {
  const harness = await scriptedCodex();
  try {
    seedCatalog(harness.home);
    const id = "gpt-test";
    write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    write(path.join(harness.root, ".codex", "models_cache.json"), JSON.stringify({ models: [{ slug: id, display_name: "GPT Test", visibility: "list", priority: 0 }] }));
    const listener = await harness.start();
    const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
    await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(each => each.providerID === codex && each.id === id),
      "Codex's model was never offered.", 45000, 250);
    const make = (name, model, details) => ask("POST", "kuvo/bots", { name, model, startJob: true, job: { details }, request: `effort-${name.toLowerCase()}` });
    const firstTurn = async (bot, details) => {
      await harness.idles(bot.session);
      const turn = harness.sent("turn/start").find(turn => turn.params.input?.some(part => part.text?.includes(details)));
      assert.ok(turn, JSON.stringify(harness.sent("turn/start")));
      return turn.params;
    };

    // Default: the model's own, nothing asked of it.
    const plain = await make("Plain", { providerID: codex, id }, "Read the logs.");
    assert.equal(plain.status, 201, plain.text);
    assert.deepEqual(plain.json.bot.model, { providerID: codex, id });
    assert.equal((await firstTurn(plain.json.bot, "Read the logs.")).effort, undefined);

    // One its model lacks isn't made, once Codex has said its efforts (low, high).
    let refused;
    await until(async () => /no “max” effort/.test((refused = await make("Strained", { providerID: codex, id, variant: "max" }, "Never started.")).json?.message ?? ""),
      () => `An effort its model lacks wasn't refused: ${refused?.text}`, 30000, 250);
    assert.equal(refused.status, 400, refused.text);
    assert.ok(!(await ask("GET", "kuvo/bots")).json.bots.some(each => each.name === "Strained"), "nothing made");

    const made = await make("Watchman", { providerID: codex, id, variant: "high" }, "Watch the build.");
    assert.equal(made.status, 201, made.text);
    assert.deepEqual(made.json.bot.model, { providerID: codex, id, variant: "high" });
    assert.equal((await firstTurn(made.json.bot, "Watch the build.")).effort, "high");

    // A catalog pick installs the same scope, but starts the edited job only on explicit opt-in.
    const pick = {
      template: fixtureAgent.id, name: "Gardener", request: "my-garden",
      model: { providerID: codex, id, variant: "high" }, startJob: true,
      job: { line: "Count flowers", details: "Count the daffodils." },
    };
    const bad = await ask("POST", "kuvo/bots", { ...pick, model: { ...pick.model, variant: "max" } });
    assert.equal(bad.status, 400, bad.text);
    assert.match(bad.json.message, /no “max” effort/);
    assert.ok(!(await ask("GET", "kuvo/bots")).json.bots.some(bot => bot.name === pick.name));
    const created = await ask("POST", "kuvo/bots", pick);
    assert.equal(created.status, 201, created.text);
    const garden = created.json.bot;
    assert.deepEqual(garden.model, pick.model);
    assert.equal(garden.name, pick.name);
    assert.equal(garden.job, pick.job.line);
    assert.equal(garden.jobDetails, pick.job.details);
    assert.equal(readJSON(path.join(harness.home, "bots", garden.id, "workspace", ".kuvo-marketplace.json")).agent, pick.template);
    assert.equal(created.json.firstMessage, null);
    const retry = await ask("POST", "kuvo/bots", pick);
    assert.equal(retry.json.bot.id, garden.id);
    assert.equal(retry.json.firstMessage, null);
    assert.equal((await firstTurn(garden, pick.job.details)).effort, "high");
    const rows = await harness.idles(garden.session);
    assert.deepEqual(rows.filter(row => ["user", "synthetic"].includes(row.type)).map(row => row.text), [pick.job.details]);
    const edited = await ask("PATCH", `kuvo/bots/${garden.id}`, { effort: "low" });
    assert.equal(edited.status, 200, edited.text);
    assert.equal(edited.json.bot.model.variant, "low");
    assert.equal((await ask("PATCH", `kuvo/bots/${garden.id}`, { effort: "max" })).status, 400);
  } catch (error) {
    throw new Error([error.message, harness.log()].join("\n"), { cause: error });
  } finally {
    await harness.close();
  }
});

test("a bot saved in Plan runs normally without rewriting its saved mode", {timeout: 90000}, async () => {
  const harness = await scriptedCodex();
  try {
    const id = "gpt-test";
    write(path.join(harness.home,"bin","bot-words.json"), fs.readFileSync(words));
    write(path.join(harness.home, "run", "welcomed.json"), '{"formatVersion":1}\n');
    write(path.join(harness.root,".codex","models_cache.json"),JSON.stringify({models:[{slug:id,display_name:"GPT Test",visibility:"list",priority:0}]}));
    const listener = await harness.start();
    const ask = (method,route,body) => request(listener,method,route,body,headers,45000);
    const made = await ask("POST","kuvo/bots",{name:"Scout",model:{providerID:codex,id},request:"plan-bot"});
    assert.equal(made.status,201,made.text);
    const bot = made.json.bot;
    await harness.idles(bot.session);
    await harness.stop();
    const sessionFile = path.join(harness.home,"agents","sessions",bot.session,"session.json");
    const botFile = path.join(harness.home,"bots",bot.id,"bot.json");
    write(sessionFile,JSON.stringify({...readJSON(sessionFile),agent:"plan"}));
    write(botFile,JSON.stringify({...readJSON(botFile),mode:"plan"}));
    await harness.start();
    await harness.prompt(bot.session,"Do normal work");
    await harness.idles(bot.session,2);
    const turn = harness.sent("turn/start").find(turn=>turn.params.input?.some(part=>part.text?.includes("Do normal work")));
    assert.ok(turn,JSON.stringify(harness.sent("turn/start")));
    assert.equal(turn.params.collaborationMode.mode,"default");
    assert.equal(readJSON(sessionFile).agent,"plan");
    assert.equal(readJSON(botFile).mode,"plan");
  } finally { await harness.close(); }
});
