import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { bench } from "./bench.mjs";

const vector = new URL("../../box/crates/kuvo_protocol/data/time-zones.txt", import.meta.url);

test("the clock offers the Intl time zones and hashes the offered IDs", async t => {
  const zones = readFileSync(vector, "utf8").trimEnd().split("\n");
  const { computer } = await bench(t);
  const box = await computer("Clock");
  const ask = box.connect(await box.start().ready());
  const reply = await ask("GET", "kuvo/settings/clock");
  assert.equal(reply.status, 200, reply.text);
  const [row] = reply.json.groups[0].rows;
  assert.equal(row.value, "own-clock");
  assert.equal(row.choices[0].id, "own-clock");
  assert.match(row.choices[0].title, /, like Clock$/);
  const offered = row.choices.slice(1);
  assert.deepEqual(offered.map(({ id }) => id).sort(), [...zones].sort());
  assert.equal(offered.find(({ id }) => id === "Europe/Amsterdam").title, "Amsterdam");
  assert.equal(new Set(offered.map(({ title }) => title)).size, zones.length, "no two are named alike");
  const governed = { can: true, choices: row.choices.map(({ id }) => id), kind: "choice", value: "own-clock" };
  assert.equal(row.revision, createHash("sha256").update(JSON.stringify(governed)).digest("base64url").slice(0, 16));
  const changed = await ask("PATCH", "kuvo/settings/clock", { row: row.id, value: "UTC", was: row.revision });
  assert.equal(changed.status, 200, changed.text);
  const [selected] = changed.json.groups[0].rows;
  assert.equal(selected.value, "UTC");
  assert.equal(selected.line, "For bots’ schedules, on every computer.");
  assert.deepEqual(selected.choices, row.choices.slice(1));
  const selectedFields = { can: true, choices: offered.map(({ id }) => id), kind: "choice", value: "UTC" };
  assert.equal(selected.revision, createHash("sha256").update(JSON.stringify(selectedFields)).digest("base64url").slice(0, 16));
});
