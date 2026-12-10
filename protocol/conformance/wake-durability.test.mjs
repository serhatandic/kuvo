// Crash boundary scenarios: the actual resident, coding agents and schedule files.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const headers = { "x-kuvo-from": "app" };
const opts = { timeout: 45000 };
async function home(t, name) {
  const {computer} = await bench(t, {agents: true});
  const here = await computer(name);
  const session = "ses_wakeDurability";
  here.agents.seed(session, {directory: here.home});
  const folder = path.join(here.home, "wakes", session);
  write(path.join(folder, "session"), session);
  write(path.join(folder, "directory"), here.home);
  write(path.join(folder, "via"), "bridge");
  const heard = text => here.agents.prompts().filter(prompt => prompt.includes(text)).length;
  return {here, session, folder, heard};
}

test("restart promotes a staged inbox, including cancellation before its due wake-ups", opts, async t => {
  const {here, folder, heard} = await home(t, "wake-staged");
  const due = Math.floor(Date.now() / 1000) - 5;
  write(path.join(folder, ".took", "cancel", "Cancel1"), "");
  write(path.join(folder, ".taking", "wakes", due + "-Cancel1"), "Cancelled wake");
  write(path.join(folder, ".taking", "wakes", due + "-Keep001"), "Kept wake");
  write(path.join(folder, ".taking", "summaries", "Keep001"), "Kept summary");
  await here.start().ready();
  await until(() => heard("Kept wake") === 1, "A durable staged inbox was not replayed.", 20000);
  assert.equal(heard("Cancelled wake"), 0);
  assert.equal(fs.existsSync(path.join(folder, ".taking")), false);
  assert.equal(fs.existsSync(path.join(folder, ".took")), false);
});

test("an accepted occurrence whose old schedule returned after restart never fires twice", opts, async t => {
  const {here, session, folder, heard} = await home(t, "wake-occurrence");
  const due = Math.floor(Date.now() / 1000) - 5;
  const file = path.join(folder, "wakes", due + "-Once01");
  write(file, "Wake once");
  const child = here.start();
  await child.ready();
  await until(() => heard("Wake once") === 1 && !fs.existsSync(file), "The initial occurrence did not go.", 20000);
  await child.stop();
  // A cut after the conversation accepted the message but before the completion receipt.
  fs.rmSync(path.join(folder, ".occurrences", "Once01"), {force: true});
  write(file, "Wake once");
  write(path.join(folder, "wakes", (due + 1) + "-Other1"), "Other wake");
  const record = await here.start().ready();
  await until(() => heard("Other wake") === 1, "The next occurrence did not go.", 20000);
  assert.equal(heard("Wake once"), 1);
  assert.equal((await request(record, "GET", `kuvo/wakes/${session}`, undefined, headers)).json.wakes.length, 0);
});

test("routine wake-ups due together reach one turn and every occurrence survives replay", opts, async t => {
  const {here, folder, heard} = await home(t, "wake-batch");
  const due = Math.floor(Date.now() / 1000) - 5;
  const first = path.join(folder, "wakes", due + "-First1");
  const second = path.join(folder, "wakes", due + "-Second2");
  write(first, "First batch result");
  write(second, "Second batch result");
  const child = here.start(undefined, { KUVO_TEST_ROUTINE_GATHER_MS: "1000" });
  await child.ready();
  await until(() => heard("First batch result") === 1 && heard("Second batch result") === 1
    && !fs.existsSync(first) && !fs.existsSync(second), "The two accepted results did not arrive.", 20000);
  const batch = here.agents.prompts().filter(prompt => prompt.includes("First batch result") || prompt.includes("Second batch result"));
  assert.equal(batch.length, 1, `Both results should be in one turn: ${JSON.stringify(batch)}`);
  await child.stop();

  // The schedule receipts were not sealed at the moment the aggregate's turn arrived.
  // Replaying either original ID must find the same accepted message, including the second ID.
  for (const name of ["First1", "Second2"]) fs.rmSync(path.join(folder, ".occurrences", name), { force: true });
  write(first, "First batch result");
  write(second, "Second batch result");
  write(path.join(folder, "wakes", (due + 1) + "-Next1"), "Next batch result");
  await here.start(undefined, { KUVO_TEST_ROUTINE_GATHER_MS: "1000" }).ready();
  await until(() => heard("Next batch result") === 1 && !fs.existsSync(first) && !fs.existsSync(second),
    "The next result or replay receipts did not arrive.", 20000);
  assert.equal(heard("First batch result"), 1);
  assert.equal(heard("Second batch result"), 1);
});

test("an occurrence cancelled by its ID cannot be restored by a staged inbox replay", opts, async t => {
  const {here, session, folder, heard} = await home(t, "wake-cancel");
  const due = Math.floor(Date.now() / 1000) + 3600;
  const name = due + "-Cancel2";
  write(path.join(folder, "wakes", name), "Never wake me");
  const child = here.start();
  const record = await child.ready();
  const cancelled = await request(record, "POST", `kuvo/wakes/${session}/cancel`, {wake: name}, headers);
  assert.equal(cancelled.status, 200, cancelled.text);
  await child.stop();
  // The cancelled occurrence was also saved in a stage that retirement hadn't yet sealed.
  const stale = Math.floor(Date.now() / 1000) - 5;
  write(path.join(folder, ".taking", "wakes", stale + "-Cancel2"), "Never wake me");
  write(path.join(folder, ".taking", "wakes", stale + "-Keep002"), "Wake me");
  await here.start().ready();
  await until(() => heard("Wake me") === 1, "The unrelated wake was not replayed.", 20000);
  assert.equal(heard("Never wake me"), 0);
});

test("a watch's durable pending alert is replayed before its next check and taken once", opts, async t => {
  const {here, folder, heard} = await home(t, "watch-alert");
  const now = Math.floor(Date.now() / 1000);
  const watch = path.join(folder, "watches", "Watch1");
  write(path.join(watch, "every"), "5m");
  write(path.join(watch, "check"), "echo unchanged");
  write(path.join(watch, "note"), "Watch");
  write(path.join(watch, "next"), String(now + 3600));
  const pending = JSON.stringify({ id: "aftercheck", sum: "2/kept", message: "Watch alert once", next: now + 3600 });
  const journal = path.join(watch, "pending-v1.json");
  write(journal, pending);
  // A due ordinary wake starts the round immediately without relying on a wall-clock minute.
  write(path.join(folder, "wakes", (now - 5) + "-Start1"), "Start watch round");
  const child = here.start();
  await child.ready();
  await until(() => heard("Watch alert once") === 1 && !fs.existsSync(journal), "The saved watch alert never went.", 20000);
  await child.stop();
  write(journal, pending);
  write(path.join(folder, "wakes", (now - 4) + "-Start2"), "Start next round");
  await here.start().ready();
  await until(() => heard("Start next round") === 1 && !fs.existsSync(journal), "The replay did not finish.", 20000);
  assert.equal(heard("Watch alert once"), 1);
  assert.equal(fs.readFileSync(path.join(watch, "last"), "utf8"), "2/kept");
});

test("a wake cancelled by the conversation's tool stays cancelled when its staged copy returns", opts, async t => {
  const {here, session, folder, heard} = await home(t, "wake-tool-cancel");
  fs.mkdirSync(path.join(here.home, "bin"), {recursive: true});
  const script = path.join(here.home, "bin", "kuvo-wake");
  fs.copyFileSync(new URL("../../box/resources/keeper/kuvo-wake", import.meta.url), script);
  fs.chmodSync(script, 0o755);
  const due = Math.floor(Date.now() / 1000) + 3600;
  const name = due + "-Cancel3";
  write(path.join(folder, "wakes", name), "Do not wake me");
  write(path.join(folder, "summaries", "Cancel3"), "Check the build");
  const child = here.start();
  const record = await child.ready();
  const cancelled = await request(record, "POST", "kuvo/agent-tools",
    {name: "cancel_wake_up", arguments: {id: name}, session, operation: "cancel-tool-cut"}, headers);
  assert.equal(cancelled.status, 200, cancelled.text);
  assert.equal(cancelled.json.isError, false, cancelled.text);
  assert.equal(cancelled.json.text, "Canceled " + name + " (Check the build).");
  await child.stop();
  // The cancellation was confirmed, but power loss restored an older inbox stage.
  const stale = Math.floor(Date.now() / 1000) - 5;
  write(path.join(folder, ".taking", "wakes", stale + "-Cancel3"), "Do not wake me");
  write(path.join(folder, ".taking", "wakes", stale + "-Keep003"), "Wake me instead");
  await here.start().ready();
  await until(() => heard("Wake me instead") === 1, "The unrelated wake was not replayed.", 20000);
  assert.equal(heard("Do not wake me"), 0);
  assert.equal(fs.existsSync(path.join(folder, ".cancelled", "Cancel3")), true);
});
