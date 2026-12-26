// Both ways of permanently cutting a conversation use OpenCode's native
// revert boundary, while Kuvo remains responsible for the project files.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { stopFixtureHolders, stopPids } from "./claude.mjs";

import { openCodeEnv, openCodeProgram } from "./opencode-model.mjs";

const binary = boxBinary();
const skip = process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher.";

for (const mode of ["edit", "undo", "crash"]) test(`OpenCode preserves native context before the ${mode} cut, not after it`, {skip, timeout: 90000}, async () => {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, {recursive: true});
  const log = path.join(root, "heard.jsonl");
  const env = {...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1"};
  const git = (...args) => execFileSync("git", args, {cwd: work, env});
  git("init", "-q");
  write(path.join(work, "note.txt"), "before\n");
  const program = openCodeProgram(root, home);
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  // exec rather than fork: the resident owns exactly this process.
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  write(program, `#!/bin/sh\nexec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"\n`, {mode: 0o755});
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  const heard = () => fs.existsSync(log)
    ? fs.readFileSync(log,"utf8").trim().split("\n").map(line => JSON.parse(line)) : [];
  const relay = await localRelay();
  let box;
  try {
    box = startBox({binary, home, env, relay});
    let listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, {"x-kuvo-from": "app"}, 45000);
    const started = await call("POST", "kuvo/sessions", {folder: work, model: {providerID: "opencode-agent", id: "default"}});
    assert.equal(started.status, 200, started.text);
    const session = started.json.info?.id ?? started.json.id;
    const route = `kuvo/agents/api/session/${session}`;
    const agentFile = path.join(home, "agents/sessions", session, "agent.json");
    const send = async (id, words) => {
      const sent = await call("POST", `kuvo/sessions/${session}/send`, {id, words, delivery: "steer"});
      assert.equal(sent.status, 200, sent.text);
    };
    const settled = async (id, count) => until(async () => {
      const read = await call("GET", route + "/message?order=asc");
      const rows = read.json?.data ?? [];
      if (rows.filter(row => row.type === "idle").length !== count) return;
      try {
        if (Array.isArray(JSON.parse(fs.readFileSync(agentFile, "utf8")).snapshots?.[id]?.files)) return rows;
      } catch {}
    }, () => `Turn ${id} did not finish. ${JSON.stringify(heard())}\n${box.log()}`, 30000);
    await send("msg_keep", "Retain these words");
    await settled("msg_keep", 1);
    await send("msg_cut", "Discard these words");
    await settled("msg_cut", 2);
    await send("msg_later", "Discard these later words");
    await settled("msg_later", 3);
    const original = heard().find(row => row.kind === "created").session;
    if (mode === "crash") write(log + ".lose-ack", "");
    if (mode !== "undo") {
      const edit = await call("POST", route + "/edit-resend", {messageID: "msg_cut", id: "msg_replacement", text: "Replacement"});
      assert.equal(edit.status, 200, edit.text);
    } else {
      const undo = await call("POST", route + "/revert/stage", {messageID: "msg_cut"});
      assert.equal(undo.status, 200, undo.text);
      assert.deepEqual(heard().filter(row => row.kind === "stage"), [], "Redo remains available before sending");
      await send("msg_replacement", "Replacement");
    }
    if (mode === "crash") {
      await until(() => heard().some(row => row.kind === "commit"), "The native commit did not occur");
      const native = JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8"));
      box.child.kill("SIGKILL");
      await box.exited;
      // The shell/Node stand-in is not the staged OpenCode executable;
      // the new resident must not adopt that mismatched live process.
      // Restart the fixture from its durable commit. Real executable adoption
      // is exercised separately by agents-opencode-updates.
      await stopPids([native.pid]);
      box = startBox({binary, home, env, relay});
      listener = await box.ready();
      await send("msg_afterRestart", "Continue after restart");
      const continued = await until(() => heard().find(row => row.kind === "prompt" && row.id === "msg_afterRestart"),
        () => JSON.stringify(heard()) + "\n" + box.log(), 30000);
      const first = heard().find(row => row.kind === "prompt" && ["msg_replacement", "msg_afterRestart"].includes(row.id));
      assert.equal(continued.session, original);
      assert.equal(first.session, original);
      assert.deepEqual(first.context, [
        {id: "msg_keep", type: "user", text: "Retain these words"},
        {id: "asst_1", type: "assistant", nativeToolResult: "native result for msg_keep"},
      ]);
      assert.equal(heard().filter(row => row.kind === "commit").length, 1);
      assert.equal(heard().filter(row => row.kind === "stage").length, 1);
      return;
    }
    const rows = await settled("msg_replacement", 2);
    assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), ["msg_keep", "msg_replacement"]);
    const submitted = heard().find(row => row.kind === "prompt" && row.id === "msg_replacement");
    assert.deepEqual(heard().filter(row => row.kind === "stage" || row.kind === "commit"), [
      {kind: "stage", session: original, messageID: "msg_cut", files: false},
      {kind: "commit", session: original, cut: "msg_cut"},
    ]);
    assert.equal(submitted.session, original);
    assert.deepEqual(submitted.context, [
      {id: "msg_keep", type: "user", text: "Retain these words"},
      {id: "asst_1", type: "assistant", nativeToolResult: "native result for msg_keep"},
    ]);
    assert.equal(submitted.text, "Replacement", "The kept rows weren't fed back as a fresh prompt");
  } finally {
    let pid;
    try { pid = JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8")).pid; } catch {}
    await box?.stop();
    if (pid) await stopPids([pid]);
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, {recursive: true, force: true});
  }
});


// Steer goes into the running turn. Send Now interrupts it, so the same lost
// acknowledgement is for the start of a new turn, with a staged user row.
for (const mode of ["inbox", "message", "absent", "live-absent"]) {
  for (const [action, title] of [["now", "Send Now"], ["steer", "Steer"]]) {
    test(`OpenCode ${title} after an interrupted native handoff: ${mode}`, {skip, timeout: 90000}, () => handoff(action, mode));
  }
}

test("OpenCode keeps an admitted steer uncertain when receipt reads time out", {skip, timeout: 90000},
  () => handoff("steer", "live-timeout"));

async function handoff(action, mode) {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home); fs.mkdirSync(work, { recursive: true });
  const log = path.join(root, "heard.jsonl");
  const env = {...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1"};
  const program = openCodeProgram(root, home);
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  write(program, `#!/bin/sh
exec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"
`, {mode: 0o755});
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  write(log + ".steer-loss", mode);
  const heard = () => fs.existsSync(log) ? fs.readFileSync(log,"utf8").split("\n").slice(0, -1).map(line => JSON.parse(line)) : [];
  const relay = await localRelay();
  let box, nativePid;
  try {
    box = startBox({binary, home, env, relay});
    let listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, {"x-kuvo-from": "app"}, 45000);
    const started = await call("POST", "kuvo/sessions", {folder: work, model: {providerID: "opencode-agent", id: "default"}});
    assert.equal(started.status, 200, started.text);
    const session = started.json.info?.id ?? started.json.id;
    const route = `kuvo/sessions/${session}`;
    const rows = async () => (await call("GET", `kuvo/agents/api/session/${session}/message?order=asc`)).json?.data ?? [];
    const queue = async () => (await call("GET", route + "/queue?items=1")).json;
    const gone = async () => (await queue()).items?.length === 0;
    const attempts = () => heard().filter(row => row.kind === "prompt" && row.id === "msg_steer");
    const nextPrompt = async () => {
      const next = await call("POST", route + "/send", {id: "msg_next", words: "And now?", delivery: "steer"});
      assert.equal(next.status, 200, next.text);
      return until(() => heard().find(row => row.kind === "prompt" && row.id === "msg_next"), () => box.log(), 15000);
    };
    const first = await call("POST", route + "/send", {id: "msg_first", words: "Begin work.", delivery: "steer"});
    assert.equal(first.status, 200, first.text);
    await until(async () => JSON.stringify(await rows()).includes("Working."),
      () => `The first native turn did not start: ${JSON.stringify(heard())}\n${box.log()}`, 30000);
    const waiting = await call("POST", route + "/send", {id: "msg_steer", words: "Send these words now.", delivery: "queue"});
    assert.equal(waiting.status, 200, waiting.text);
    const sending = call("POST", route + "/queue/msg_steer/" + action).catch(() => undefined);
    await until(() => heard().some(row => row.kind === "handoff-cut"), "The native handoff did not reach its cut");
    const nativeRecord = JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8"));
    nativePid = nativeRecord.pid;
    const now = action === "now";
    assert.deepEqual(heard().filter(row => row.kind === "interrupt").map(row => row.wasActive), now ? [true] : []);
    if (now) {
      const ended = (await rows()).filter(row => row.type === "idle");
      assert.deepEqual(ended.map(row => [row.outcome, row.reason]), [["interrupted", "superseded"]]);
    }
    if (mode.startsWith("live-")) {
      const native = heard().find(row => row.kind === "created").session;
      const finished = await fetch(`http://127.0.0.1:${nativeRecord.port}/api/session/${native}/fixture-finish`, {method: "POST"});
      assert.equal(finished.status, 200);
      await sending;
      if (!now) {
        const done = await until(async () => {
          const all = await rows();
          return all.some(row => row.type === "idle" && row.outcome === "succeeded") && all;
        }, "The original task finished naturally, but the absent steer kept it running", 15000);
        assert.ok(JSON.stringify(done).includes("Finished naturally."));
        assert.equal(done.filter(row => row.id === "msg_steer").length, 0);
        await until(async () => (await queue()).items?.some(item => item.id === "msg_steer" && /not confirmed/i.test(item.deliveryLine)),
          "A lost response was treated as a refusal.");
        if (mode === "live-timeout") {
          assert.ok(heard().some(row => row.kind === "receipt-timeout"));
          fs.unlinkSync(log + ".steer-loss");
          await until(gone, "The durable receipt didn't settle the steer.", 30000);
          assert.equal((await rows()).filter(row => row.id === "msg_steer").length, 1);
          assert.ok(!(await nextPrompt()).text.includes("Send these words now."));
          assert.equal(attempts().length, 1);
          return;
        }
        fs.unlinkSync(log + ".steer-loss");
        const told = await nextPrompt();
        assert.ok(!told.text.includes("Send these words now."), told.text);
        assert.equal(attempts().length, 1);
        const again = await call("POST", route + "/queue/msg_steer/now", {});
        assert.equal(again.status, 200, again.text);
        await until(async () => attempts().length === 2 && await gone(), "Send Again did not settle the uncertain steer.");
        return;
      }
      // The new turn failed before the native agent took the message. The person can resend it.
      await until(async () => {
        const line = await queue();
        return line.paused && line.items?.some(item => item.id === "msg_steer" && item.held && /not confirmed/i.test(item.deliveryLine));
      }, "The failed start was not held for Send Now");
      assert.equal(attempts().length, 1);
      fs.unlinkSync(log + ".steer-loss");
      const retry = await call("POST", route + "/queue/msg_steer/now", {});
      assert.equal(retry.status, 200, retry.text);
    } else {
      box.child.kill("SIGKILL"); await box.exited; await sending;
      await stopPids([nativePid]); nativePid = undefined;
      // The new native process must recover from disk. A missing start can now succeed.
      if (now && mode === "absent") fs.unlinkSync(log + ".steer-loss");
      const beforeRecovery = heard().length;
      box = startBox({binary, home, env, relay});
      listener = await box.ready();
      if (mode === "inbox" || mode === "message") {
        // A local user row alone doesn't prove that the native handoff was checked.
        await until(() => heard().slice(beforeRecovery).some(row => row.kind === "receipt-read" && row.source === mode),
          () => "Missing native receipt check: " + JSON.stringify(heard()) + box.log());
        assert.equal(attempts()[0].text.split("Send these words now.").length, 2);
      }
    }

    if (!now && mode === "absent") {
      await until(async () => (await queue()).items?.some(item => item.id === "msg_steer" && /not confirmed/i.test(item.deliveryLine)),
        "The unconfirmed steer was not retained for Resend");
      await until(() => heard().some(row => row.kind === "receipt-read"), "The native receipt was never checked");
      assert.equal((await rows()).filter(row => row.id === "msg_steer").length, 0);
    } else {
      const retry = mode === "absent" || mode === "live-absent";
      const settled = await until(async () => {
        const all = await rows();
        if (retry && !all.some(row => row.type === "idle" && row.outcome === "succeeded")) return;
        return all.some(row => row.id === "msg_steer") && await gone() && all;
      }, () => "The native input did not settle: " + JSON.stringify(heard()) + "\n" + box.log(), 15000);
      assert.deepEqual(settled.filter(row => row.id === "msg_steer").map(row => row.text), ["Send these words now."]);
      if (retry) {
        // One failed POST, then exactly one admission. The next prompt can see it in
        // OpenCode's history and mustn't carry the same words into another turn.
        const next = await nextPrompt();
        assert.equal(attempts().length, 2);
        // A restart can prepend the interrupted turn's context to the actual prompt.
        const accepted = attempts()[1].text;
        assert.equal(accepted.split("\n\nUser message:\n").at(-1), "Send these words now.");
        assert.deepEqual(next.context.filter(row => row.id === "msg_steer").map(row => row.text), [accepted]);
        assert.equal(JSON.stringify(next.context).split("Send these words now.").length, 2);
        assert.ok(!next.text.includes("Send these words now."), next.text);
        return;
      }
    }
    assert.equal(attempts().length, 1, "The interrupted native handoff was resent");
  } finally {
    let pid;
    try { pid = JSON.parse(fs.readFileSync(path.join(home,"run/agents/opencode/server.json"),"utf8")).pid; } catch {}
    await box?.stop();
    if (pid) await stopPids([pid]);
    if (nativePid && nativePid !== pid) await stopPids([nativePid]);
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, {recursive: true, force: true});
  }
}

// The native POST can answer normally without ever starting its admitted
// turn. The real resident must keep the message, end Working and let the user retry.
test("OpenCode takes back an admitted prompt that never starts", {skip, timeout: 90000}, async () => {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home); fs.mkdirSync(work, {recursive: true});
  const log = path.join(root, "heard.jsonl");
  const env = {...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1", KUVO_TEST_TURN_START_MS: "5000"};
  const program = openCodeProgram(root, home);
  const fixture = fileURLToPath(new URL("./opencode-rewind-stand-in.mjs", import.meta.url));
  const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
  write(program, `#!/bin/sh
exec ${quote(process.execPath)} ${quote(fixture)} ${quote(log)} "$@"
`, {mode: 0o755});
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box/opencode.json"), "{}");
  write(log + ".start-stall", "");
  const heard = () => fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(JSON.parse) : [];
  const relay = await localRelay();
  let box;
  try {
    box = startBox({binary, home, env, relay});
    const listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, {"x-kuvo-from": "app"}, 45000);
    const started = await call("POST", "kuvo/sessions", {folder: work, model: {providerID: "opencode-agent", id: "default"}});
    assert.equal(started.status, 200, started.text);
    const session = started.json.info?.id ?? started.json.id;
    const route = `kuvo/sessions/${session}`;
    const rows = async () => (await call("GET", `kuvo/agents/api/session/${session}/message?order=asc`)).json?.data ?? [];
    const queue = async () => (await call("GET", route + "/queue?items=1")).json?.items ?? [];
    const send = async (id, words, delivery) => {
      const sent = await call("POST", route + "/send", {id, words, delivery});
      assert.equal(sent.status, 200, sent.text);
    };
    // Send Now selects the saved input for handoff rather than removing it
    // on the early, staged user row.
    await send("msg_first", "Initial turn.", "steer");
    await until(async () => (await rows()).some(row => row.type === "idle"), "Initial turn did not end.");
    await send("msg_stalled", "Please do this.", "now");
    await until(() => heard().some(row => row.kind === "start-stalled"), () => JSON.stringify(heard()) + "\n" + box.log(), 15000);
    const repeated = await call("POST", route + "/queue/msg_stalled/now");
    assert.equal(repeated.status, 200, repeated.text);
    const failed = await until(async () => (await rows()).find(row => row.type === "idle" && row.outcome === "failed"),
      () => "No bounded failure: " + JSON.stringify(heard()) + "\n" + box.log(), 15000);
    assert.match(failed.error?.message ?? "", /start/i);
    assert.ok(!JSON.stringify(await rows()).includes("The older native run."), "An older execution was mistaken for the wake");
    assert.equal(heard().filter(row => row.kind === "take-back" && row.id === "msg_stalled").length, 1);
    assert.equal(heard().filter(row => row.kind === "interrupt" && row.wasActive).length, 1, "The hidden native run was not stopped");
    await until(async () => !(await call("GET", "kuvo/agents/api/session/active")).json?.data?.[session], "Conversation stayed Working");
    const saved = await until(async () => (await queue()).find(item => item.id === "msg_stalled"),
      () => "The input was not kept for retry: " + JSON.stringify(heard()) + "\n" + box.log(), 15000);
    assert.match(saved.deliveryLine, /not confirmed/i);
    fs.unlinkSync(log + ".start-stall");
    const again = await call("POST", route + "/queue/msg_stalled/now");
    assert.equal(again.status, 200, again.text);
    const done = await until(async () => {
      const all = await rows();
      return all.filter(row => row.type === "idle" && row.outcome === "succeeded").length === 2 && all;
    }, () => "Retry didn't finish: " + JSON.stringify(heard()) + "\n" + box.log(), 15000);
    assert.equal(done.filter(row => row.id === "msg_stalled").length, 1);
    assert.equal(heard().filter(row => row.kind === "prompt" && row.id === "msg_stalled").length, 2);
    await until(async () => {
      const read = await call("GET", route + "/queue?items=1");
      return Array.isArray(read.json?.items) && !read.json.items.some(item => item.id === "msg_stalled");
    }, "The delivered input stayed in the queue");
  } finally {
    let pid;
    try { pid = JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8")).pid; } catch {}
    await box?.stop();
    if (pid) await stopPids([pid]);
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, {recursive: true, force: true});
  }
});
