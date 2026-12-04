// Add Agent in the Marketplace (`kuvo/marketplace/agents/<id>/options` and `…/add`): what adding
// one offers here (the models that run here, its routines, each off), and the bot it makes, once
// for a request: its name and job from the catalog, its model, its scope and its routines.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { offShape } from "./match.mjs";

const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

test("Add Agent offers the models that run here and makes its bot once, with its job, scope and a paused routine", { timeout: 90000 }, async t => {
  // (Its bot's conversation is a coding agent's: the scripted Grok's.)
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab");
  const { home } = lab;
  write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
  write(path.join(home, "box", "opencode.json"), "{}\n");
  const ready = await lab.start().ready();
  const ask = (method, route, body) => request(ready, method, route, body, { "x-kuvo-from": "app" });
  const agent = "kuvo/marketplace/agents/coding-reviewer";

  const details = await ask("GET", agent);
  assert.equal(details.status, 200, details.text);
  const here = details.json.computers[0].key;
  const options = await ask("GET", `${agent}/options?computer=${encodeURIComponent(here)}`);
  assert.equal(options.status, 200, options.text);
  // (Grok's, as this box offers it: its own list, or its default until it has listed them.)
  const offered = options.json.models.find(each => each.providerID === "grok-cli");
  assert.ok(offered, JSON.stringify(options.json.models));
  const model = { providerID: offered.providerID, id: offered.id };
  assert.ok(options.json.models.every(each => each.providerID !== "auto" && !each.retiring && !each.hidden));
  assert.deepEqual(options.json.missing, []);
  assert.deepEqual(options.json.routines.map(each => [each.id, each.enabled]), [["weekly", false]]);
  assert.equal(options.json.blocked, undefined);

  const body = { computer: here, version: "1.0.0", request: "stable-marketplace-request", model };
  const refusals = [
    [{ ...body, request: "another-marketplace-request", routines: ["nightly"] }, 400],
    [{ ...body, request: "another-marketplace-request", version: "0.9.0" }, 409],
    [{ ...body, request: "another-marketplace-request", model: { providerID: "grok-cli", id: "not-here" } }, 422],
  ];
  for (const [given, status] of refusals) {
    const refused = await ask("POST", `${agent}/add`, given);
    assert.equal(refused.status, status, `${JSON.stringify(given)}: ${refused.text}`);
  }
  assert.ok(!fs.existsSync(path.join(home, "bots")) || fs.readdirSync(path.join(home, "bots")).every(name => !name.startsWith("bot_")), "nothing was made for those");

  const made = await ask("POST", `${agent}/add`, body);
  assert.equal(made.status, 201, made.text);
  const { bot } = made.json;
  assert.equal(made.json.firstMessage, null);
  assert.equal(bot.name, "Coding Reviewer");
  assert.deepEqual(bot.model, model);
  assert.equal(bot.job, "Review changes for regressions and summarize findings for the author.");
  assert.equal(bot.paused, true, "its routine waits until you turn it on");
  const folder = path.join(home, "bots", bot.id);
  const wakes = fs.readdirSync(path.join(folder, "wakes"));
  assert.equal(wakes.length, 1);
  assert.match(wakes[0], /^\d+-[0-9a-f]{16}-1w$/);
  assert.equal(fs.readFileSync(path.join(folder, "summaries", wakes[0].split("-")[1]), "utf8"), "Check for changes awaiting review");
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(folder, "workspace", ".kuvo-marketplace.json"), "utf8")),
    { agent: "coding-reviewer", version: "1.0.0", request: body.request, apps: [], skills: ["review-changes"] });
  // Told who it is and what it does, in Kuvo Code's instructions for its conversation.
  const session = fs.readFileSync(path.join(folder, "session"), "utf8").trim();
  const kept = path.join(home, "agents", "sessions", session, "agent.json");
  const told = fs.existsSync(kept) ? JSON.parse(fs.readFileSync(kept, "utf8")).kuvoInstructions?.["kuvo.bot"] ?? "" : "";
  assert.match(told, /Review a selected diff/);

  // The same request again: the same bot, made once.
  const again = await ask("POST", `${agent}/add`, body);
  assert.equal(again.status, 201, again.text);
  assert.equal(again.json.bot.id, bot.id);
  assert.equal(fs.readdirSync(path.join(home, "bots")).filter(name => name.startsWith("bot_")).length, 1);
});

// Two real residents: the member asks the main to keep the agent's skills and make the bot
// there, and reads the main's offered models and installed bot through peer mail.
test("Marketplace can add an agent on another computer", { timeout: 120000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true, presenceEvents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  for (const { home } of [studio, lab]) {
    write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
    write(path.join(home, "box", "opencode.json"), "{}\n");
  }
  const primary = studio.connect(await studio.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const app = { "x-kuvo-from": "app" };
  const agent = "kuvo/marketplace/agents/coding-reviewer";
  const key = setup.you.key;
  await until(async () => {
    const details = await member("GET", agent, undefined, app);
    assert.equal(details.status, 200, details.text);
    return details.json.computers.find(c => c.key === key)?.available;
  }, "Lab never heard of Studio's Marketplace.", 30000);
  const far = await member("GET", `${agent}/options?computer=${encodeURIComponent(key)}`, undefined, app);
  assert.equal(far.status, 200, far.text);
  const own = await primary("GET", `${agent}/options?computer=${encodeURIComponent(key)}`, undefined, app);
  assert.equal(own.status, 200, own.text);
  assert.deepEqual(far.json, own.json);
  const offered = far.json.models.find(each => each.providerID === "grok-cli");
  assert.ok(offered, JSON.stringify(far.json.models));
  const model = { providerID: offered.providerID, id: offered.id };
  const body = { computer: key, version: "1.0.0", request: "remote-marketplace-request", model };
  const refused = await member("POST", `${agent}/add`, {
    ...body, request: "remote-marketplace-refusal", model: { providerID: model.providerID, id: "not-here" },
  }, app);
  assert.equal(refused.status, 422, refused.text);
  assert.equal(refused.json.message, "Choose a model and account available on this computer.");
  const made = await member("POST", `${agent}/add`, body, app);
  assert.equal(made.status, 201, made.text);
  assert.equal(made.json.bot.name, "Coding Reviewer");
  assert.deepEqual(made.json.bot.model, model);
  const id = made.json.bot.id;
  const folder = path.join(studio.home, "bots", id);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(folder, "workspace", ".kuvo-marketplace.json"), "utf8")),
    { agent: "coding-reviewer", version: "1.0.0", request: body.request, apps: [], skills: ["review-changes"] });
  const again = await member("POST", `${agent}/add`, body, app);
  assert.equal(again.status, 201, again.text);
  assert.equal(again.json.bot.id, id);
  assert.equal(fs.readdirSync(path.join(studio.home, "bots")).filter(name => name.startsWith("bot_")).length, 1);
  assert.ok(!fs.existsSync(path.join(lab.home, "bots")) || fs.readdirSync(path.join(lab.home, "bots")).every(name => !name.startsWith("bot_")));
  const listed = await until(async () => {
    const details = await member("GET", agent, undefined, app);
    assert.equal(details.status, 200, details.text);
    return details.json.bots.find(bot => bot.id === id);
  }, "Lab never listed the installed agent on Studio.", 30000);
  assert.deepEqual(listed, { id, name: "Coding Reviewer", computer: key });
  // The skill kept by Studio travels back in the signed shared state before Lab can use it.
  await until(async () => {
    const skill = await member("GET", "kuvo/marketplace/skills/review-changes", undefined, app);
    assert.equal(skill.status, 200, skill.text);
    return skill.json.installed === true;
  }, "Lab did not receive the required skill from Studio.", 30000);

  const labKey = (await member("GET", "kuvo/setup")).json.you.key;
  await until(async () => {
    const details = await primary("GET", agent, undefined, app);
    return details.json.computers.find(c => c.key === labKey)?.available;
  }, "Studio never heard of Lab's Marketplace.", 30000);
  const otherOptions = await primary("GET", `${agent}/options?computer=${encodeURIComponent(labKey)}`, undefined, app);
  assert.equal(otherOptions.status, 200, otherOptions.text);
  const otherModel = otherOptions.json.models.find(each => each.providerID === "grok-cli");
  assert.ok(otherModel, JSON.stringify(otherOptions.json.models));
  const otherBody = { ...body, computer: labKey, request: "remote-marketplace-agent-on-lab", model: { providerID: otherModel.providerID, id: otherModel.id } };
  const other = await primary("POST", `${agent}/add`, otherBody, app);
  assert.equal(other.status, 201, other.text);
  assert.notEqual(other.json.bot.id, id);
  assert.equal(fs.readdirSync(path.join(lab.home, "bots")).filter(name => name.startsWith("bot_")).length, 1);
  assert.equal(JSON.parse(fs.readFileSync(path.join(lab.home, "bots", other.json.bot.id, "workspace", ".kuvo-marketplace.json"), "utf8")).request, otherBody.request);
});

// Two computers with the same server name, and a catalog app of that name too. The
// computer-qualified IDs must survive listing from either computer and route removal to the owner.
test("Integrations lists commands from both computers and removes only the chosen row", { skip: boxBinary().typescript, timeout: 120000 }, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  const seed = { mcp: { servers: { github: { type: "local", command: ["fixture-tool"], disabled: true } } } };
  for (const { home } of [studio, lab]) {
    write(path.join(home, "box", "opencode.json"), JSON.stringify(seed));
  }
  write(path.join(studio.home, "box", "opencode.json"), JSON.stringify({ mcp: { servers: {
    ...seed.mcp.servers,
    "private-link": { type: "remote", url: "https://fixture-user:fixture-password@private.invalid/fixture-path?key=fixture-query#fixture-fragment",
      headers: { "X-Key": "fixture-header" }, disabled: true },
  } } }));
  const primary = studio.connect(await studio.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.setup), "The main computer did not claim a relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const member = lab.connect(await lab.start().ready());
  const app = { "x-kuvo-from": "app" };
  const studioKey = setup.you.key;
  const labKey = (await member("GET", "kuvo/setup")).json.you.key;
  const browse = "kuvo/marketplace";
  const area = await until(async () => {
    const listed = await member("GET", browse, undefined, app);
    assert.equal(listed.status, 200, listed.text);
    const apps = listed.json.areas.find(a => a.id === "apps");
    return apps.items.filter(i => i.server === "github").length === 2 && apps.items.some(i => i.server === "private-link") && apps;
  }, "Lab did not gather Studio's local integration.", 30000);
  const rows = area.items.filter(i => i.server === "github");
  const expected = [
    [`local:${studioKey}:github`, studioKey, "Studio", "off", true],
    [`local:${labKey}:github`, labKey, "Lab", "off", true],
  ].sort();
  assert.deepEqual(rows.map(r => [r.id, r.computer, r.computerName, r.connection, r.added]).sort(), expected);
  assert.equal(area.items.find(i => i.id === "github").kind, "web");
  assert.equal(area.items.find(i => i.id === "github").added, false);
  const privateLink = area.items.find(i => i.server === "private-link");
  assert.equal(privateLink.computer, studioKey);
  assert.equal(privateLink.address, "https://private.invalid");
  for (const secret of ["fixture-user", "fixture-password", "fixture-path", "fixture-query", "fixture-fragment", "fixture-header"]) {
    assert.ok(!JSON.stringify(privateLink).includes(secret));
  }
  const removedLink = await member("DELETE", `${browse}/apps/${encodeURIComponent(privateLink.id)}`, undefined, app);
  assert.equal(removedLink.status, 200, removedLink.text);
  const filtered = await member("GET", browse + "?added=true", undefined, app);
  assert.equal(filtered.status, 200, filtered.text);
  assert.deepEqual(filtered.json.areas[0].items.map(r => r.id).sort(), rows.map(r => r.id).sort());
  assert.equal(filtered.json.areas[0].filteredLine, "2 added integrations");
  assert.equal(offShape("GET", browse, filtered), null);
  const removed = await member("DELETE", `${browse}/apps/${encodeURIComponent(`local:${studioKey}:github`)}`, undefined, app);
  assert.equal(removed.status, 200, removed.text);
  const after = await member("GET", browse + "?added=true", undefined, app);
  assert.equal(after.status, 200, after.text);
  assert.deepEqual(after.json.areas[0].items.map(r => r.id), [`local:${labKey}:github`]);
  const added = await member("POST", `${browse}/apps/custom`, { input: "fixture-tool --read-only", title: "Remote Tool", computer: studioKey }, app);
  assert.equal(added.status, 200, added.text);
  assert.equal(added.json.id, `local:${studioKey}:Remote-Tool`);
  assert.equal(added.json.computer, studioKey);
  assert.equal(offShape("POST", `${browse}/apps/custom`, added), null);
  const checked = await member("POST", `${browse}/apps/custom`, { input: "other-tool", title: "Remote Tool", computer: studioKey, check: true }, app);
  assert.equal(checked.status, 200, checked.text);
  assert.equal(checked.json.kind, "local");
  assert.equal(checked.json.title, "Remote Tool");
  assert.equal(checked.json.nameTaken, true);
  assert.equal(checked.json.computer, studioKey);
  assert.equal(offShape("POST", `${browse}/apps/custom`, checked), null);
  const onLab = await member("GET", browse, undefined, app);
  assert.equal(onLab.status, 200, onLab.text);
  const remoteRows = onLab.json.areas[0].items.filter(r => r.server === "Remote-Tool");
  assert.deepEqual(remoteRows.map(r => [r.id, r.computer]), [[added.json.id, studioKey]]);
  const settings = computer => JSON.parse(fs.readFileSync(path.join(computer.home, "box", "kuvo-settings-v1.json"), "utf8"));
  assert.deepEqual(settings(studio).mcp.servers["Remote-Tool"].command, ["fixture-tool", "--read-only"]);
  assert.equal(settings(lab).mcp.servers["Remote-Tool"], undefined);
  const onStudio = await primary("GET", browse, undefined, app);
  assert.equal(onStudio.status, 200, onStudio.text);
  assert.equal(onStudio.json.areas[0].items.find(r => r.id === `local:${studioKey}:github`), undefined);
});
