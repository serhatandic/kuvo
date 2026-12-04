// A real bot and two real sessions it starts, on OpenCode Go through the OpenCode agent, in a temp
// home with only a non-renewing OpenCode Go key (copied in for the run) and the pinned OpenCode:
// one asks its bot a question of two parts with its question tool and is answered part by part,
// the other reports; each turn's end reaches the bot whole, and a message to the bot isn't sent.
import assert from "node:assert/strict";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { test } from "node:test";
import { stopFixtureHolders } from "./claude.mjs";
import { boxBinary, isolatedEnv, launch, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const credential = process.env.KUVO_CONFORMANCE_OPENCODE_GO;
const model = { providerID: "opencode-go", id: "deepseek-v4.1-flash" };
const headers = { "x-kuvo-from": "app" };
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

test("a real bot and two real sessions it starts talk through Kuvo: a question in parts, whole reports, no messages to the bot", {
  skip: (boxBinary().typescript && "The TypeScript box is frozen: this is the Rust box's channel.")
    || (!(pinned && credential) && "Set KUVO_CONFORMANCE_OPENCODE and KUVO_CONFORMANCE_OPENCODE_GO to isolated test inputs."),
  timeout: 1200000,
}, async () => {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  const work = path.join(root, "work");
  privateHome(home);
  fs.mkdirSync(work, { recursive: true });
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "box", "opencode.json"), "{}\n");
  write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
  if (!boxBinary().typescript) write(path.join(home, "run", "welcomed.json"), '{"formatVersion":1}\n');
  const program = path.join(home, "engine", "2.2.6", process.platform === "win32" ? "opencode.exe" : "opencode");
  fs.mkdirSync(path.dirname(program), { recursive: true });
  fs.symlinkSync(fs.realpathSync(pinned), program);
  const env = isolatedEnv(root);
  const dirs = Object.fromEntries(["data", "config", "state", "cache"].map(sub => [`XDG_${sub.toUpperCase()}_HOME`, path.join(home, sub)]));
  for (const folder of Object.values(dirs)) fs.mkdirSync(folder, { recursive: true });
  const relay = await localRelay();
  let seeder, box;
  const log = [];
  try {
    const given = JSON.parse(fs.readFileSync(credential, "utf8"));
    if (given.integrationID !== model.providerID || given.value?.type !== "key" || given.value.refresh) {
      throw new Error("Use only a non-renewing OpenCode Go key in the scratch credential file.");
    }
    const reserve = net.createServer();
    await new Promise(resolve => reserve.listen(0, "127.0.0.1", resolve));
    const port = reserve.address().port;
    await new Promise(resolve => reserve.close(resolve));
    const password = "scratch-seed";
    seeder = launch(program, ["serve", "--port", String(port), "--hostname", "127.0.0.1"],
      { ...env, ...dirs, OPENCODE_PASSWORD: password, OPENCODE_SERVER_PASSWORD: password }, work);
    const engine = { port, password };
    await until(async () => (await request(engine, "GET", "api/provider").catch(() => null))?.status === 200, "The seeding OpenCode", 30000);
    const seeded = await request(engine, "POST", "api/credential", { integrationID: model.providerID, label: "Scratch conformance", value: given.value, activate: true });
    assert.ok(seeded.status === 200 || seeded.status === 201, `Seeding returned ${seeded.status}`);
    await seeder.stop();
    seeder = undefined;

    box = startBox({ binary: boxBinary(), home, env: { ...env, KUVO_SANDBOX: "off" }, relay });
    const listener = await box.ready();
    const call = (method, route, body) => request(listener, method, route, body, headers, 120000);
    const made = await call("POST", "kuvo/bots", { name: "Foreman", model, request: "bot-sessions-live" });
    assert.equal(made.status, 201, made.text);
    const bot = made.json.bot;
    const rows = async id => (await call("GET", `kuvo/agents/api/session/${id}/message?limit=200&order=asc`)).json?.data ?? [];
    const texts = async id => (await rows(id)).filter(row => row.type === "user").map(row => row.text ?? (row.content ?? []).map(part => part.text ?? "").join(""));
    const tool = async (name, args, session = bot.session) => {
      const answer = await call("POST", "kuvo/agent-tools", { name, arguments: args, session });
      assert.equal(answer.status, 200, answer.text);
      log.push(`${name} ${JSON.stringify(args).slice(0, 200)} → ${answer.json.text.slice(0, 400)}`);
      return answer.json;
    };
    const start = async (title, task) => {
      const answer = await tool("start_session", { task, title, chat: true, model: `${model.providerID}/${model.id}`, wake: "both", review: false });
      assert.equal(answer.isError, false, answer.text);
      return /\(address (ses_\w+)\)/.exec(answer.text)[1];
    };
    const wakes = async session => (await texts(bot.session)).flatMap(text => text.split(/\n\n(?=\[Session )/))
      .filter(text => text.includes(`(address ${session})`) && text.startsWith("[Session "));

    // One asks its bot with its question tool, in two parts, before it reports.
    const asker = await start("Pick the stack", "Before doing anything else, ask me two questions at once with your question tool: which database (options Postgres or SQLite), and which features (several allowed: Auth, Billing). Then end your turn with a two-line summary of the answers you got.");
    // One reports, and tries to send its report by message first.
    const reporter = await start("Write a short report", `First call send_message to ${bot.session} with the text "early report". Then end your turn with a report of exactly three lines, each starting with "Line".`);

    const asked = await until(async () => (await wakes(asker)).find(text => text.startsWith("[Session asks]")), async () => `It never asked its bot.\n${JSON.stringify((await rows(asker)).slice(-6)).slice(-3000)}`, 300000, 2000);
    log.push(`asked: ${asked}`);
    assert.match(asked, /Postgres/);
    assert.match(asked, /Billing/);
    const id = /\(ask (\S+?)\)/.exec(asked)[1];
    // The bot (a real model) may answer it first; else it's answered here, as the bot.
    const listed = await tool("list_sessions", {});
    if (listed.text.includes(`(ask ${id})`)) {
      const answer = /\n2\. /.test(asked) ? JSON.stringify({ 1: "SQLite", 2: ["Auth", "Billing"] }) : "SQLite";
      const answered = await tool("answer_ask", { session: asker, ask: id, reason: "Live check", answer });
      log.push(`answered: ${answered.text}`);
    }
    const askerDone = await until(async () => (await wakes(asker)).find(text => /^\[Session (finished|failed|still working)\]/.test(text)), "The asker's turn's end never reached its bot.", 480000, 2000).catch(async error => {
      log.push(`bot rows: ${JSON.stringify((await rows(bot.session)).slice(-6)).slice(-5000)}`);
      log.push(`bot queue: ${(await call("GET", `kuvo/sessions/${bot.session}/queue`)).text.slice(0, 3000)}`);
      const kept = path.join(home, "run", "work", "wakes.json");
      log.push(`wakes.json: ${fs.existsSync(kept) ? fs.readFileSync(kept, "utf8").slice(0, 3000) : "none"}`);
      log.push(`asker wakes: ${(await wakes(asker)).join("\n---\n")}`);
      log.push(`asker rows: ${JSON.stringify((await rows(asker)).slice(-8)).slice(-6000)}`);
      log.push(`list: ${(await tool("list_sessions", {})).text}`);
      log.push(`bot heard: ${(await texts(bot.session)).slice(-4).join("\n---\n").slice(-4000)}`);
      throw error;
    });
    assert.match(askerDone, /^\[Session finished\]/);
    log.push(`asker finished: ${askerDone}`);
    const reported = await until(async () => (await wakes(reporter)).find(text => text.startsWith("[Session finished]")), "The reporter's turn's end never reached its bot.", 300000, 2000);
    log.push(`reporter finished: ${reported}`);
    assert.equal((reported.match(/^Line/gm) ?? []).length, 3, reported);
    assert.ok(!(await texts(bot.session)).some(text => text.includes("early report")), "its message reached the bot");
    const told = JSON.parse(fs.readFileSync(path.join(home, "agents", "sessions", reporter, "agent.json"), "utf8")).kuvoInstructions["kuvo.started"];
    assert.match(told, /Foreman/);
    console.log(log.join("\n\n"));
  } catch (error) {
    throw new Error([error.message, ...log, box?.log?.()].filter(Boolean).join("\n\n").slice(-20000), { cause: error });
  } finally {
    await seeder?.stop?.();
    await box?.stop();
    await stopFixtureHolders(home);
    await relay.close();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});
