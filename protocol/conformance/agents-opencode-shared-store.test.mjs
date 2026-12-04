// Pre-cutover capability proof: separate authenticated OpenCode processes share the maker's
// database, but the launch overlay of one cannot grant or deny permissions in the other.
// Only local model responses, fake keys and disposable paths. No Kuvo user data is opened.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { test } from "node:test";
import { isolatedEnv, launch, request, scratch, until, write } from "./adapter.mjs";
import { STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

const releases = [
  ["2.2.6", process.env.KUVO_CONFORMANCE_OPENCODE],
  ["2.4.4", process.env.KUVO_CONFORMANCE_OPENCODE_NEWEST],
];

for (const [version, executable] of releases) test(
  `OpenCode ${version}: two servers sharing data keep their own permission overlay and event stream`,
  { skip: !executable && "Supply the corresponding archived OpenCode release.", timeout: 90000 },
  async t => {
    const root = fs.realpathSync(scratch());
    const workers = [];
    const streams = [];
    const script = [];
    const model = await standInModel(script);
    t.after(async () => {
      for (const stream of streams) stream.abort();
      await Promise.all(workers.map(worker => worker.stop()));
      await model.close();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    });
    const env = { ...isolatedEnv(root), OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_DISABLE_AUTOUPDATE: "1" };
    assert.equal(execFileSync(executable, ["--version"], { env, cwd: root, encoding: "utf8" }).trim(), `opencode v${version}`);
    const data = path.join(root, "native-data");
    const config = path.join(root, "native-config");
    const settings = path.join(config, "opencode", "opencode.json");
    const original = JSON.stringify({ ...standInSettings(model.url), permission: { "*": "allow", shell: "allow" } });
    write(settings, original);
    async function start(name, overlay) {
      const reserve = net.createServer();
      await new Promise(resolve => reserve.listen(0, "127.0.0.1", resolve));
      const port = reserve.address().port;
      await new Promise(resolve => reserve.close(resolve));
      const password = "fixture-" + name;
      const work = path.join(root, name);
      fs.mkdirSync(work, { recursive: true });
      const worker = launch(executable, ["serve", "--hostname", "127.0.0.1", "--port", String(port)], {
        ...env, OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_DISABLE_AUTOUPDATE: "1",
        XDG_DATA_HOME: data, XDG_CONFIG_HOME: config, XDG_CACHE_HOME: path.join(work, "cache"),
        XDG_STATE_HOME: path.join(work, "state"), OPENCODE_PASSWORD: password, OPENCODE_SERVER_PASSWORD: password,
        ...(overlay ? { OPENCODE_CONFIG_CONTENT: JSON.stringify(overlay) } : {}),
      }, work);
      workers.push(worker);
      const record = { port, password };
      await until(async () => (await request(record, "GET", "api/session?limit=1").catch(() => null))?.status === 200,
        () => "OpenCode didn't start: " + worker.log(), 30000);
      return { record, work };
    }
    const terminal = await start("terminal");
    const kuvo = await start("kuvo", { permission: Object.fromEntries(
      ["edit", "write", "patch", "shell", "bash", "webfetch", "external_directory"].map(tool => [tool, "ask"])) });
    const auth = record => "Basic " + Buffer.from("opencode:" + record.password).toString("base64");
    assert.equal((await fetch(`http://127.0.0.1:${kuvo.record.port}/api/session`)).status, 401);
    async function events({ record }) {
      const stop = new AbortController();
      streams.push(stop);
      const response = await fetch(`http://127.0.0.1:${record.port}/api/event`, {
        headers: { authorization: auth(record), accept: "text/event-stream" }, signal: stop.signal,
      });
      assert.equal(response.status, 200);
      assert.match(response.headers.get("content-type"), /text\/event-stream/);
      const heard = [];
      const read = (async () => {
        let pending = "";
        for await (const chunk of response.body.pipeThrough(new TextDecoderStream())) {
          pending += chunk;
          let end;
          while ((end = pending.indexOf("\n\n")) >= 0) {
            const frame = pending.slice(0, end);
            pending = pending.slice(end + 2);
            const body = frame.split("\n").filter(line => line.startsWith("data:")).map(line => line.slice(5).trim()).join("\n");
            if (body) heard.push(JSON.parse(body));
          }
        }
      })().catch(error => { if (!stop.signal.aborted) throw error; });
      t.after(async () => { stop.abort(); await read; });
      return heard;
    }
    const [terminalEvents, kuvoEvents] = await Promise.all([events(terminal), events(kuvo)]);
    async function turn(side, message) {
      const headers = { "x-opencode-directory": encodeURIComponent(side.work) };
      const made = await request(side.record, "POST", "api/session",
        { title: message, location: { directory: side.work }, agent: "build", model: STAND_IN }, headers);
      assert.equal(made.status, 200, made.text);
      const id = (made.json.data ?? made.json).id;
      assert.match(id, /^ses_/);
      script.push({ tools: [{ name: "shell", args: { command: "echo fixture > marker.txt", description: "Create a fixture" } }] }, { text: "Done." });
      const sent = await request(side.record, "POST", `api/session/${id}/prompt`, { id: "msg_" + message, text: "Create the fixture." }, headers, 30000);
      assert.equal(sent.status, 200, sent.text);
      return { id, headers };
    }
    // Terminal work runs without asking; the same provider and database in the other
    // process still ask before executing the tool, and neither edits the global file.
    const first = await turn(terminal, "terminal");
    await until(() => terminalEvents.some(event => event.type === "session.execution.succeeded" && event.data?.sessionID === first.id),
      "Terminal turn didn't finish.", 30000, 50);
    const shared = await request(kuvo.record, "GET", `api/session/${first.id}`, undefined, first.headers);
    assert.equal(shared.status, 200, shared.text);
    assert.equal((shared.json.data ?? shared.json).id, first.id, "both processes must actually use the same database");
    assert.ok(fs.existsSync(path.join(terminal.work, "marker.txt")));
    assert.ok(!terminalEvents.some(event => event.type === "permission.asked" && event.data?.sessionID === first.id));
    const second = await turn(kuvo, "kuvo");
    const asked = await until(() => kuvoEvents.find(event => event.type === "permission.asked" && event.data?.sessionID === second.id),
      "Kuvo overlay didn't produce a permission ask.", 30000, 50);
    assert.ok(!fs.existsSync(path.join(kuvo.work, "marker.txt")), "Kuvo's tool ran before approval");
    const permission = asked.data.permission?.id ?? asked.data.id;
    assert.ok(permission, "permission event has an ID");
    const reply = await request(kuvo.record, "POST", `api/session/${second.id}/permission/${permission}/reply`, { decision: "once" }, second.headers);
    assert.equal(reply.status, 204, reply.text);
    await until(() => kuvoEvents.some(event => event.type === "session.execution.succeeded" && event.data?.sessionID === second.id),
      "Kuvo turn didn't finish after approval.", 30000, 50);
    assert.ok(fs.existsSync(path.join(kuvo.work, "marker.txt")));
    assert.equal(fs.readFileSync(settings, "utf8"), original);
  },
);
