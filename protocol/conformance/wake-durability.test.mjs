// Crash boundary scenarios: the actual resident, coding agents and saved wake-ups.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { twoReleases } from "./claude.mjs";
import { bench } from "./bench.mjs";
import { setWakes, wakesOf } from "./wakes.mjs";
import { headers as agentHeaders, sessionAsks } from "./claude.mjs";

const headers = { "x-kuvo-from": "app" };
const opts = { timeout: 45000 };
async function home(t, name) {
  const {computer, relay} = await bench(t, {agents: true});
  const here = await computer(name);
  const session = "ses_wakeDurability";
  here.agents.seed(session, {directory: here.home});
  // (As a version before the database left it: this one takes it in as it starts.)
  const folder = path.join(here.home, "wakes", session);
  write(path.join(folder, "session"), session);
  write(path.join(folder, "directory"), here.home);
  // (After a turn cut short, the next one also says what was in it, as context: that isn't sent again.)
  const heard = text => here.agents.prompts().filter(prompt => prompt.split("User message:").at(-1).includes(text)).length;
  return {here, session, folder, heard, relay};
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
  assert.equal(fs.existsSync(folder), false, "the older files are in the trash");
});

test("Kuvo ending at any step of taking the older files in loses none and sends none twice", {timeout: 240000}, async t => {
  for (const point of ["before-commit", "after-commit"]) {
    for (let saves = 0; ; saves++) {
      assert.ok(saves < 20, "it never got past taking them in");
      const {here, session, folder, heard} = await home(t, `wake-cut-${point}-${saves}`);
      const now = Math.floor(Date.now() / 1000);
      write(path.join(folder, "wakes", now - 5 + "-Once01"), "Wake once");
      write(path.join(folder, "wakes", now - 5 + "-Often1-1d"), "Every day");
      write(path.join(folder, "wakes", now + 3600 + "-Later1"), "Later");
      // (No turn begins before the cut: one cut off as it's handed to its agent is that message's own case.)
      const child = here.start(undefined, {KUVO_TEST_DATABASE_STOP: `wakes.db:${point}:${saves}`, KUVO_TEST_ROUTINE_GATHER_MS: "3000"});
      const sent = until(() => heard("Wake once") && heard("Every day") && wakesOf(here.home, session).wakes.length === 2, "They did not go.", 20000);
      const ended = await Promise.race([child.exited.then(() => true), sent.then(() => false, () => false)]);
      let last = child;
      if (ended) {
        sent.catch(() => {});
        await (last = here.start()).ready();
      }
      await until(() => heard("Wake once") && heard("Every day") && wakesOf(here.home, session).wakes.length === 2, () => `One was lost (${point} ${saves}).\n${last.log()}`, 20000);
      assert.deepEqual([heard("Wake once"), heard("Every day"), heard("Later")], [1, 1, 0], `${point} ${saves}`);
      assert.deepEqual(wakesOf(here.home, session).wakes.map(wake => wake.letters), ["Later1", "Often1"]);
      if (!ended) break;
    }
  }
});

test("a repeating wake-up goes on though nobody can say whether an earlier round was heard", {timeout: 120000}, async t => {
  const {here, session, folder, heard} = await home(t, "wake-stuck");
  const gather = {KUVO_TEST_ROUTINE_GATHER_MS: "1000"};
  const often = (from = -1) => Math.floor(Date.now() / 1000) + from + "-Often1-1d";
  write(path.join(folder, "wakes", often()), "Every day");
  // Cut off as it goes to its agent, and once more as it's sent again: this agent can't say whether it had it.
  for (const time of ["first", "second"]) {
    const child = here.start(undefined, {...gather, KUVO_TEST_SEND_STOP: "start-handing"});
    await until(() => child.child.exitCode !== null || child.child.signalCode !== null, () => `Kuvo never ended the ${time} time.\n${child.log()}`, 30000);
  }
  const child = here.start(undefined, gather);
  let record = await child.ready();
  const waiting = async () => (await request(record, "GET", `kuvo/sessions/${session}/queue?items=1`, undefined, headers)).json.items ?? [];
  await until(async () => (await waiting()).some(item => /not confirmed/.test(item.deliveryLine ?? "")), () => `It isn't said not to be confirmed.\n${child.log()}`, 20000);
  assert.equal(heard("Every day"), 0);
  assert.equal(wakesOf(here.home, session).wakes.length, 1);
  await child.stop();
  // Its next round is due as Kuvo starts, and the one after while it runs.
  setWakes(here.home, session, {wakes: {[often()]: "Every day"}});
  const last = here.start(undefined, gather);
  record = await last.ready();
  await until(() => heard("Every day") === 1, () => `The next round never went.\n${last.log()}`, 30000);
  await until(() => wakesOf(here.home, session).wakes[0].due > Date.now() / 1000, "The next round wasn't saved as sent.");
  setWakes(here.home, session, {wakes: {[often(2)]: "Every day"}});
  await until(() => heard("Every day") === 2, () => `The round after never went.\n${last.log()}`, 30000);
  // A retry could produce a third delivery after the two expected ones.
  await new Promise(resolve => setTimeout(resolve, 3000));
  assert.equal(heard("Every day"), 2);
});

test("the version that brings the database changes and sends nothing on trial, and the files count until it stays", {timeout: 90000}, async t => {
  const {here, session, folder, heard, relay} = await home(t, "wake-trial");
  const now = Math.floor(Date.now() / 1000), wake = path.join(folder, "wakes", now - 5 + "-Once01");
  write(wake, "Wake once");
  const {old, next} = twoReleases(boxBinary(), here.home, here.env, relay, null);
  const previous = path.join(here.home, "run/previous");
  const trial = async (from, to) => {
    write(previous, from);
    write(path.join(here.home, "active-release"), to);
    const child = here.start(boxBinary(path.join(here.home, to, process.platform === "win32" ? "kuvo-box.exe" : "kuvo-box")));
    const record = await child.ready();
    await until(async () => (await here.command(["resident-info", String(record.pid)])).code === 0, child.log, 15000);
    return {child, record};
  };
  const {child, record} = await trial(old, next);
  const wakes = async () => (await request(record, "GET", `kuvo/wakes/${session}`, undefined, headers)).json.wakes.map(wake => wake.note);
  assert.deepEqual(wakesOf(here.home, session).wakes.map(wake => wake.note), ["Wake once"]);
  let answered = false;
  const adding = request(record, "POST", `kuvo/wakes/${session}`, {due: now + 7200, note: "Added on trial"}, headers, 30000)
    .then(reply => { answered = true; return reply; });
  // Leave time for the trial to send a wake or change the files before it is confirmed.
  await new Promise(resolve => setTimeout(resolve, 6000));
  assert.deepEqual([heard("Wake once"), fs.existsSync(wake), answered], [0, true, false]);
  fs.rmSync(previous);
  await until(() => heard("Wake once") === 1 && !fs.existsSync(folder), "It never went once the version stayed.", 10000);
  assert.equal((await adding).status, 200, "what was asked meanwhile is done then");
  assert.deepEqual(await wakes(), ["Added on trial"]);
  // Even when there are no older files the next trial waits for its keeper.
  await child.stop();
  setWakes(here.home, session, {wakes: {[now + "-Next01"]: "Due on the next trial"}});
  const later = await trial(next, old);
  // A late scan must not send the wake before this trial is confirmed either.
  await new Promise(resolve => setTimeout(resolve, 1000));
  assert.equal(heard("Due on the next trial"), 0);
  fs.rmSync(previous);
  await until(() => heard("Due on the next trial") === 1, "The wake-up never went after confirmation.", 10000);
  const asked = Date.now();
  assert.equal((await request(later.record, "POST", `kuvo/wakes/${session}`, {due: now + 7200, note: "Added at once"}, headers)).status, 200);
  assert.ok(Date.now() - asked < 5000, "a change waited after confirmation");
});

test("one whose older files can't be read keeps only its own waiting, says so, and goes on by itself", {timeout: 120000, skip: process.platform === "win32" && "a link that leads to itself takes a right there"}, async t => {
  const {here, session, folder, heard} = await home(t, "wake-unread");
  const now = Math.floor(Date.now() / 1000), other = "ses_wakeUnread", theirs = path.join(here.home, "wakes", other);
  here.agents.seed(other, {directory: here.home});
  write(path.join(folder, "wakes", now - 5 + "-Once01"), "Wake once");
  write(path.join(theirs, "session"), other);
  fs.symlinkSync("wakes", path.join(theirs, "wakes"));
  const record = await here.start().ready();
  await until(() => heard("Wake once") === 1, "One that can't be read held up another's.", 20000);
  const said = await request(record, "GET", `kuvo/wakes/${other}`, undefined, headers);
  assert.equal(said.status, 503);
  assert.match(said.json.message, /can't be read yet\. That's tried again by itself/);
  assert.equal((await request(record, "GET", `kuvo/wakes/${other}/events`, undefined, headers)).status, 503);
  assert.equal((await request(record, "POST", `kuvo/wakes/${other}`, {due: now + 7200, note: "Added"}, headers)).status, 503, "it would be all it has");
  assert.equal((await request(record, "GET", `kuvo/wakes/${session}`, undefined, headers)).status, 200);
  assert.ok(fs.existsSync(theirs) && !fs.existsSync(folder), "its files stay, the others are in the trash");
  fs.unlinkSync(path.join(theirs, "wakes"));
  write(path.join(theirs, "wakes", now - 5 + "-Late01"), "Read at last");
  await until(() => heard("Read at last") === 1, "It never went once it could be read.", 80000);
  assert.equal(fs.existsSync(theirs), false);
});

test("one sent but not yet saved as sent when Kuvo stopped never fires twice", opts, async t => {
  const {here, session, folder, heard} = await home(t, "wake-occurrence");
  const name = Math.floor(Date.now() / 1000) - 5 + "-Once01", other = Number(name.split("-")[0]) + 1 + "-Other1";
  write(path.join(folder, "wakes", name), "Wake once");
  const child = here.start();
  await child.ready();
  await until(() => heard("Wake once") === 1 && !wakesOf(here.home, session).wakes.length, "The initial occurrence did not go.", 20000);
  await child.stop();
  // A cut after the conversation accepted the message but before that was saved.
  setWakes(here.home, session, {wakes: {[name]: "Wake once", [other]: "Other wake"}, unsent: ["Once01"]});
  const record = await here.start().ready();
  await until(() => heard("Other wake") === 1, "The next occurrence did not go.", 20000);
  assert.equal(heard("Wake once"), 1);
  assert.equal((await request(record, "GET", `kuvo/wakes/${session}`, undefined, headers)).json.wakes.length, 0);
});

test("routine wake-ups due together reach one turn and every occurrence survives replay", opts, async t => {
  const {here, session, folder, heard} = await home(t, "wake-batch");
  const due = Math.floor(Date.now() / 1000) - 5;
  const wakes = {[due + "-First1"]: "First batch result", [due + "-Second2"]: "Second batch result"};
  for (const [name, note] of Object.entries(wakes)) write(path.join(folder, "wakes", name), note);
  const none = () => !wakesOf(here.home, session).wakes.length;
  const child = here.start(undefined, { KUVO_TEST_ROUTINE_GATHER_MS: "1000" });
  await child.ready();
  await until(() => heard("First batch result") === 1 && heard("Second batch result") === 1 && none(), "The two accepted results did not arrive.", 20000);
  const batch = here.agents.prompts().filter(prompt => prompt.includes("First batch result") || prompt.includes("Second batch result"));
  assert.equal(batch.length, 1, `Both results should be in one turn: ${JSON.stringify(batch)}`);
  await child.stop();

  // That they were sent wasn't saved at the moment the aggregate's turn arrived.
  // Replaying either original ID must find the same accepted message, including the second ID.
  setWakes(here.home, session, {wakes: {...wakes, [due + 1 + "-Next1"]: "Next batch result"}, unsent: ["First1", "Second2"]});
  await here.start(undefined, { KUVO_TEST_ROUTINE_GATHER_MS: "1000" }).ready();
  await until(() => heard("Next batch result") === 1 && none(), "The next result or replay receipts did not arrive.", 20000);
  assert.equal(heard("First batch result"), 1);
  assert.equal(heard("Second batch result"), 1);
});

test("a watch's saved alert is replayed before its next check and taken once", opts, async t => {
  const {here, session, folder, heard} = await home(t, "watch-alert");
  const now = Math.floor(Date.now() / 1000), next = now + 3600;
  const alert = {id: "aftercheck", sum: "2/kept", message: "Watch alert once"};
  for (const [part, value] of [["every", "5m"], ["check", "echo unchanged"], ["note", "Watch"], ["next", String(next)],
    ["pending-v1.json", JSON.stringify({...alert, next})]]) write(path.join(folder, "watches/Watch1", part), value);
  // A due ordinary wake starts the round immediately without relying on a wall-clock minute.
  write(path.join(folder, "wakes", now - 5 + "-Start1"), "Start watch round");
  const reading = () => wakesOf(here.home, session).watches[0]?.reading;
  const child = here.start();
  await child.ready();
  await until(() => heard("Watch alert once") === 1 && reading().last === "2/kept", "The saved watch alert never went.", 20000);
  await child.stop();
  setWakes(here.home, session, {wakes: {[now - 4 + "-Start2"]: "Start next round"}, watches: {Watch1: {check: "echo unchanged", note: "Watch", next, reading: {alert}}}});
  await here.start().ready();
  await until(() => heard("Start next round") === 1 && !reading().alert, "The replay did not finish.", 20000);
  assert.equal(heard("Watch alert once"), 1);
  assert.equal(reading().last, "2/kept");
});

test("a cancelled wake-up stays so after a restart, also where the older files come back", opts, async t => {
  const {here, session, folder, heard} = await home(t, "wake-cancelled");
  const due = Math.floor(Date.now() / 1000) + 3600, [first, second] = [due + "-Cancel2", due + "-Cancel3"];
  write(path.join(folder, "wakes", first), "Never wake me");
  write(path.join(folder, "wakes", second), "Do not wake me");
  write(path.join(folder, "summaries", "Cancel3"), "Check the build");
  const child = here.start();
  const record = await child.ready();
  const cancelled = await request(record, "POST", `kuvo/wakes/${session}/cancel`, {wake: first}, headers);
  assert.equal(cancelled.status, 200, cancelled.text);
  const byTool = await request(record, "POST", "kuvo/agent-tools",
    {name: "cancel_wake_up", arguments: {id: second}, session, operation: "cancel-tool-cut"}, headers);
  assert.equal(byTool.json.isError, false, byTool.text);
  assert.equal(byTool.json.text, "Canceled " + second + " (Check the build).");
  await child.stop();
  const now = Math.floor(Date.now() / 1000);
  for (const letters of ["Cancel2", "Cancel3"]) write(path.join(folder, "wakes", now - 5 + "-" + letters), "Not me");
  setWakes(here.home, session, {wakes: {[now - 5 + "-Keep002"]: "Wake me"}});
  await here.start().ready();
  await until(() => heard("Wake me") === 1, "The unrelated wake was not replayed.", 20000);
  assert.equal(heard("Never wake me") + heard("Do not wake me") + heard("Not me"), 0);
});

/** `kuvo-wake` as an agent's shell finds it: on Windows the program Kuvo puts in the agents'
 * folder as it starts, elsewhere (with `linked` false) the file a release has in `bin`. */
function commandOf(home, env, linked = process.platform === "win32") {
  const file = linked ? path.join(home, "run/agents/commands/kuvo-wake" + (process.platform === "win32" ? ".exe" : "")) : path.join(home, "bin/kuvo-wake");
  if (!linked) {
    write(file, fs.readFileSync(new URL("../../box/resources/keeper/kuvo-wake", import.meta.url)), {mode: 0o755});
    fs.symlinkSync(boxBinary().file, path.join(home, "bin/kuvo-box"));
  } else if (process.platform !== "win32") {
    fs.mkdirSync(path.dirname(file), {recursive: true});
    fs.copyFileSync(boxBinary().file, file);
  }
  return (session, ...words) => {
    // (KUVO_HOME is another Kuvo's: the command is the one of the Kuvo it's in.)
    const all = {...env, KUVO_HOME: path.join(home, "elsewhere"), ...(session && {OPENCODE_SESSION_ID: session})};
    const child = spawn(file, words, {env: all});
    let out = "", err = "";
    child.stdout.setEncoding("utf8").on("data", chunk => { out += chunk; });
    child.stderr.setEncoding("utf8").on("data", chunk => { err += chunk; });
    return new Promise((resolve, reject) => {
      child.on("error", reject);
      child.on("close", code => resolve({code, out: out.trim(), err: err.trim()}));
    });
  };
}

test("kuvo-wake asks the running Kuvo, waits through a restart, and does what it was asked once", {timeout: 90000}, async t => {
  const {here, session} = await home(t, "wake-command");
  // Another conversation, without any wake-ups yet.
  here.agents.seed("ses_wakeOther", {directory: here.home});
  const typed = commandOf(here.home, here.env);
  const child = here.start();
  await child.ready();
  if (process.platform === "win32") await until(() => fs.existsSync(path.join(here.home, "run/agents/commands/kuvo-wake.exe")), "The command isn't there.", 20000);
  const added = await typed(session, "add", "+2h", "--summary", "The build", "Check the build & 100% of its tests");
  assert.equal(added.code, 0, added.err);
  assert.match(added.out, /^Scheduled \d+-\w{6} for /);
  const [, letters] = added.out.match(/-(\w{6}) for /);
  assert.equal(wakesOf(here.home, session).wakes[0].summary, "The build");
  assert.match((await typed(session, "list")).out, /  Check the build & 100% of its tests$/);

  // (A watch it has, from its tool or typed before only bots set them.)
  setWakes(here.home, session, {watches: {Watch1: {check: "echo same", note: "Say what changed.", next: Math.floor(Date.now() / 1000) + 3600}}});
  assert.match((await typed(session, "list")).out, /^Watch1  watch every 5m: echo same  ->  Say what changed\.$/m);
  // Another's, by its name; its folder comes with its first.
  assert.equal((await typed(session, "ses_wakeOther", "list")).out, "No wake-ups scheduled.");
  assert.equal((await typed(session, "ses_wakeOther", "add", "+1d", "Theirs")).code, 0);
  assert.match((await typed("ses_wakeOther", "list")).out, /  Theirs$/);

  const refused = async (words, why, from = session) => {
    const said = await typed(from, ...words);
    assert.deepEqual([said.code, said.out], [2, ""], said.err);
    assert.match(said.err, why);
  };
  await refused(["add", "soon", "Look"], /^Couldn't read the time "soon"/);
  await refused(["add"], /^Usage:/);
  await refused(["cancel", "Nope01"], /^No wake-up "Nope01"\. See kuvo-wake list\.$/);
  await refused(["bot_nobody", "list"], /^There's no bot or conversation "bot_nobody"/);
  await refused(["list"], /^Name whose wake-ups these are/, "");

  // Typed while Kuvo restarts: it waits, and it's done once.
  await child.stop();
  const waiting = typed(session, "add", "+3h", "Typed in between");
  const alongside = commandOf(here.home, here.env, true)(session, "add", "+4h", 'With "quotes" & R&D\non two lines');
  const canceling = typed(session, "cancel", letters);
  await here.start().ready();
  assert.equal((await waiting).code, 0, (await waiting).err);
  assert.equal((await alongside).code, 0, (await alongside).err);
  assert.equal((await canceling).out, `Canceled ${letters} (The build).`, (await canceling).err);
  const listed = (await typed(session, "list")).out.split("\n");
  assert.deepEqual(listed.map(line => line.split("  ").at(-1).trim()), ["Typed in between", 'With "quotes" & R&D', "Say what changed."]);
  const notes = wakesOf(here.home, session).wakes.map(wake => wake.note);
  assert.ok(notes.includes('With "quotes" & R&D\non two lines'), notes.join());
  assert.equal((await typed(session, "cancel", "Watch1")).out, "Canceled Watch1 (Say what changed.).");
  assert.deepEqual(wakesOf(here.home, session).watches, []);
});

// A conversation from before Kuvo had modes goes on as it ran, but no further than this computer
// allows, and a branch of it is a new one. What a watch may run by itself is the person's to say.
test("a watch runs by itself only where its session may, or once the person allowed it", { timeout: 180000, skip: process.platform === "win32" }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("watch-allowed");
  const old = "ses_watchOld", day = 86_400_000;
  write(path.join(here.home, "box/approval.json"), JSON.stringify({ fullAccess: true, last: "askFirst", since: Date.now() - day }));
  here.agents.seed(old, { title: "From long ago", directory: here.home, created: 1000, updated: 1000, messages: [
    { id: "msg_oldFirst", type: "user", text: "Look around.", time: { created: 1001 } },
    { id: "msg_oldIdle", type: "idle", outcome: "succeeded", time: { created: 1002 } },
    { id: "msg_oldSecond", type: "user", text: "Look again.", time: { created: 1003 } },
    { id: "msg_oldSecondIdle", type: "idle", outcome: "succeeded", time: { created: 1004 } },
  ] });
  const child = here.start(), box = await child.ready();
  const mode = async id => {
    const answer = await request(box, "GET", `kuvo/sessions/${id}/approval`);
    assert.equal(answer.status, 200, answer.text);
    return [answer.json.approval, answer.json.effective, answer.json.held?.reason ?? null];
  };
  const fullAccess = async on => assert.equal((await request(box, "PATCH", "kuvo/approval", { fullAccess: on }, headers)).status, 200);
  assert.deepEqual(await mode(old), ["fullAccess", "fullAccess", null]);
  const branched = await request(box, "POST", `kuvo/agents/api/kuvo/branch/${old}`, { before: "msg_oldSecond" }, agentHeaders);
  assert.equal(branched.status, 200, branched.text);
  const branch = branched.json.data.id;
  assert.deepEqual(await mode(branch), ["askFirst", "askFirst", null], "a branch is a new session");

  const ran = path.join(path.dirname(here.home), "watch-allowed-ran");
  const runs = () => fs.existsSync(ran) ? fs.readFileSync(ran, "utf8").split("\n").filter(Boolean).length : 0;
  const check = `echo ran >> "${ran}"; echo same`;
  const set = id => request(box, "POST", `kuvo/wakes/${id}/watch`, { every: "1h", check, note: "Say what changed." });
  const listed = async id => (await request(box, "GET", `kuvo/wakes/${id}`)).json;
  assert.equal((await set(branch)).status, 409, "nobody was asked about it");
  assert.deepEqual((await listed(branch)).watches, []);
  assert.equal((await set(old)).status, 200);
  const kept = () => wakesOf(here.home, old).watches[0];
  let rounds = 0;
  const due = () => {
    const { letters, every, checks, note, reading } = kept();
    setWakes(here.home, old, { wakes: { [`${Math.floor(Date.now() / 1000) - 5}-Round${++rounds}`]: "Look now" }, watches: { [letters]: { every, check: checks, note, next: 0, reading } } });
  };
  due();
  await until(() => runs() === 1 && kept().reading.last, () => "The watch didn't run.\n" + child.log(), 75000);

  // Full Access turned off here holds for it too: the list says why its watch waits.
  await fullAccess(false);
  assert.deepEqual(await mode(old), ["fullAccess", "askFirst", "fullAccessOff"]);
  due();
  await until(() => kept().reading.waits === "asks", () => "The watch doesn't wait.\n" + child.log(), 75000);
  assert.equal(runs(), 1);
  const waiting = await listed(old), [watch] = waiting.watches;
  assert.equal(watch.waits.allow.check, check);
  assert.equal(watch.next, undefined);
  assert.equal(waiting.line.mark, "waiting");

  // Only the person allows it, and the check they were shown.
  const allow = (given, from) => request(box, "POST", `kuvo/wakes/${old}/allow`, { watch: watch.letters, check, ...given }, from);
  assert.equal((await allow({})).status, 403);
  assert.equal((await allow({ check: "echo other" }, headers)).status, 409);
  assert.equal(kept().reading.consent, undefined);
  const allowed = await allow({}, headers);
  assert.equal(allowed.status, 200, allowed.text);
  assert.equal(allowed.json.watches[0].waits, undefined);
  due();
  await until(() => runs() === 2, () => "The watch didn't go on.\n" + child.log(), 75000);
});

// A watch runs its check later by itself, and a shell can't tell who sets one: only a bot's tool does.
test("kuvo-wake sets no watch, in the session it's typed in or another", { timeout: 120000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("watch-typed");
  const session = "ses_watchTyped", free = "ses_watchFree";
  write(path.join(here.home, "box/approval.json"), JSON.stringify({ fullAccess: true, last: "askFirst", since: 10 }));
  for (const id of [session, free]) here.agents.seed(id, { title: id, directory: here.home, created: 1000, updated: 1000 });
  const typed = commandOf(here.home, here.env);
  const child = here.start(), box = await child.ready();
  if (process.platform === "win32") await until(() => fs.existsSync(path.join(here.home, "run/agents/commands/kuvo-wake.exe")), "The command isn't there.", 20000);
  const full = await request(box, "PUT", `kuvo/sessions/${free}/approval`, { approval: "fullAccess" }, headers);
  assert.equal(full.status, 200, full.text);

  const refusal = "Only a bot can set a watch, with its watch_for_change tool. Suggest a bot for this.";
  const watch = ["watch", "1h", "echo nobody saw this", "Say what changed."];
  const none = async (said, what) => {
    assert.deepEqual([said.code, said.err], [2, refusal], `${what}: ${said.out}`);
    for (const id of [session, free]) {
      assert.deepEqual(wakesOf(here.home, id).watches, [], what);
      assert.deepEqual(await sessionAsks(box, id), [], what);
    }
  };
  await none(await typed(session, ...watch), "in its own");
  await none(await typed(session, free, ...watch), "in one with Full Access");
  await none(await typed(free, ...watch), "in its own, with Full Access");

  // A shell can name another session in ways nobody sees in how the command starts.
  const shell = (program, line) => {
    const { status, stdout, stderr } = spawnSync(program, ["-c", line], { encoding: "utf8", timeout: 60000,
      env: { ...here.env, PATH: path.join(here.home, "bin") + path.delimiter + process.env.PATH, OPENCODE_SESSION_ID: session } });
    return { code: status, out: stdout, err: stderr?.trim() };
  };
  await t.test("from a loop over sessions", { skip: process.platform === "win32" }, async () =>
    none(shell("sh", `for OPENCODE_SESSION_ID in ${free}; do kuvo-wake watch 1h 'echo nobody saw this' note; done`), "a loop"));
  await t.test("from a zsh whose words name another", { skip: spawnSync("zsh", ["-c", "true"]).status !== 0 && "There's no zsh here." }, async () =>
    none(shell("zsh", `kuvo-wake list \${OPENCODE_SESSION_ID::=${free}}; kuvo-wake watch 1h 'echo nobody saw this' note`), "an expansion"));

  // The command of a version before, still in a shell, only passes on what was typed.
  const asked = await here.command(["route", "--internal"], JSON.stringify({ method: "POST", path: "kuvo/wake-command", body: { words: [free, ...watch], session, operation: "typed-before-the-update" } }));
  const answer = JSON.parse(JSON.parse(asked.text).body);
  await none({ code: answer.status, err: answer.text }, "a version before");

  await child.stop();
  const said = await typed(session, ...watch);
  assert.deepEqual([said.code, said.err], [2, refusal], "also while Kuvo isn't running");
});

// An update takes no bot's check away: one made on the release before this in Full Access, and one of
// 0.7.2, whose conversation says nothing of modes (that ran it without asking).
test("a bot's watch goes on by itself through an update", {timeout: 180000, skip: process.platform === "win32"}, async t => {
  const {computer} = await bench(t, {agents: true});
  const looks = file => fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").filter(Boolean).length : 0;
  const goesOn = async (here, id, file) => {
    const before = looks(file);
    const {letters, every, checks, note, reading} = wakesOf(here.home, id).watches[0];
    // (A wake-up that's due has the first round look at once.)
    setWakes(here.home, id, {wakes: {"1700000000-Round2": "Look now"}, watches: {[letters]: {every, check: checks, note, next: 0, reading}}});
    const child = here.start(), box = await child.ready();
    const kept = () => wakesOf(here.home, id).watches[0];
    await until(() => looks(file) > before || kept().reading.waits, () => "Its watch was never due.\n" + child.log(), 75000);
    assert.equal(kept().reading.waits, undefined, "its check waits for the person");
    return {child, box};
  };
  const mode = async (box, session) => (await request(box, "GET", `kuvo/sessions/${session}/approval`)).json;

  await t.test("made on the release before", {skip: !process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN}, async () => {
    const here = await computer("bot-before");
    write(path.join(here.home, "bin/bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
    const child = here.start(boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN)), box = await child.ready();
    const made = await request(box, "POST", "kuvo/bots", {name: "Scout", model: {providerID: "antigravity", id: "acp-test"}, request: "watch-through-update"}, headers, 45000);
    assert.equal(made.status, 201, made.text);
    const {id, session} = made.json.bot, file = path.join(path.dirname(here.home), "looked");
    assert.equal((await mode(box, session)).effective, "fullAccess");
    const set = await request(box, "POST", `kuvo/wakes/${session}/watch`, {every: "1h", check: `echo ran >> "${file}"; echo same`, note: "Say what changed."}, headers);
    assert.equal(set.status, 200, set.text);
    await child.stop();
    const now = await goesOn(here, id, file);
    assert.equal((await mode(now.box, session)).effective, "fullAccess");
  });

  await t.test("made on 0.7.2", async () => {
    const here = await computer("bot-of-072"), id = "bot_old1", session = "ses_ofOldBot";
    const folder = path.join(here.home, "bots", id), at = "2026-06-01T09:00:00Z", file = path.join(path.dirname(here.home), "looked");
    write(path.join(folder, "bot.json"), JSON.stringify({kuvo: 1, id, name: "Scout", look: {color: "mint", shape: "round", face: "happy"}, created: at, updated: at}));
    write(path.join(folder, "session"), session);
    write(path.join(folder, "MEMORY.md"), "# Scout's memory\n");
    here.agents.seed(session, {title: "Scout", directory: folder, permissions: [{action: "external_directory", resource: path.join(folder, "*"), effect: "allow"}]});
    const watch = path.join(folder, "watches/Watch1");
    write(path.join(watch, "every"), "1h");
    write(path.join(watch, "check"), `echo ran >> "${file}"; echo same`);
    write(path.join(watch, "note"), "Say what changed.");
    write(path.join(folder, "wakes/1700000000-Round1"), "Look now");
    const child = here.start(), box = await child.ready();
    await until(() => wakesOf(here.home, id).watches.length, "Its watch wasn't taken in.", 20000);
    await until(() => looks(file) || wakesOf(here.home, id).watches[0].reading.waits, () => "Its watch was never due.\n" + child.log(), 75000);
    assert.equal(wakesOf(here.home, id).watches[0].reading.waits, undefined, "its check waits for the person");
    assert.equal((await mode(box, session)).effective, "fullAccess");
    // Full Access turned off here holds for it too.
    assert.equal((await request(box, "PATCH", "kuvo/approval", {fullAccess: false}, headers)).status, 200);
    assert.equal((await mode(box, session)).effective, "askFirst");
    // On again, it goes on after a restart too.
    assert.equal((await request(box, "PATCH", "kuvo/approval", {fullAccess: true}, headers)).status, 200);
    await child.stop();
    const now = await goesOn(here, id, file);
    assert.equal((await mode(now.box, session)).effective, "fullAccess");
  });
});
