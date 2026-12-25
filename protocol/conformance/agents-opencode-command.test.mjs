// `opencode` typed by an agent Kuvo runs, on the real OpenCode with a labelled stand-in model.
// OpenCode's commands start its background service, which takes up every conversation its database
// has under way, also those Kuvo's own server is running. From an agent's shell each command has a
// server of its own instead, with the person's own settings and sign-ins.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { installOpenCode, openCodeConfig, openCodeEnv, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
// What OpenCode tells the model of a conversation it takes up.
const RESTARTED = "server restarted";
const headers = { "x-kuvo-from": "app" };
const skip = !pinned ? "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place)."
  : process.platform === "win32" && "The commands are written for a Unix shell.";

describe("opencode from an agent's shell", { skip }, () => {
  let root, home, work, model, relay, box, listener, service;
  const script = [];

  before(async () => {
    root = fs.realpathSync(scratch());
    home = path.join(root, "box");
    work = path.join(root, "work");
    privateHome(home);
    fs.mkdirSync(work, { recursive: true });
    service = path.join(root, "account/.local/state/opencode/service.json");
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    installOpenCode(root, home, pinned);
    model = await standInModel(script);
    write(openCodeConfig(root), JSON.stringify(standInSettings(model.url)));
    write(path.join(home, "box/opencode.json"), JSON.stringify({ permissions: [{ action: "shell", resource: "*", effect: "allow" }] }));
    const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
    relay = await localRelay();
    box = startBox({ binary: boxBinary(), home, env, relay });
    listener = await box.ready();
  });

  after(async () => {
    // (Only this test's own service, where one was started after all.)
    try { process.kill(JSON.parse(fs.readFileSync(service, "utf8")).pid); } catch {}
    await box?.stop();
    await relay?.close();
    await model?.close();
    if (root) fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  });

  const call = (method, route, body, timeout = 30000) => request(listener, method, route, body, headers, timeout);
  const says = (messages, words) => JSON.stringify(messages.filter(one => one.role === "user")).includes(words);
  const answers = name => model.requests.flatMap(asked => says(asked.messages, name)
    ? asked.messages.filter(one => one.role === "tool").map(one => JSON.stringify(one.content)) : []);

  /** A conversation asked for `name`, whose first step runs `command` (or waits at its model). */
  async function begin(name, command) {
    const when = messages => says(messages, name);
    const step = command ? { tools: [{ name: "shell", args: { command, description: name } }] } : { wait: name, text: "Thought." };
    script.push({ when, ...step });
    // (Told to go on after a restart, a model runs what it was running again.)
    if (command) script.unshift({ when: messages => when(messages) && JSON.stringify(messages).includes(RESTARTED), ...step });
    const started = await call("POST", "kuvo/sessions", { folder: work, model: STAND_IN });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.id;
    const sent = await call("POST", `kuvo/sessions/${id}/send`, { id: `msg_${name.replaceAll("-", "")}`, words: name, delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
  }

  test("it leaves the conversations Kuvo is running alone, and no command runs twice", { timeout: 120000 }, async () => {
    const runs = path.join(root, "runs.txt");
    const ran = () => fs.existsSync(runs) ? fs.readFileSync(runs, "utf8").trim().split("\n") : [];
    await begin("conversation-running", `echo begin >> '${runs}'; sleep 15; echo end >> '${runs}'`);
    await begin("conversation-thinking");
    await until(() => ran().length === 1 && model.requests.some(asked => says(asked.messages, "conversation-thinking")),
      () => `The two never got under way: ${ran()}\n${box.log()}`, 40000);

    await begin("conversation-asking", "command -v opencode; opencode models; echo status=$?; opencode service start; echo status=$?; "
      + "opencode debug config > debug.txt; echo config=$?; grep -c standin debug.txt; echo tools=$(grep -c KUVO_TOOL debug.txt)");
    await until(() => answers("conversation-asking").length > 0, () => `opencode never answered.\n${box.log()}`, 60000);
    const [said] = answers("conversation-asking");
    await until(() => ran().includes("end"), "The running command never ended.", 40000);
    model.open("conversation-thinking");
    assert.deepEqual(ran(), ["begin", "end"], "A command ran twice.");
    const resumed = model.requests.filter(asked => JSON.stringify(asked.messages).includes(RESTARTED));
    assert.equal(resumed.length, 0, "Another server took up a conversation.");
    assert.equal(fs.existsSync(service), false, "The background service was started.");
    assert.match(said, /agents\/commands\/opencode/);
    // The person's own models, so its settings and sign-ins are still theirs.
    assert.match(said, /standin\/scripted[^]*status=0/);
    assert.match(said, /background service[^]*status=1/);
    // And only theirs: not what Kuvo tells its own server, with the key to Kuvo's tools.
    assert.match(said, /config=0\W+n?[1-9]/);
    assert.match(said, /tools=0/);
  });
});
