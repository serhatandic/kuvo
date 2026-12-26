// The folders OpenCode keeps open, each with a process for Kuvo's tools: one where nothing happens
// is let go and opens again with its next message, one with a command running or waiting
// for your approval stays, a question keeps its card either way, and nothing opens one only to read about it. The box and OpenCode are real; the model is a
// labelled stand-in, and OpenCode's idle limit is seconds here (it looks once a minute).
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { stopFixtureHolders } from "./claude.mjs";
import { boxBinary, isolatedEnv, localRelay, openLine, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { installOpenCode, openCodeConfig, openCodeEnv, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";
import { saveSettings } from "./settings-store.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const headers = { "x-kuvo-from": "app" };
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";

describe("the folders OpenCode keeps open", { skip }, () => {
  let root, home, model, relay, box, listener;
  const script = [];
  const call = (method, route, body) => request(listener, method, route, body, headers, 45000);
  const folder = name => path.join(root, "work", name);

  before(async () => {
    root = fs.realpathSync(scratch());
    home = path.join(root, "box");
    privateHome(home);
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    installOpenCode(root, home, pinned);
    model = await standInModel(script);
    write(openCodeConfig(root), JSON.stringify(standInSettings(model.url)));
    write(path.join(home, "box", "opencode.json"), JSON.stringify({
      agents: { "size-checker": { mode: "subagent", description: "Checks sizes.", system: "Check the size." } },
    }));
    write(path.join(home, "config/opencode/skills/measure-twice/SKILL.md"),
      "---\nname: measure-twice\ndescription: How to measure.\n---\nMeasure it twice.\n");
    const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1",
      KUVO_TEST_OPENCODE_FOLDER_IDLE: "5 seconds" };
    relay = await localRelay();
    box = startBox({ binary: boxBinary(), home, env, relay });
    listener = await box.ready();
  });

  after(async () => {
    await box?.stop();
    if (home) await stopFixtureHolders(home);
    await relay?.close();
    await model?.close();
    if (root) fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  });

  /** The folders OpenCode has open, by its own account. */
  async function opened() {
    const server = JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8"));
    const answer = await fetch(`http://127.0.0.1:${server.port}/api/debug/location`, {
      headers: { authorization: "Basic " + Buffer.from(`opencode:${server.password}`).toString("base64") },
    });
    const read = await answer.json();
    return (Array.isArray(read) ? read : read.data).map(each => each.directory).sort();
  }

  /** The processes OpenCode runs for Kuvo's tools. */
  function helpers() {
    const { pid } = JSON.parse(fs.readFileSync(path.join(home, "run/agents/opencode/server.json"), "utf8"));
    return execFileSync("ps", ["-axo", "ppid=,command="], { encoding: "utf8" }).split("\n")
      .filter(line => line.trim().startsWith(`${pid} `) && / mcp$/.test(line)).length;
  }

  const rows = async id => (await call("GET", `kuvo/agents/api/session/${id}/message?limit=50&order=asc`)).json?.data ?? [];
  const idles = async (id, count) => until(async () => (await rows(id)).filter(row => row.type === "idle").length === count,
    async () => `${id} did not end ${count} turns: ${JSON.stringify(await rows(id)).slice(-1500)}\n${box.log()}`, 45000, 200);
  const send = async (id, words) => {
    const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: `msg_${id.slice(-6)}${words.length}`, words, delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
  };
  async function conversation(name, words) {
    fs.mkdirSync(folder(name), { recursive: true });
    const started = await call("POST", "kuvo/sessions", { folder: folder(name), model: STAND_IN, approval: "askFirst" });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.id;
    await send(id, words);
    return id;
  }
  const lastly = words => messages => JSON.stringify(messages.at(-1)).includes(words);
  const asks = async id => (await call("GET", `kuvo/sessions/${id}/asks`)).json?.asks ?? [];
  async function allow(id) {
    const ask = await until(async () => (await asks(id))[0], `${id} asked nothing.`, 30000, 200);
    const allowed = await call("POST", `kuvo/sessions/${id}/asks/${encodeURIComponent(ask.id)}`, { answer: "once" });
    assert.ok(allowed.status < 300, allowed.text);
  }

  test("quiet folders go, busy ones stay, and one that went is back with its next message", { timeout: 240000 }, async () => {
    script.push(
      { when: lastly("run a long command"), tools: [{ name: "shell", args: { command: "sleep 600", description: "Wait", background: true } }] },
      { when: lastly("ask me"), tools: [{ name: "question", args: { questions: [{ question: "Which size?", header: "Size", options: [{ label: "Small", description: "A little" }] }] } }] },
      { when: lastly("remove it"), tools: [{ name: "shell", args: { command: "echo gone > removed.txt", description: "Remove it" } }] },
    );
    const command = await conversation("command", "Please run a long command.");
    const question = await conversation("question", "Please ask me.");
    const approval = await conversation("approval", "Please remove it.");
    await allow(command);
    await idles(command, 1);
    await idles(question, 1);
    for (const id of [question, approval]) await until(async () => (await asks(id)).length === 1, "Nothing was asked.", 30000, 200);
    const quiet = [];
    for (let n = 0; n < 20; n++) quiet.push(await conversation(`quiet-${n}`, "Hello."));
    for (const id of quiet) await idles(id, 1);
    const all = await opened();
    for (let n = 0; n < 20; n++) assert.ok(all.includes(folder(`quiet-${n}`)), `quiet-${n} isn't open: ${all}`);

    const busy = [folder("command"), folder("approval")];
    let now;
    await until(async () => (now = await opened()).length <= 3,
      () => `Still open: ${now}`, 150000, 1000);
    // (Kuvo keeps the question's card itself: its folder may go.)
    assert.deepEqual(now.filter(each => each.startsWith(folder(""))), busy.sort());
    if (process.platform !== "win32") assert.ok(helpers() <= now.length, `${helpers()} helpers for ${now}`);

    // Reading about a conversation, and choosing a model for it, opens nothing.
    for (const route of [`kuvo/models/offered?session=${quiet[0]}`, `kuvo/sessions/models?sessions=${quiet[0]}`,
      `kuvo/agents/api/session/${quiet[0]}`, `kuvo/sessions/${quiet[0]}/asks`]) {
      const read = await call("GET", route);
      assert.equal(read.status, 200, `${route}: ${read.text}`);
    }
    assert.ok((await call("GET", `kuvo/models/offered?session=${quiet[0]}`)).text.includes("Scripted stand-in"));
    assert.deepEqual((await opened()).filter(each => each.includes("quiet-")), []);

    await send(quiet[0], "Hello again.");
    await idles(quiet[0], 2);
    assert.ok((await opened()).includes(folder("quiet-0")));

    // What was asked still stands, and its answer arrives.
    const [ask] = await asks(question);
    const answered = await call("POST", `kuvo/sessions/${question}/asks/${encodeURIComponent(ask.id)}`, { answers: { [ask.questions[0].key]: "Small" } });
    assert.ok(answered.status < 300, answered.text);
    await until(() => model.requests.some(each => lastly("Small")(each.messages) && lastly("Which size?")(each.messages)), "The answer never arrived.", 30000, 200);
    await allow(approval);
    await idles(approval, 1);
    assert.equal(fs.readFileSync(path.join(folder("approval"), "removed.txt"), "utf8"), "gone\n");
    assert.equal((await call("GET", "kuvo/work/background")).json.sessions[command]?.commands, 1);
  });

  // OpenCode reads its settings again for a folder it opens again, when Kuvo's own are long out of its
  // environment (`opencode/withheld.rs`).
  test("a folder that opens again gives its conversation all it had, and its programs still nothing of Kuvo's", { timeout: 200000, skip: process.platform === "win32" }, async () => {
    const withheld = ["OPENCODE_CONFIG_CONTENT", "OPENCODE_PASSWORD", "OPENCODE_SERVER_PASSWORD", "OPENCODE_USERNAME", "OPENCODE_SERVER_USERNAME"];
    const step = { tools: [
      { name: "shell", args: { command: "env | cut -d= -f1 > names.txt", description: "List the names" } },
      { name: "kuvo_queue_list", args: {} },
    ] };
    script.push({ when: lastly("Look around first."), ...step }, { when: lastly("Look around once more."), ...step });
    /** What it was offered with these words, once its turn has ended: the command only as you allow it. */
    const looked = async (id, words, turns) => {
      await allow(id);
      await idles(id, turns);
      const [asked, answered] = model.requests.filter(each => each.tools?.length && JSON.stringify(each.messages).includes(words));
      const names = path.join(folder("again"), "names.txt");
      const given = fs.readFileSync(names, "utf8").split("\n");
      fs.rmSync(names);
      assert.ok(given.includes("PATH"));
      assert.deepEqual(given.filter(name => withheld.includes(name)), []);
      assert.match(JSON.stringify(answered.messages.filter(each => each.role === "tool").slice(-2)), /Work Queue/);
      return { tools: asked.tools, system: asked.messages.filter(each => each.role === "system") };
    };
    const id = await conversation("again", "Look around first.");
    const first = await looked(id, "Look around first.", 1);
    for (const own of ["size-checker", "measure-twice", "kuvo_queue_list"]) assert.ok(JSON.stringify(first).includes(own), `It never had ${own}.`);
    await until(async () => !(await opened()).includes(folder("again")), "The folder stayed open.", 150000, 1000);
    await send(id, "Look around once more.");
    assert.deepEqual(await looked(id, "Look around once more.", 2), first);
  });

  test("one-off answers given at once share one folder", { timeout: 90000 }, async () => {
    saveSettings(home, { suggestion_model: "standin/other" });
    const lines = [];
    try {
      await Promise.all(["first", "second", "third"].map(async name => {
        const id = await conversation(name, "Hello.");
        await idles(id, 1);
        const line = await openLine(listener, "", `kuvo/sessions/${id}/suggestion/events`, headers, 60000);
        lines.push(line);
        for await (const { suggestion } of line.frames()) if (suggestion) break;
      }));
      const own = (await opened()).filter(each => each.startsWith(path.join(home, "run")));
      assert.equal(own.length, 1, String(own));
    } finally { for (const line of lines) line.close(); }
  });
});
