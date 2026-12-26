// Part of Kuvo deleted in Finder on a Mac, its background part still running or not, and the app opened
// again: each first start works. (`mac-installer.mjs` says what's real here.)
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { write } from "./adapter.mjs";
import { alive, mac, onMac } from "./mac-installer.mjs";

test("Kuvo goes on where only its app was deleted", onMac, async t => {
  const here = await mac(t);
  assert.deepEqual(here.open(), { verdict: "fresh", ran: "new" });
  const before = await here.answers();
  fs.rmSync(here.bundle, { recursive: true });
  here.app();
  assert.deepEqual(here.open(), { verdict: "ours" });
  assert.equal((await here.answers()).pid, before.pid, "it ran all along");
});

for (const how of ["put in the Trash", "erased"]) test(`Kuvo starts anew where its app and folder were ${how} while it ran`, onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.home, "workspace/notes.md"), "deleted with it");
  fs.rmSync(here.bundle, { recursive: true });
  if (how === "erased") fs.rmSync(here.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
  else { fs.mkdirSync(path.join(here.account, ".Trash")); fs.renameSync(here.home, path.join(here.account, ".Trash/.kuvo-code")); }
  const left = here.ours();
  assert.ok(alive(before.pid) && left.length, "its background part still runs");
  // (As it writes there, whatever comes to it.)
  write(path.join(here.home, "run/permissions.json"), "{}");
  here.app();
  assert.deepEqual(here.open(), { verdict: "fresh", ran: "new" });
  const after = await here.answers(before.pid);
  assert.deepEqual([...new Set([before.pid, ...left])].filter(alive), [], "nothing of the deleted one runs");
  assert.equal(new Set(here.helpers()).size, 2);
  assert.equal(here.helpers().filter(alive).length, 1);
  assert.equal(fs.existsSync(path.join(here.home, "workspace/notes.md")), false);
  assert.deepEqual(here.open(), { verdict: "ours" });
  assert.equal((await here.answers()).pid, after.pid);
});

test("Kuvo goes on where only the earlier app's folder was deleted", onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.support, "Chats/c1/notes.md"), "an earlier app's");
  assert.equal(here.ask("status").verdict, "ours");
  fs.rmSync(here.support, { recursive: true });
  assert.deepEqual(here.open(), { verdict: "ours" });
  assert.equal((await here.answers()).pid, before.pid);
});

test("Kuvo starts anew where only its own folder was deleted, whatever else is in the earlier app's", onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.support, ".DS_Store"), "Finder's");
  write(path.join(here.support, "Crashes/settings.dat"), "no session's");
  fs.mkdirSync(path.join(here.support, "Chats"));
  fs.rmSync(here.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
  assert.deepEqual(here.open(), { verdict: "fresh", ran: "new" });
  await here.answers(before.pid);
  assert.equal(alive(before.pid), false);
});

test("an earlier Kuvo Code still moves over where a deleted Kuvo runs on", onMac, async t => {
  const here = await mac(t);
  here.open();
  const before = await here.answers();
  write(path.join(here.support, "Chats/c1/notes.md"), "the earlier app's work");
  fs.rmSync(here.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 });
  write(path.join(here.home, "run/permissions.json"), "{}");
  assert.deepEqual(here.open(), { verdict: "app-07", ran: "move" });
  await here.answers(before.pid);
  assert.equal(fs.readFileSync(path.join(here.home, "chats/c1/notes.md"), "utf8"), "the earlier app's work");
  assert.equal(alive(before.pid), false);
});
