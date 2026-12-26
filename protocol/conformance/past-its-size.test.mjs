// What Kuvo keeps has a size we hold ourselves to, never a limit for the person: with every list far
// past its size a command still starts, a message is answered, a bot wakes, Kuvo starts again, and
// nothing that runs or waits is lost. (KUVO_TEST_KEPT: a debug box does here as a released one.)
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import * as claude from "./claude.mjs";
import { leaves, mostOf } from "./kept-files.mjs";
import { saveRunning } from "./running-work.mjs";
import { wakesOf } from "./wakes.mjs";

leaves("**");
const MANY = 60, long = "x".repeat(28_000);
const says = (text, n) => [
  { type: "assistant", parent_tool_use_id: null, session_id: "$SESSION", message: { id: `said_${n}`, role: "assistant", content: [{ type: "text", text }] } },
  claude.result(["$UUID"]),
];

/** Every file with a size is made twice as large as that, and says what it said. */
function outgrow(home) {
  const grown = [];
  for (const entry of fs.readdirSync(home, { recursive: true, withFileTypes: true })) {
    const file = path.join(entry.parentPath, entry.name), name = path.relative(home, file).split(path.sep).join("/");
    const most = entry.isFile() && mostOf(name);
    if (!most || most === Infinity || most > 32 * 1024 * 1024 || !/\.(json|log)$/.test(name)) continue;
    fs.appendFileSync(file, (name.endsWith(".log") ? "A line.\n" : "        ").repeat(most / 4));
    grown.push(name);
  }
  return grown;
}

test("with every list far past its size commands start, messages are answered, a bot wakes and nothing is lost", {
  timeout: 300000, skip: process.platform === "win32" && "The commands are POSIX ones.",
}, async t => {
  const lab = await claude.scriptedClaude({ env: { KUVO_TEST_KEPT: "released" } });
  t.after(() => lab.close());
  write(path.join(lab.home, "box/approval.json"), '{"fullAccess":true,"last":"askFirst","since":10}');
  const bot = path.join(lab.home, "bots/bot_helper"), at = new Date().toISOString();
  write(path.join(bot, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_helper", name: "Helper", job: "Reviews releases", look: { color: "mint", shape: "round", face: "calm" }, created: at, updated: at }));
  write(path.join(bot, "MEMORY.md"), "# Memory\n");
  write(path.join(bot, "session"), "ses_helper");
  lab.seed("ses_helper", { directory: bot, metadata: { kuvo: { bot: "bot_helper" } } });
  for (const [n, words] of ["Begin.", "Go on.", "[Wake-up]", "[Wake-up] Background command ended."].entries()) lab.script(words, [...(n === 0 ? [{ until: "begun" }] : []), ...says(`Answer ${n}.`, n)]);
  await lab.start();
  const ask = async (method, route, body) => {
    const answer = await request(lab.listener, method, route, body, claude.headers, 45000);
    assert.ok(answer.status < 300, `${method} ${route}: ${answer.status} ${answer.text}`);
    return answer.json;
  };
  let calls = 0;
  const run = async (session, command, tries = 40) => {
    const answer = await ask("POST", "kuvo/agent-tools", { name: "run_in_background", arguments: { command, note: "Wait" }, session, operation: `${session}-${++calls}` });
    if (!answer.isError) return;
    if (tries < 2) assert.fail(answer.text);
    await new Promise(resolve => setTimeout(resolve, 500));
    await run(session, command, tries - 1);
  };
  const commands = () => {
    const folder = path.join(lab.home, "run/background-commands");
    return fs.readdirSync(folder).filter(name => name.endsWith(".json")).map(name => readJSON(path.join(folder, name)));
  };
  const made = await ask("POST", "kuvo/sessions", { folder: lab.home, model: { providerID: claude.provider, id: "opus" }, approval: "fullAccess" });
  const session = made.info?.id ?? made.id;
  await lab.prompt(session, "Begin.");
  for (let n = 0; n < MANY; n++) await run(session, `: ${long}; sleep 600`);
  lab.go("begun");
  await lab.idles(session);
  for (const [id, note] of [[session, "Look again tomorrow."], ["ses_helper", "Look at the release."]]) {
    await ask("POST", `kuvo/wakes/${id}`, { due: Math.floor(Date.now() / 1000) + 86400, note });
  }
  // What an agent left running itself is a list Kuvo writes whole: thousands of long ones.
  const left = Array.from({ length: 2000 }, (_, n) => ({ id: `own_${n}`, command: "x".repeat(400), started: Date.now() }));
  saveRunning(lab.home, { [session]: { commands: left } });
  const shown = async () => (await lab.work()).sessions[session]?.commands;
  let count;
  const lists = (many, when) => until(async () => (count = await shown()) === many, () => `${count} are listed ${when}.`, 20000, 100);
  await lists(2000 + MANY, "at first");

  await lab.stop();
  const grown = outgrow(lab.home);
  assert.ok(grown.length > 15, grown.join("\n"));
  await lab.start();
  assert.equal(commands().length, MANY);
  // (A restart ends Kuvo's own commands, and their conversation is told.)
  await lists(2000, "after the restart");
  assert.equal((await ask("GET", "kuvo/sessions/list")).sessions[session].title !== undefined, true);

  await lab.prompt(session, "Go on.");
  await until(async () => claude.texts(await lab.rows(session)).includes("Answer 1."), "The message wasn't answered.", 60000, 200);
  await run(session, "echo started");
  await until(() => commands().length === MANY + 1, "No command started.");
  const [wake] = wakesOf(lab.home, "bot_helper").wakes;
  assert.equal(wake.note, "Look at the release.");
  await ask("POST", "kuvo/wakes/ses_helper/now", { wake: wake.name });
  await lab.idles("ses_helper", 1, "The bot never woke.");
  assert.equal(wakesOf(lab.home, session).wakes.length, 1);
  // Every command's end is told: those the restart ended too.
  await until(() => commands().every(command => command.state !== "running" && command.woken), () => JSON.stringify(commands().filter(command => !command.woken).map(({ state }) => state)), 60000, 200);
  assert.ok(!fs.existsSync(path.join(lab.home, "refused-writes.txt")));
});
