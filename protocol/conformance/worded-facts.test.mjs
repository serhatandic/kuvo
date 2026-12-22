// The real resident words known sizes and times, retaining the source fields.
// Only the relay and engine are stand-ins. Dates are safely inside a relative-time bucket.
import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { write, openLine, queueReady } from "./adapter.mjs";
import { bench } from "./bench.mjs";

test("file metadata, Library and Work Queue use the same words for size and age", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Worded facts");
  const file = path.join(box.home, "notes.txt");
  write(file, "a".repeat(1500));
  const at = Date.now() - 3.5 * 3600000;
  const lately = Date.now() - 25.2 * 60000;
  const library = "lib_" + "a".repeat(24);
  write(path.join(box.home, "library", "log.jsonl"), JSON.stringify({
    formatVersion: 1, id: library, path: file, name: "notes.txt", kind: "document",
    type: "text/plain", how: "shown", at: new Date(at).toISOString()
  }) + "\n");
  write(path.join(box.home, "library", "backfill.json"), JSON.stringify({ done: 1 }));
  const item = "wqi_" + "A".repeat(20);
  const stamp = { at, by: { user: true } };
  write(path.join(box.home, "run", "work-queue", "queues", "usr_you.json"), JSON.stringify({
    formatVersion: 1, owner: "usr_you", items: [{
      id: item, owner: "usr_you", title: "Notes", status: "todo", priority: "normal", order: 1,
      number: 1, created: stamp, updated: stamp, notes: [{ at, by: stamp.by, text: "A note" }, { at: lately, by: stamp.by, text: "A later note" }],
      files: [{ name: "notes.txt", type: "text/plain", size: 1500 }],
    }]
  }));
  const resident = await box.start().ready();
  const ask = box.connect(resident);
  const uri = encodeURIComponent(pathToFileURL(file).href);
  const info = await ask("GET", "kuvo/file/info?uri=" + uri);
  assert.equal(info.status, 200, info.text);
  assert.deepEqual([info.json.size, info.json.sizeWords], [1500, "1.5 KB"]);
  const listed = await ask("GET", "kuvo/library");
  assert.equal(listed.status, 200, listed.text);
  const row = listed.json.items.find(row => row.id === library);
  assert.deepEqual([row.at, row.atWords, row.atShort, row.size, row.sizeWords], [at / 1000, "3h ago", "3h", 1500, "1.5 KB"]);
  const libLine = await openLine(resident, "", "kuvo/setup/library/events");
  try {
    const { value } = await libLine.frames().next();
    const words = value.items.find(row => row.id === library);
    assert.deepEqual([words.atWords, words.atShort, words.sizeWords], ["3h ago", "3h", "1.5 KB"]);
  } finally {
    libLine.close();
  }
  const detail = await queueReady(ask, "kuvo/work-queue/items/" + item);
  const kept = detail.json.item;
  assert.deepEqual([kept.updated.at, kept.updated.atWords, kept.updated.atShort], [at, "3h ago", "3h"]);
  assert.deepEqual([kept.files[0].size, kept.files[0].sizeWords], [1500, "1.5 KB"]);
  assert.equal(kept.notes[0].atWords, "3h ago");
  assert.equal(kept.activity[0].atWords, "3h ago");
  // The later comment's age changes hours before the item's last update's does.
  assert.deepEqual([kept.notes[1].atWords, kept.wordsChangeAt], ["25m ago", lately + 26 * 60000]);
  const follow = await openLine(resident, "?owner=all&glance=1", "kuvo/work-queue/events");
  try {
    const { value } = await follow.frames().next();
    assert.equal(value.items.find(row => row.id === item).updated.atWords, "3h ago");
  } finally {
    follow.close();
  }
});

test("group messages and wake-ups carry words on lists and follows", { timeout: 30000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Worded times");
  const at = new Date(Date.now() - 3.5 * 3600000).toISOString();
  const due = Math.floor(Date.now() / 1000 + 3.5 * 3600);
  const bot = "bot_words";
  const session = "ses_words";
  const folder = path.join(box.home, "bots", bot);
  box.agents.seed(session, { directory: folder });
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id: bot, name: "Words", created: at }));
  write(path.join(folder, "session"), session);
  write(path.join(folder, "via"), "bridge");
  write(path.join(folder, "directory"), folder);
  write(path.join(folder, "wakes", due + "-Words01"), "Check the words");
  const group = "grp_words";
  write(path.join(box.home, "groups", group, "group.json"), JSON.stringify({
    kuvo: 1, status: "active", group: { id: group, name: "Words", members: [bot, "bot_other"], seats: {}, heard: {}, created: at }
  }));
  write(path.join(box.home, "groups", group, "messages.json"), JSON.stringify([
    { kind: "message", id: "gm_words", text: "Hello", time: at }
  ]));
  const resident = await box.start().ready();
  const ask = box.connect(resident);
  const listed = await ask("GET", "kuvo/bots");
  assert.equal(listed.status, 200, listed.text);
  const row = listed.json.bots.find(row => row.id === bot);
  assert.deepEqual([row.wakes, row.wakesWords, row.wakesShort, row.wakeChip, row.wakeScheduled], [due, "in 3h", "3h", "Wakes in 3h", "Wakes in 3h"]);
  assert.deepEqual([row.mark, row.modelWords], [{ kind: "wake", words: "Wakes in 3h", short: "3h" }, "None"], JSON.stringify(row));
  const route = "kuvo/wakes/" + session;
  const schedule = await ask("GET", route);
  assert.equal(schedule.status, 200, schedule.text);
  assert.deepEqual([schedule.json.wakes[0].due, schedule.json.wakes[0].dueWords, schedule.json.wakes[0].dueShort], [due, "in 3h", "3h"]);
  assert.deepEqual(schedule.json.line, { words: [{ text: "in 3h" }, { text: ", Check the words" }], count: 1 });
  const groups = await ask("GET", "kuvo/groups");
  assert.equal(groups.status, 200, groups.text);
  const last = groups.json.groups.find(row => row.id === group).last;
  assert.deepEqual([last.time, last.timeWords, last.timeShort], [Date.parse(at) / 1000, "3h ago", "3h"]);
  for (const [route, read] of [
    ["kuvo/wakes/" + session + "/events", state => state.wakes[0].dueWords],
    ["kuvo/groups/" + group + "/events", state => state.messages[0].timeWords],
  ]) {
    const line = await openLine(resident, "", route);
    try {
      const { value } = await line.frames().next();
      assert.equal(read(value), route.includes("wakes") ? "in 3h" : "3h ago");
    } finally {
      line.close();
    }
  }
});
