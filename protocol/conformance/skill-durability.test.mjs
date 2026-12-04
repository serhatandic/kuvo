// A real resident restarts with the filesystem states left at skill move boundaries.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const opts = { timeout: 45000, skip: boxBinary().typescript && "The frozen reference has no skill move recovery." };
const app = {"x-kuvo-from": "app"};

test("a restart settles a managed skill swap and a previously published archive copy", opts, async t => {
  const {computer} = await bench(t);
  const here = await computer("SkillDurability");
  write(path.join(here.home, "box", "kuvo-settings-v1.json"), "{}");
  const name = "archive-durability";
  const source = path.join(here.home, "config", "opencode", "skills", name);
  const doc = "---\nname: archive-durability\ndescription: Keep files\n---\nInstructions.\n";
  write(path.join(source, "SKILL.md"), doc);
  write(path.join(source, "support.txt"), "Keep this too");
  let resident = here.start();
  let ready = await resident.ready();
  const ask = (method, route, body) => request(ready, method, route, body, app);

  const created = await ask("POST", "kuvo/marketplace/skills/create", {
    name: "swap-durability", description: "Test package", instructions: "Remember this.",
  });
  assert.equal(created.status, 200, created.text);
  assert.deepEqual(created.json.problems, []);
  const skills = path.join(here.home, "config", "opencode", "skills");
  const target = path.join(skills, "swap-durability");
  const old = fs.readFileSync(path.join(target, "SKILL.md"), "utf8");
  const marker = fs.readFileSync(path.join(target, ".kuvo-marketplace.json"), "utf8");
  const prior = path.join(skills, ".swap-durability.kuvo-before");
  const staged = path.join(skills, ".swap-durability.kuvo-next");

  const before = await ask("GET", "kuvo/marketplace/skills/" + name);
  assert.equal(before.status, 200, before.text);
  const removed = await ask("DELETE", "kuvo/marketplace/skills/" + name, {was: before.json.revision});
  assert.equal(removed.status, 200, removed.text);
  assert.deepEqual(removed.json.problems, []);
  const listed = await ask("GET", "kuvo/marketplace");
  const entry = listed.json.areas[2].here.deleted.items.find(item => item.title === name);
  assert.ok(entry);
  const trash = path.join(here.home, "trash", "skills");
  const away = path.join(trash, entry.id);
  const recordFile = path.join(trash, "." + entry.id + ".json");
  const record = JSON.parse(fs.readFileSync(recordFile, "utf8"));
  const journal = path.join(trash, "." + entry.id + ".move.json");
  await resident.stop();

  // Cut after moving the old managed skill aside, and after publishing a
  // cross-volume archive copy but before retiring its original folder.
  write(path.join(skills, ".swap-durability.kuvo-installing"), "1");
  fs.renameSync(target, prior);
  write(path.join(staged, "SKILL.md"), "Incomplete staging tree");
  write(path.join(record.folder, "SKILL.md"), doc);
  write(path.join(record.folder, "support.txt"), "Keep this too");
  write(journal, JSON.stringify({record, restore: false, phase: "copied"}));
  resident = here.start();
  ready = await resident.ready();
  await until(() => fs.existsSync(path.join(target, "SKILL.md")) && !fs.existsSync(record.folder)
    && !fs.existsSync(prior) && !fs.existsSync(staged) && !fs.existsSync(journal),
    "The resident did not settle its confirmed skill swaps and archive moves after restart.");

  assert.equal(fs.readFileSync(path.join(target, "SKILL.md"), "utf8"), old);
  assert.equal(fs.readFileSync(path.join(target, ".kuvo-marketplace.json"), "utf8"), marker);
  assert.equal(fs.existsSync(prior), false, "The interrupted replacement was not settled.");
  assert.equal(fs.existsSync(staged), false, "The unpublished staging tree was not retired.");
  assert.equal(fs.existsSync(record.folder), false);
  assert.equal(fs.existsSync(journal), false, "The incomplete archive move was not settled.");
  assert.equal(fs.readFileSync(path.join(away, "support.txt"), "utf8"), "Keep this too");
  const after = await ask("GET", "kuvo/marketplace");
  assert.equal(after.json.areas[2].here.deleted.items.filter(item => item.title === name).length, 1);
  const restored = await ask("POST", "kuvo/marketplace/skills/restore", {id: entry.id});
  assert.equal(restored.status, 200, restored.text);
  assert.deepEqual(restored.json.problems, []);
  assert.equal(fs.readFileSync(path.join(record.folder, "support.txt"), "utf8"), "Keep this too");
  assert.equal(fs.existsSync(away), false);
  assert.equal(fs.existsSync(recordFile), false);
});

test("a restart leaves a historical archive move from another tool alone", opts, async t => {
  const {computer} = await bench(t);
  const here = await computer("RetiredExternalMove");
  write(path.join(here.home, "box", "kuvo-settings-v1.json"), "{}");
  const account = here.env.HOME ?? here.env.USERPROFILE;
  const name = "old-external-skill";
  const source = path.join(account, ".claude", "skills", name);
  const doc = "---\nname: old-external-skill\ndescription: Keep source\n---\nInstructions.\n";
  write(path.join(source, "SKILL.md"), doc);
  const trash = path.join(here.home, "trash", "skills");
  const id = name + "-" + Math.floor(Date.now() / 1000);
  const record = {name, folder:source, key:"old", managed:false};
  write(path.join(trash,id,"SKILL.md"), doc);
  write(path.join(trash,"."+id+".json"), JSON.stringify(record));
  write(path.join(trash,"."+id+".move.json"), JSON.stringify({record,restore:false,phase:"copied"}));
  const ready = await here.start().ready();
  // Force recovery through the real create route, rather than racing the background projector.
  const made = await request(ready,"POST","kuvo/marketplace/skills/create", {name:"kuvo-only",description:"Test",instructions:"Test"}, app);
  assert.equal(made.status,200,made.text);
  assert.deepEqual(made.json.problems,[]);
  assert.equal(fs.readFileSync(path.join(source,"SKILL.md"),"utf8"),doc);
  assert.equal(fs.readFileSync(path.join(trash,id,"SKILL.md"),"utf8"),doc);
  const restore = await request(ready,"POST","kuvo/marketplace/skills/restore",{id},app);
  assert.equal(restore.status,409,restore.text);
  assert.equal(fs.readFileSync(path.join(source,"SKILL.md"),"utf8"),doc);
});
