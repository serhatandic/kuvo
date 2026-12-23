// A setup where one computer hasn't updated yet, on the released program itself
// (KUVO_CONFORMANCE_PREVIOUS_BOX_BIN), and the others have larger skills. Up to beta.67 it can't
// take those: it stays current without them. From beta.68 it takes them all, also one larger than
// what its version adds from GitHub itself. Run it with one of each.
// GitHub, the relay and the sign-in are stand-ins on this computer.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import test from "node:test";
import { boxBinary, readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const app = { "x-kuvo-from": "app" };
const commit = "a".repeat(40);

// One repository: `small`, `large` at the size of a real one (117 files, 2.7 MB), `huge`, over the
// 160 files and 3 MiB every version before 0.8.0 takes from GitHub, and `many`, whose 101 files come
// to so little that an older computer would accept the document they travel in.
function repository() {
  const skill = name => `---\nname: ${name}\ndescription: Test ${name}\n---\n\nFixture.\n`;
  const files = new Map([["skills/small/SKILL.md", Buffer.from(skill("small"))]]);
  const large = Buffer.alloc(114_980, "a");
  large.write(skill("large"));
  files.set("skills/large/SKILL.md", large);
  let left = 2_706_523 - large.length;
  for (let i = 0; i < 116; i++) {
    const size = i === 115 ? left : Math.floor(left / (116 - i));
    files.set(`skills/large/shared/${i}.md`, Buffer.alloc(size, 97 + i % 26));
    left -= size;
  }
  files.set("skills/huge/SKILL.md", Buffer.from(skill("huge")));
  for (let i = 0; i < 200; i++) files.set(`skills/huge/shared/${i}.md`, Buffer.alloc(18_000, 97 + i % 26));
  files.set("skills/many/SKILL.md", Buffer.from(skill("many")));
  for (let i = 0; i < 100; i++) files.set(`skills/many/shared/${i}.md`, Buffer.from("x"));
  return files;
}

async function github(t, files) {
  const server = http.createServer((request, response) => {
    const parts = new URL(request.url, "http://x").pathname.split("/").filter(Boolean).map(decodeURIComponent);
    const json = (status, body) => response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
    if (parts[0] === "repos" && parts[3] === "commits") return json(200, { sha: commit });
    if (parts[0] === "repos" && parts[3] === "git") return json(200, { sha: commit, truncated: false,
      tree: [...files].map(([file, bytes]) => ({ path: file, mode: "100644", type: "blob", size: bytes.length })) });
    if (parts[0] === "repos") return json(200, { default_branch: "main", description: "Fixture" });
    const bytes = files.get(parts.slice(3).join("/"));
    return bytes ? response.writeHead(200).end(bytes) : json(404, { message: "Not Found" });
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => { server.closeAllConnections(); server.close(resolve); }));
  return `http://127.0.0.1:${server.address().port}`;
}

test("a computer that hasn't updated keeps its sign-in and skills, leads, and gets the larger skills once it updates", {
  skip: !process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN && "Supply a released executable in KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.",
  timeout: 600000,
}, async t => {
  const files = repository();
  const hub = await github(t, files);
  const { computer, leases } = await bench(t, { handover: true, presenceEvents: true });
  const env = () => ({
    KUVO_TEST_GITHUB: hub, KUVO_TEST_MARKETPLACE_CATALOG: "http://127.0.0.1:1/index.json",
    KUVO_TEST_PRICE_FEEDS: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_NPM_REGISTRY: "http://127.0.0.1:1",
  });
  const released = boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN);
  const studio = await computer("Studio", undefined, env);
  const lab = await computer("Lab", undefined, env);
  const desk = await computer("Desk", released, env);
  const clock = (box, offset) => write(path.join(box.home, "run/test-setup-clock.json"), JSON.stringify({ offset }));
  for (const box of [studio, lab, desk]) {
    write(path.join(box.home, "box/opencode.json"), "{}");
    clock(box, 0);
  }
  write(path.join(desk.home, "setup-takeover.json"), '{"alwaysOn":true}');

  const link = box => readJSON(path.join(box.home, "run/link.json"));
  const entry = box => link(box).shared.marketplaceInstallations ?? { sequence: 0, value: { apps: [], skills: [] } };
  const skills = box => entry(box).value.skills.map(skill => skill.name).sort();
  const larger = ["large", "huge"];
  const has = (box, ...names) => JSON.stringify(skills(box)) === JSON.stringify([...names].sort());
  const folder = (box, name) => path.join(box.home, "config/opencode/skills", name);
  const complete = (box, name) => [...files].filter(([file]) => file.startsWith(`skills/${name}/`))
    .every(([file, bytes]) => { try { return fs.readFileSync(path.join(box.home, "config/opencode", file)).equals(bytes); } catch { return false; } });
  const state = () => JSON.stringify([studio, lab, desk].map(box => ({ role: link(box).setup?.role, epoch: link(box).setup?.epoch,
    sequence: entry(box).sequence, skills: skills(box), apps: entry(box).value.apps.map(a => a.id), leftOut: entry(box).value.skillsLeftOut })));

  const running = new Map();
  const start = async (box, binary) => {
    const proc = binary ? box.start(binary) : box.start();
    running.set(box, proc);
    return box.connect(await proc.ready());
  };
  const stop = box => running.get(box).stop();
  let onStudio = await start(studio);
  const setup = (await onStudio("GET", "kuvo/setup")).json;
  const join = async box => {
    const invite = await onStudio("POST", "kuvo/computers/add/code", {}, app);
    assert.equal(invite.status, 201);
    await until(() => leases.leaseFor(setup.setup), "Studio never got the lead.");
    const joined = await box.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    return start(box);
  };
  let onLab = await join(lab), onDesk = await join(desk);
  const version = (await onDesk("GET", "kuvo/update")).json.version;
  const takesLarger = Number(/-beta\.(\d+)/.exec(version)?.[1] ?? Infinity) >= 68;
  // What the older computer's list has, of the skills in the setup.
  const theirs = (...names) => takesLarger ? names : ["small"];
  t.diagnostic(`The older computer runs ${version ?? "a build without a version"}, which ${takesLarger ? "takes" : "can't take"} larger skills.`);
  const key = { lab: (await onLab("GET", "kuvo/setup")).json.you.key, desk: (await onDesk("GET", "kuvo/setup")).json.you.key };
  await until(async () => (await onStudio("GET", "kuvo/marketplace", undefined, app)).json?.computers?.filter(c => c.available).length === 3,
    "The computers did not hear of each other.", 30000);

  const install = async (on, name) => {
    const preview = await on("POST", "kuvo/marketplace/skills/preview",
      { from: `https://github.com/fixture/skills/tree/main/skills/${name}` }, app, 30000);
    assert.equal(preview.status, 200, preview.text);
    const saved = await on("POST", "kuvo/marketplace/skills/install", { preview: preview.json.preview }, app, 30000);
    assert.equal(saved.status, 200, saved.text);
  };
  const custom = async (on, title) => {
    const added = await on("POST", "kuvo/marketplace/apps/custom",
      { title, url: `https://${title.toLowerCase()}.example.test/mcp`, auth: "token" }, app, 30000);
    assert.equal(added.status, 200, added.text);
  };
  // Its sign-in is only in its own vault.
  const keeps = async (on, why, { mainAway = false } = {}) => {
    assert.ok(complete(desk, "small"), `Desk's small skill, ${why}: ${state()}`);
    // A released app detail route may require confirmation from the main.
    // Its per-computer connection list reads Desk's own saved sign-in even offline.
    const connections = await on("GET", "kuvo/marketplace/apps/notes/connections", undefined, app);
    assert.equal(connections.status, 200, why);
    assert.deepEqual(connections.json.computers.filter(c => c.state === "connected").map(c => c.key), [key.desk], why);
    if (!mainAway) {
      const details = await on("GET", "kuvo/marketplace/apps/notes", undefined, app);
      assert.equal(details.status, 200, why);
      assert.equal(details.json.connection, "ready", why);
    }
  };

  await custom(onStudio, "Notes");
  await install(onStudio, "small");
  await until(() => complete(desk, "small") && complete(lab, "small"), "The small skill did not reach both.", 30000);
  const token = await onDesk("POST", "kuvo/marketplace/apps/notes/connect", { computer: key.desk, token: "test-fixture-token" }, app);
  assert.equal(token.status, 200);
  await keeps(onDesk, "before any larger skill");

  await t.test("the larger skills reach every computer that can take them, and the older one stays current", async () => {
    for (const name of larger) await install(onStudio, name);
    await until(() => larger.every(name => complete(studio, name) && complete(lab, name)), () => "The larger skills did not reach Lab. " + state(), 60000);
    await custom(onStudio, "Mail");
    await until(() => entry(desk).value.apps.length === 2 && entry(desk).sequence === entry(studio).sequence,
      () => "Desk did not get the new integration. " + state(), 40000);
    const list = theirs("small", ...larger);
    assert.ok(has(desk, ...list), state());
    await until(() => list.every(name => complete(desk, name)), () => "Desk's skills aren't whole. " + state(), 60000);
    await keeps(onDesk, "with a larger skill in the setup");
    await stop(desk);
    onDesk = await start(desk);
    await until(async () => (await onDesk("GET", "kuvo/computers")).json?.computers?.some(c =>
      c.key === setup.you.key && c.reach === "connected"), "Desk did not reconnect to Studio.", 30000);
    await keeps(onDesk, "after restarting with a larger skill in the setup");
  });

  await t.test("the lead goes only to a computer that has the whole library, and the older one loses nothing", async () => {
    // Lab gets the whole of a changed library on its next check-in, and can't lead before that.
    await until(() => entry(lab).sequence === entry(studio).sequence && !entry(lab).value.skillsLeftOut,
      () => "Lab did not get the whole library. " + state(), 60000);
    const epoch = (await onStudio("GET", "kuvo/setup")).json.epoch;
    if (!takesLarger) {
      const refused = await onStudio("POST", "kuvo/setup/handover", { primary: key.desk, epoch }, { "x-kuvo-from": "mac" }, 60000);
      assert.notEqual(refused.status, 202, refused.text);
      assert.equal(link(studio).setup.role, "primary");
    }
    const moved = await onStudio("POST", "kuvo/setup/handover", { primary: key.lab, epoch }, { "x-kuvo-from": "mac" }, 60000);
    assert.equal(moved.status, 202, moved.text);
    for (const box of [studio, lab, desk]) await until(() => link(box).setup.primary === key.lab, () => "The lead did not move. " + state(), 60000);
    // A start reads the library again, and cleans up after anything gone from it.
    await stop(desk);
    onDesk = await start(desk);
    await until(async () => (await onDesk("GET", "kuvo/computers")).json?.computers?.some(c =>
      c.key === key.lab && c.reach === "connected"), "Desk did not reconnect to Lab.", 30000);
    await keeps(onDesk, "after the lead moved");
    assert.ok(larger.every(name => complete(lab, name) && complete(studio, name)), state());
  });

  await t.test("a copy passed on while the main is away is one the older computer can read", async () => {
    await stop(desk);
    await install(onLab, "many");
    await until(() => complete(studio, "many"), () => "The skill with many files did not reach Studio. " + state(), 60000);
    const sequence = entry(lab).sequence;
    await stop(lab);
    onDesk = await start(desk);
    // (One that needs the files as well gets them from Studio, or keeps what it had until the main is back.)
    await until(() => entry(desk).sequence === sequence || (takesLarger && has(desk, "small", ...larger)), () => "Studio did not pass its copy on. " + state(), 40000);
    if (!takesLarger) assert.ok(has(desk, "small"), state());
    const list = await onDesk("GET", "kuvo/marketplace", undefined, app);
    assert.equal(list.status, 200);
    await keeps(onDesk, "with a copy from a member", { mainAway: true });
    // One that takes the files has to have them all before it leads without waiting for them.
    if (takesLarger) {
      onLab = await start(lab);
      await until(() => entry(desk).sequence === sequence && complete(desk, "many"), () => "Desk did not get the skill with many files. " + state(), 60000);
      await stop(lab);
    }
  });

  await t.test("the older computer takes the lead by itself, and the updated ones keep their larger skills", async () => {
    leases.advance(125000);
    for (const box of [studio, lab]) clock(box, 125000);
    const back = leases.disconnect((await onStudio("GET", "kuvo/setup")).json.you.key);
    clock(desk, 125000);
    await until(() => link(desk).setup.role === "primary", () => "Desk did not take over. " + state(), 60000);
    back();
    await until(() => link(studio).setup.primary === key.desk, () => "Studio did not follow Desk. " + state(), 60000);
    await custom(onDesk, "Calendar");
    await until(() => entry(studio).value.apps.length === 3, () => "Studio did not take Desk's change. " + state(), 60000);
    assert.ok(has(studio, "small", ...larger, "many"), state());
    assert.ok([...larger, "many"].every(name => complete(studio, name)), state());
    await keeps(onDesk, "while it leads");
  });

  await t.test("it updates in place: the skills come back to it, and then to everyone", async () => {
    await stop(desk);
    onDesk = await start(desk, boxBinary());
    await until(() => has(desk, "small", ...larger, "many") && [...larger, "many"].every(name => complete(desk, name)),
      () => "Desk did not get the larger skills back. " + state(), 120000);
    await keeps(onDesk, "after its update");
    onLab = await start(lab);
    await until(() => [studio, lab].every(box => entry(box).sequence === entry(desk).sequence && !entry(box).value.skillsLeftOut)
      && larger.every(name => complete(lab, name)), () => "The computers do not agree. " + state(), 90000);
    assert.deepEqual(entry(lab).value, entry(desk).value);
    assert.deepEqual(entry(studio).value, entry(desk).value);
  });
});
