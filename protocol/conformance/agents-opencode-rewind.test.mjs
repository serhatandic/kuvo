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

const binary = boxBinary();
const skip = binary.typescript ? "The TypeScript box is frozen."
  : process.platform === "win32" && "The scripted OpenCode stand-in uses a Unix executable shell launcher.";

for (const mode of ["edit", "undo", "crash"]) test(`OpenCode preserves native context before the ${mode} cut, not after it`, {skip, timeout: 90000}, async () => {
  const root = fs.realpathSync(scratch()), home = path.join(root, "box"), work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, {recursive: true});
  const log = path.join(root, "heard.jsonl");
  const env = {...isolatedEnv(root), KUVO_SANDBOX: "off", KUVO_TEST_PATH_ONLY: "1"};
  const git = (...args) => execFileSync("git", args, {cwd: work, env});
  git("init", "-q");
  write(path.join(work, "note.txt"), "before\n");
  const program = path.join(home, "engine/2.2.6/opencode");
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
      box.child.kill("SIGKILL");
      await box.exited;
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
