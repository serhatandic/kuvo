// A lead on one computer runs its sessions on another (PROTOCOL.md, "Peers", `call`): it lists them,
// stops one and has one summarized, and the computer they're on tells it their rows. The box under
// test (KUVO_BOX_BIN) holds the sessions; the lead's computer runs KUVO_LEAD_BIN, the current
// box by default, whose agents' tools make the calls.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, keptRows, readJSON, relayAddress, staysAt, until, withoutPersonLine, write } from "./adapter.mjs";
import { asksWhich } from "./acp.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { savedTold } from "./work-store.mjs";
import { askFirst, claudeEnvironment, result, seedSession } from "./claude.mjs";
import { doneRows } from "./done-store.mjs";
import { parkedTimers } from "./idle-counter.mjs";

const leadFile = process.env.KUVO_LEAD_BIN || process.env.KUVO_BOX_BIN;
const lead = fs.existsSync(leadFile) ? boxBinary(leadFile) : null;
// (The TypeScript box doesn't run on native Windows: a lead there is the Rust box's, once it has
// its tools.)
// (On WSL a TypeScript lead's bridge doesn't come up beside a Rust box, and that pairing isn't
// needed there: a Rust lead is checked there instead.)
const wsl = process.platform === "linux" && /microsoft/i.test(fs.existsSync("/proc/version") ? fs.readFileSync("/proc/version", "utf8") : "");
const skip = !lead ? "no lead box (KUVO_LEAD_BIN)"
  : lead.typescript && process.platform === "win32" ? "the TypeScript box doesn't run on native Windows"
  : lead.typescript && wsl ? "on WSL a lead beside the Rust box is a Rust one (KUVO_LEAD_BIN to a Rust box)"
  : false;

test("remote work waits with no calls or remote leads", { timeout: 30000 }, async t => {
  await parkedTimers(t, ["remote-work.round", "remote-work.rows"], 6500);
});

// Studio (the lead's computer, KUVO_LEAD_BIN by default) and Lab (the box under test) joined through the
// relay; `seed` gives each its agent conversations and Lab's files before Lab starts, and `own`
// Studio's own before it does.
async function joined(t, seed, own = () => {}, studioBox = lead) {
  const { computer, leases, relay } = await bench(t, { agents: true });
  const studio = await computer("Studio", studioBox);
  const lab = await computer("Lab");
  fs.mkdirSync(path.join(studio.home, "..", "work"), { recursive: true });
  fs.mkdirSync(path.join(lab.home, "..", "app"), { recursive: true });
  studio.agents.seed("ses_lead", { title: "Lead", directory: path.join(studio.home, "..", "work") });
  own({ studio });
  const main = studio.connect(await studio.start().ready());
  const setup = await main("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "The main did not claim its relay lease.");
  const joinedLab = await lab.join(invite.json.code);
  assert.equal(joinedLab.code, 0, joinedLab.log);
  const studioKey = setup.json.you.key;
  seed({ lab, studioKey });
  const labBox = lab.start();
  const labCall = lab.connect(await labBox.ready());
  const tool = async (name, args = {}) => {
    try {
      const answer = await main("POST", "kuvo/agent-tools", { name, arguments: args, session: "ses_lead" });
      assert.equal(answer.status, 200, answer.text);
      return answer.json;
    } catch (error) {
      throw new Error(`Tool ${name} ${JSON.stringify(args)} failed. Lab: ${labBox.log()}`, {cause:error});
    }
  };
  return { computer, studio, lab, labBox, labCall, main, tool, studioKey, relay };
}

/** What a computer keeps of a conversation (its folder, its queue), for a failure's words. */
const kept = (home, id) => [path.join(home, "agents/sessions", id), path.join(home, "run/queues")].flatMap(folder =>
  fs.existsSync(folder) ? fs.readdirSync(folder, { recursive: true }).map(name => path.join(folder, name))
    .filter(file => fs.statSync(file).isFile()).map(file => `${path.relative(home, file)}: ${fs.readFileSync(file, "utf8").slice(0, 400)}`) : [`${folder}: none`]).join("\n");

/** A computer's run folder: its files, and what its letters and replies say. */
const runFiles = home => {
  const run = path.join(home, "run");
  const files = fs.readdirSync(run, { recursive: true }).map(name => path.join(run, name)).filter(file => fs.statSync(file).isFile());
  return files.map(file => /letter|receipt|outbox|repl|inbox|mail/i.test(file)
    ? `${path.relative(home, file)}: ${fs.readFileSync(file, "utf8").slice(0, 600)}` : path.relative(home, file)).join("\n");
};

const storedSessions = computer => {
  const folder = path.join(computer.home, "agents/sessions");
  return (fs.existsSync(folder) ? fs.readdirSync(folder) : []).flatMap(id => {
    const file = path.join(folder, id, "session.json");
    return fs.existsSync(file) ? [readJSON(file)] : [];
  });
};

async function begin(computer, call, id, text, steps) {
  computer.agents.script(text, steps);
  const sent = await call("POST", `kuvo/agents/api/session/${id}/prompt`, { id: "msg_" + id.slice(4) + text.replace(/\W/g, ""), text }, { "x-kuvo-from": "app" });
  assert.equal(sent.status, 200, sent.text);
  await until(() => computer.agents.prompts().some(prompt => prompt.includes(text)), `The agent never heard ${text}.`, 20000);
}
test("a lead on another computer lists, stops, summarizes and answers its sessions here, and hears their rows", { timeout: 180000, skip }, async t => {
  const work = { startedBy: "ses_lead", line: ["ses_lead"], wake: ["finished"], depth: 1 };
  const app = lab => path.join(lab.home, "..", "app");
  const { studio, lab, labCall, tool } = await joined(t, ({ lab, studioKey }) => {
    lab.agents.seed("ses_build", { title: "Build", directory: app(lab), updated: 20, metadata: { kuvo: work } });
    lab.agents.seed("ses_docs", { title: "Docs", directory: app(lab), updated: 10, metadata: { kuvo: work }, permissions: askFirst });
    lab.agents.seed("ses_mine", { title: "Mine", directory: app(lab), permissions: askFirst });
    // Lab knows the lead lives on Studio, as a start it took from there would have noted.
    write(path.join(lab.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key: studioKey, at: Date.now() } }));
  });
  let last;
  const listed = await until(async () => {
    last = await tool("list_sessions", { all: true });
    return /On Lab/.test(last.text) && last;
  }, () => `The lead never listed its sessions on Lab: ${JSON.stringify(last)}`, 60000, 500);
  assert.equal(listed.isError, false, listed.text);
  assert.match(listed.text, /On Lab, the latest first:\n- Build \(address ses_build\), in app: [^\n]*\n- Docs \(address ses_docs\)/);
  assert.doesNotMatch(listed.text, /ses_mine/, "only the lead's own sessions");

  // Their rows reach the lead's computer, which then knows where each is.
  const rowsAt = () => {
    const folder = path.join(studio.home, "run", "work", "elsewhere");
    for (const name of fs.existsSync(folder) ? fs.readdirSync(folder) : []) {
      const kept = readJSON(path.join(folder, name));
      if (kept?.leads?.ses_lead?.some(row => row.session === "ses_build")) return kept.leads.ses_lead;
    }
    return null;
  };
  const rows = await until(rowsAt, "Lab never told the lead's computer its rows.", 60000, 250);
  const told = rows.map(row => [row.session, row.title, row.startedBy]);
  assert.deepEqual(told, [["ses_build", "Build", "ses_lead"], ["ses_docs", "Docs", "ses_lead"]]);

  // Stopped from there: its turn, through its agent.
  await begin(lab, labCall, "ses_build", "Building", ["hang"]);
  assert.deepEqual(await tool("stop_session", { session: "ses_build" }), { text: "Stopped \"Build\".", isError: false });
  await until(() => lab.agents.sent("session/cancel").length, "Build's turn wasn't stopped on Lab.", 20000);

  // What its sessions there ask, answered from here: within what the lead could do itself.
  const asks = async id => (await labCall("GET", `kuvo/sessions/${id}/asks`, undefined, { "x-kuvo-from": "app" })).json?.asks ?? [];
  // (What the agent heard back to each of its `method` asks.)
  const answers = method => {
    const heard = lab.agents.heard();
    const ids = heard.filter(line => line.asked?.method === method).map(line => line.asked.id);
    return heard.filter(line => ids.includes(line.answer?.id)).map(line => line.answer);
  };
  const options = [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }];
  await begin(lab, labCall, "ses_docs", "Push it", [
    { update: { sessionUpdate: "tool_call", toolCallId: "t1", kind: "execute", title: "Run `git push`", status: "pending", rawInput: { command: "git push" } } },
    { ask: ["session/request_permission", { toolCall: { toolCallId: "t1" }, options }] },
    asksWhich("q1", "Which color?", ["Red", "Blue"]),
  ]);
  const push = await until(async () => (await asks("ses_docs")).find(ask => ask.kind === "permission"), "Docs never asked to push.", 20000);
  assert.deepEqual(await tool("answer_ask", { session: "ses_docs", ask: push.id, decision: "deny", reason: "Not now." }),
    { text: "Denied: git push. \"Docs\" is told why.", isError: false });
  const denied = await until(() => answers("session/request_permission")[0], "Docs never heard the denial.", 20000);
  assert.equal(denied.result?.outcome?.optionId, "no", JSON.stringify(denied));
  const color = await until(async () => (await asks("ses_docs")).find(ask => ask.kind !== "permission"), "Docs never asked its question.", 20000);
  assert.deepEqual(await tool("answer_ask", { session: "ses_docs", ask: color.id, answer: "Blue", reason: "The brand's." }),
    { text: "Answered \"Docs\".", isError: false });
  await until(() => lab.agents.sent("session/prompt").some(message => message.params.prompt.some(({ text = "" }) => text.includes("Which color?") && text.includes("Blue"))),
    "Docs never heard the answer.", 20000);
  const cards = await until(async () => {
    const page = await labCall("GET", "kuvo/agents/api/session/ses_docs/message");
    const shown = page.json?.data.flatMap(row => row.metadata?.kuvo?.news ?? [])
      .filter(card => card.title === "Which color?");
    return shown?.length && shown;
  }, "Docs never showed its answered question.", 20000);
  assert.equal(cards.length, 1);
  assert.ok(cards[0].said.includes("Lead") && cards[0].said.includes("Blue"));
  assert.ok(!cards[0].said.includes("Red"));
  // Summarized from there, by its agent, once it has run.
  const compacted = await tool("compact_session", { session: "ses_docs" });
  assert.equal(compacted.isError, false, compacted.text);
  assert.match(compacted.text, /"Docs"/);
  const kept = readJSON(path.join(lab.home, "agents", "sessions", "ses_docs", "session.json")).metadata.kuvo.answers;
  assert.deepEqual(kept.map(each => [each.ask, each.decision]), [[push.id, "deny"], [color.id, "answer"]]);
  // One of the user's own: only the user answers it.
  await begin(lab, labCall, "ses_mine", "Look around", [
    { update: { sessionUpdate: "tool_call", toolCallId: "t2", kind: "execute", title: "Run `ls`", status: "pending", rawInput: { command: "ls" } } },
    { ask: ["session/request_permission", { toolCall: { toolCallId: "t2" }, options }] },
  ]);
  const mine = await until(async () => (await asks("ses_mine")).find(ask => ask.kind === "permission"), "Mine never asked.", 20000);
  const notMine = await tool("answer_ask", { session: "ses_mine", ask: mine.id, decision: "allow", reason: "Fine." });
  assert.equal(notMine.isError, true);
  assert.match(notMine.text, /"Mine" isn't one of your sessions: only the user answers what it asks\./);
  // Its tools gave it every answer: none comes as a message too.
  await staysAt(0, () => studio.agents.prompts().filter(text => text.includes("[On Lab]")).length, "What a tool answered isn't told again.");
});

test("a lead's permission denial reason reaches a remote session's agent and is kept", { timeout: 120000, skip }, async t => {
  const work = { startedBy: "ses_lead", line: ["ses_lead"], wake: ["finished"], depth: 1 };
  const app = lab => path.join(lab.home, "..", "app");
  const { studio, lab, labBox, labCall, tool } = await joined(t, ({ lab, studioKey }) => {
    lab.agents.seed("ses_docs", { title: "Docs", directory: app(lab), permissions: askFirst, metadata: { kuvo: work } });
    write(path.join(lab.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key: studioKey, at: Date.now() } }));
  });
  // Wait until the lead's computer has heard Docs from Lab.
  const rowsAt = () => {
    const folder = path.join(studio.home, "run", "work", "elsewhere");
    for (const name of fs.existsSync(folder) ? fs.readdirSync(folder) : []) {
      const kept = readJSON(path.join(folder, name));
      if (kept?.leads?.ses_lead?.some(row => row.session === "ses_docs")) return kept.leads.ses_lead;
    }
    return null;
  };
  await until(() => rowsAt(), "Lab never told the lead about Docs.", 60000, 250);
  const options = [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }];
  await begin(lab, labCall, "ses_docs", "Push with reason", [
    { update: { sessionUpdate: "tool_call", toolCallId: "t1", kind: "execute", title: "Run `git push`", status: "pending", rawInput: { command: "git push" } } },
    { ask: ["session/request_permission", { toolCall: { toolCallId: "t1" }, options }] },
    { wait: 100 },
    { update: { sessionUpdate: "tool_call_update", toolCallId: "t1", status: "cancelled" } },
  ]);
  const asks = async id => (await labCall("GET", `kuvo/sessions/${id}/asks`, undefined, { "x-kuvo-from": "app" })).json?.asks ?? [];
  const push = await until(async () => (await asks("ses_docs")).find(ask => ask.kind === "permission"), "Docs never asked.", 20000);
  assert.deepEqual(await tool("answer_ask", { session: "ses_docs", ask: push.id, decision: "deny", reason: "Not now." }),
    { text: "Denied: git push. \"Docs\" is told why.", isError: false });
  const heard = () => {
    const lines = lab.agents.heard();
    const asked = lines.find(line => line.asked?.method === "session/request_permission")?.asked;
    return asked && lines.find(line => line.answer?.id === asked.id)?.answer;
  };
  const denied = await until(() => heard(), "Docs never heard the denial.", 20000);
  assert.equal(denied.result?.outcome?.optionId, "no", JSON.stringify(denied));
  const labRecord = await labBox.ready();
  await until(async () => JSON.stringify(await lab.agents.rows(labRecord, "ses_docs")).includes("Lead: Not now."),
    "Docs' declined tool step did not carry the lead's denial reason.", 20000);
  const folder = path.join(lab.home, "agents", "sessions", "ses_docs", "ask-replies");
  const replies = fs.readdirSync(folder).filter(name => name.endsWith(".json")).map(name => readJSON(path.join(folder, name)));
  assert.equal(replies.find(file => file.reply?.permission === "reject")?.permissionMessage, "Lead: Not now.");
});

// Studio interprets search and page. The previous release used as the lead in the other
// scenarios only asks for the latest sessions, so exercise this build on both computers.
test("a lead on another computer pages through every session of its own here, and finds an old one", { timeout: 180000 }, async t => {
  const kuvo = { startedBy: "ses_lead", line: ["ses_lead"], depth: 1 };
  const now = Date.now(), day = 86_400_000, long = "on the billing export and its receipts ".repeat(6);
  // (A word of their own in each title: a search looks in their folders too.)
  // `count` sessions, the latest made first, all but the first last active days ago.
  const seeded = (computer, name, folder, count) => {
    for (let n = 1; n <= count; n++) {
      computer.agents.seed(`ses_${name}${n}`, { title: `${name}harvester${n}${n % 10 ? "" : ` ${long}`}`, directory: path.join(computer.home, "..", folder),
        created: now - 30 * day - n * 60_000, updated: n === 1 ? now : now - 5 * day, metadata: { kuvo } });
    }
  };
  const { tool } = await joined(t, ({ lab, studioKey }) => {
    seeded(lab, "lab", "app", 130);
    lab.agents.seed("ses_mine", { title: "labharvester of the user's own", directory: path.join(lab.home, "..", "app") });
    write(path.join(lab.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key: studioKey, at: now } }));
  }, ({ studio }) => seeded(studio, "studio", "work", 30), boxBinary());
  const addresses = answer => answer.text.match(/\bses_\w+\b/g) ?? [];
  // Wait for Lab to answer a search beyond the 40 latest sessions it sends unasked.
  let last;
  await until(async () => {
    last = await tool("list_sessions", { search: "LABharvester129" });
    return !last.isError && addresses(last).includes("ses_lab129");
  }, () => `The old session on Lab was never found: ${JSON.stringify(last)}`, 60000, 500);
  assert.deepEqual(addresses(last), ["ses_lab129"]);

  const walked = async (args, expected) => {
    const pages = [];
    let seen = 0;
    while (seen < expected.length) {
      const page = pages.length + 1;
      const answer = await tool("list_sessions", { ...args, page });
      assert.equal(answer.isError, false, answer.text);
      assert.ok(answer.text.length < 7000, `page ${page} is ${answer.text.length} characters`);
      const ids = addresses(answer);
      assert.ok(ids.length > 0, `empty page ${page} after ${seen} sessions`);
      assert.deepEqual(ids, expected.slice(seen, seen + ids.length), `page ${page}`);
      pages.push(ids);
      seen += ids.length;
    }
    const past = await tool("list_sessions", { ...args, page: pages.length + 1 });
    assert.equal(past.isError, true, past.text);
    return pages;
  };
  const numbered = (name, count) => Array.from({ length: count }, (_, n) => `ses_${name}${n + 1}`);
  const lab = numbered("lab", 130);
  const all = [...numbered("studio", 30), ...lab];
  const pages = await walked({ all: true }, all);
  assert.deepEqual(await walked({ all: true }, all), pages, "the same pages again");
  await walked({ search: "labharvester" }, lab);

  // By default only what matters now, with how many more there are on both.
  const short = await tool("list_sessions");
  assert.equal(short.isError, false, short.text);
  assert.deepEqual(addresses(short), ["ses_studio1", "ses_lab1"]);
  assert.match(short.text, /\b158\b/);
});

test("a list of sessions comes back within seconds while two other computers don't answer, with what they last told", {
  timeout: 180000, skip: skip || process.platform === "win32" && "Native Windows has no SIGSTOP/SIGCONT.",
}, async t => {
  const work = { startedBy: "ses_lead", line: ["ses_lead"], depth: 1 };
  // (Shed's is an old one, which isn't listed.)
  const seed = (computer, id, title, key, made = Date.now()) => {
    fs.mkdirSync(path.join(computer.home, "..", "app"), { recursive: true });
    computer.agents.seed(id, { title, directory: path.join(computer.home, "..", "app"), created: made, updated: made, metadata: { kuvo: work } });
    if (key) write(path.join(computer.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key, at: Date.now() } }));
  };
  const { computer, lab, labBox, main, tool, studioKey } = await joined(t, ({ lab, studioKey }) => seed(lab, "ses_build", "Build", studioKey),
    ({ studio }) => seed(studio, "ses_here", "Here"));
  const shed = await computer("Shed");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  const joinedShed = await shed.join(invite.json.code);
  assert.equal(joinedShed.code, 0, joinedShed.log);
  seed(shed, "ses_paint", "Paint", studioKey, Date.now() - 5 * 86_400_000);
  const shedBox = shed.start();
  await shedBox.ready();
  let last;
  const both = async () => {
    last = await tool("list_sessions", { all: true });
    return /On Lab, the latest first:\n- Build/.test(last.text) && /On Shed, the latest first:\n- Paint/.test(last.text);
  };
  await until(both, () => `The lead never listed its sessions on both: ${JSON.stringify(last)}`, 60000, 500);
  const told = each => {
    const file = path.join(each.home, "run", "work", "pushed.json");
    return fs.existsSync(file) && Object.values(readJSON(file)).some(rows => rows.done);
  };
  await until(() => told(lab) && told(shed), "Lab or Shed never told its rows.", 60000, 250);
  // (Still on the relay, as a computer that hangs is.)
  const hung = [labBox, shedBox].map(box => box.child.pid);
  try {
    for (const pid of hung) process.kill(pid, "SIGSTOP");
    const began = performance.now();
    const listed = await tool("list_sessions");
    const took = performance.now() - began;
    assert.ok(took < 9000, `list_sessions took ${Math.round(took)} ms`);
    assert.match(listed.text, /- Here \(address ses_here\)/);
    assert.match(listed.text, /On Lab, as of [^\n]*Lab isn't answering \(it didn't answer in time\)[^\n]*\n- Build \(address ses_build\)/);
    assert.match(listed.text, /\nShed isn't answering \(it didn't answer in time\): nothing it last told of is on this page/);
    assert.doesNotMatch(listed.text, /Paint/);
  } finally {
    for (const pid of hung) process.kill(pid, "SIGCONT");
  }
  await until(both, () => `They never answered again: ${JSON.stringify(last)}`, 60000, 500);
});

test("a lead on another computer starts a session here as if it lived here, then lists, reads and stops it", { timeout: 120000, skip }, async t => {
  const { studio, lab, main, tool, studioKey } = await joined(t, ({ lab }) => {
    const api = path.join(lab.home, "..", "projects", "api");
    fs.mkdirSync(api, { recursive: true });
    write(path.join(lab.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: api, name: "api" }] }));
    lab.agents.script("Fix the sign-in.", ["hang"]);
    lab.agents.script("Go.", ["hang"]);
  });
  // The lead's computer knows Lab takes starts once Lab has said so.
  let last;
  await until(async () => {
    last = await tool("list_projects", { computer: "Lab" });
    return /^(\[On Lab\] )?Projects on Lab:\n- api: /.test(last.text);
  }, () => `Lab's projects never came: ${JSON.stringify(last)}`, 60000, 500);
  const said = await tool("start_session", { computer: "Lab", project: "api", title: "Sign-in", task: "Fix the sign-in." });
  assert.equal(said.isError, false, said.text);
  const made = storedSessions(lab).find(each => each.title === "Sign-in");
  assert.ok(made, "made on Lab");
  assert.match(said.text, new RegExp(`Started "Sign-in" in api \\(address ${made.id}\\)`));
  assert.equal(made.location.directory, fs.realpathSync(path.join(lab.home, "..", "projects", "api")));
  assert.equal(made.metadata.kuvo.startedBy, "ses_lead");
  assert.equal(made.metadata.kuvo.lead.box, "Studio");
  assert.equal(made.metadata.kuvo.lead.key, studioKey);
  assert.match(made.metadata.kuvo.call, /^cal_/);
  const told = await until(() => lab.agents.prompts().find(text => text.includes("Fix the sign-in.")), "Its task never reached it.", 20000, 100);
  // The conversation may first receive its Work Queue instructions. Its
  // own letter header, not that preface, names the remote lead.
  assert.match(told, /^\[Message from [^\]]+ on Studio · ses_lead\]/m);
  assert.match(withoutPersonLine(told), /Fix the sign-in\.$/);
  // Its models, read from here.
  const models = await tool("list_models", { computer: "Lab" });
  assert.equal(models.isError, false, models.text);
  assert.match(models.text, /antigravity\/acp-test \(ACP Test \(Antigravity\)\)/);
  // From here, the lead stops it as one of its own. (Its agent said nothing to its task yet.)
  assert.deepEqual(await until(async () => {
    const stopped = await tool("stop_session", { session: made.id });
    return !stopped.isError && stopped;
  }, "The lead never stopped it.", 30000, 500), {
    text: "Stopped \"Sign-in\". The message it was just given may not have arrived. If read_conversation shows no answer to it, send it again.",
    isError: false,
  });
  await until(() => lab.agents.sent("session/cancel").length === 1, "stopped on Lab");

  // A model it names that Lab has no account for: refused, saying so; nothing made.
  const before = storedSessions(lab).length;
  const refused = await tool("start_session", { computer: "Lab", project: "api", title: "Elsewhere", task: "Try.", model: "nowhere/x" });
  assert.equal(refused.isError, true);
  assert.match(refused.text, /There's no account for nowhere on this machine\. Use list_models to see the models you can use\./);
  assert.equal(storedSessions(lab).length, before);
  // One it names that runs there, with the effort it asks.
  const named = await tool("start_session", { computer: "Lab", project: "api", title: "Named", task: "Go.", model: "antigravity/acp-test" });
  assert.equal(named.isError, false, named.text);
  assert.match(named.text, /Started "Named" in api \(address ses_\w+\): ACP Test \(Antigravity\)\./);
  const working = storedSessions(lab).find(each => each.title === "Named");
  assert.ok(working, "made on Lab");
  assert.deepEqual(working.model, { providerID: "antigravity", id: "acp-test" });

  // The lead is a bot's conversation: its Stop All on Studio reaches Lab, where what's under it
  // that's at work stops.
  const bot = path.join(studio.home, "bots", "bot_lead1");
  write(path.join(bot, "bot.json"), JSON.stringify({ kuvo: 1, id: "bot_lead1", name: "Lead", job: "", look: { color: "mint", shape: "round", face: "calm" }, created: "2026-10-01T09:00:00Z", updated: "2026-10-01T09:00:00Z" }));
  write(path.join(bot, "session"), "ses_lead");
  write(path.join(bot, "via"), "bridge");
  write(path.join(bot, "MEMORY.md"), "# Lead's memory\n");
  fs.mkdirSync(path.join(bot, "wakes"), { recursive: true });
  await until(() => lab.agents.prompts().some(text => withoutPersonLine(text).endsWith("Go.")), "Named never got its task.");
  const stopAll = await main("POST", "kuvo/bots/bot_lead1/stop-all");
  assert.equal(stopAll.status, 200, stopAll.text);
  await until(() => lab.agents.sent("session/cancel").length === 2, "Stop All never reached Lab.", 30000, 250);
});

test("a lead on another computer hears its session's report here once, as the build it left running ends", { timeout: 180000, skip }, async t => {
  const work = { startedBy: "ses_lead", line: ["ses_lead"], wake: ["asks", "finished"], depth: 1 };
  const { studio, lab, tool } = await joined(t, ({ lab, studioKey }) => {
    // (Claude Code there: an agent whose turn ends while its command goes on.)
    lab.env.PATH = claudeEnvironment(boxBinary(), lab.home, lab.env, { turns: true }).PATH;
    seedSession(lab.home, "ses_build", { directory: path.join(lab.home, "..", "app"), metadata: { kuvo: work } });
    write(path.join(lab.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key: studioKey, at: Date.now() } }));
  });
  let last;
  await until(async () => {
    last = await tool("list_sessions", { all: true });
    return /On Lab/.test(last.text);
  }, () => `The lead never listed its sessions on Lab: ${JSON.stringify(last)}`, 60000, 500);
  // (Its agent goes on by itself as its build ends.)
  const say = text => ({ type: "assistant", parent_tool_use_id: null, session_id: "$SESSION", message: { id: "say_" + text.length, role: "assistant", model: "opus", content: [{ type: "text", text }] } });
  const system = (subtype, more) => ({ type: "system", subtype, session_id: "$SESSION", ...more });
  const live = (...tasks) => system("background_tasks_changed", { tasks: tasks.map(task_id => ({ task_id, task_type: "local_bash", description: "In the background" })) });
  write(path.join(lab.env.HOME, "claude-script.json"), JSON.stringify({
    "Build it on Lab": [
      { type: "assistant", parent_tool_use_id: null, session_id: "$SESSION", message: { id: "m_build", role: "assistant", model: "opus",
        content: [{ type: "tool_use", id: "tool_build", name: "Bash", input: { command: "cargo build", run_in_background: true } }] } },
      system("task_started", { task_id: "bg1", task_type: "local_bash", description: "In the background", tool_use_id: "tool_build", is_backgrounded: true }), live("bg1"),
      say("Building on Lab."), result(["$UUID"]),
      { background: [system("task_notification", { task_id: "bg1", status: "completed", tool_use_id: "tool_build", summary: "exit code 0" }), live()], afterFile: "lab-built" },
    ],
    "Claude Code reported these background task notifications:": [say("Built on Lab."), result(["$UUID"])],
  }));
  const sent = await tool("send_message", { to: "ses_build", text: "Build it on Lab" });
  assert.equal(sent.isError, false, sent.text);
  const news = () => studio.agents.prompts().flatMap(text => text.split(/\n\n(?=\[Session )/))
    .filter(text => text.includes("[Session finished]") && text.includes("(address ses_build)"));
  const why = () => `Studio's lead heard: ${JSON.stringify(studio.agents.prompts()).slice(-1500)}\nLab:\n${runFiles(lab.home)}`;
  await until(() => keptRows(lab.home, "ses_build").at(-1)?.type === "idle", why, 60000, 250);
  // An idle session must not be reported as finished while its build is still running.
  await new Promise(resolve => setTimeout(resolve, 8000));
  assert.deepEqual(news(), [], "told while its build ran");
  write(path.join(lab.env.HOME, "lab-built"), "");
  const final = await until(() => news()[0], why, 60000, 250);
  assert.match(withoutPersonLine(final), /:\nBuilding on Lab\.\n\nBuilt on Lab\.$/);
  // The report of the build and the report of its turn must not arrive separately.
  await new Promise(resolve => setTimeout(resolve, 8000));
  assert.equal(news().length, 1, why());
});

test("a stop given while the computer its session is on is away is kept, done once it's back, and its lead hears how it went", { timeout: 300000, skip }, async t => {
  const { studio, lab, labCall, tool, relay, main } = await joined(t, ({ lab, studioKey }) => {
    const work = { startedBy: "ses_lead", line: ["ses_lead"], depth: 1 };
    lab.agents.seed("ses_build", { title: "Build", directory: path.join(lab.home, "..", "app"), metadata: { kuvo: work } });
    write(path.join(lab.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key: studioKey, at: Date.now() } }));
  });
  // Once the lead's computer knows the session is on Lab.
  let last;
  await until(async () => {
    last = await tool("list_sessions", { all: true });
    return /On Lab/.test(last.text);
  }, () => `The lead never listed its sessions on Lab: ${JSON.stringify(last)}`, 60000, 500);
  await begin(lab, labCall, "ses_build", "Build now", ["hang"]);
  const address = relayAddress(Buffer.from(readJSON(path.join(lab.home, "run", "link.json")).secret, "base64url"));
  const reconnect = relay.disconnect(address);
  t.after(reconnect);
  const kept = await until(async () => {
    last = await tool("stop_session", { session: "ses_build" });
    return /kept/.test(last.text) && last;
  }, () => `The stop was never kept: ${JSON.stringify(last)}`, 60000, 1000);
  assert.deepEqual(kept, { text: "Lab isn't answering (it may be asleep, off or offline). Your stop is kept and done when it's back: you'll hear how it went as a message.", isError: false });
  // Let the resident's own 20-second call deadline decide if the relay hasn't reported Lab away yet.
  const { json: asleep } = await main("POST", "kuvo/agent-tools", {
    session: "ses_lead", name: "list_models", arguments: { computer: "Lab" },
  }, undefined, 45000);
  assert.equal(asleep.isError, true);
  assert.match(asleep.text, /Lab isn't answering: it may be asleep, off or offline, so its models can't be read now\. Nothing can wake it from here/);
  reconnect();
  // A kept call goes again once its computer is heard from. The agent is still working there.
  await until(() => lab.agents.sent("session/cancel").length === 1, "The kept stop never reached Lab.", 120000, 250);
  const told = await until(() => studio.agents.prompts().find(text => /Stopped "Build"\./.test(text)),
    "The lead never heard how its stop went.", 60000, 250);
  assert.match(told, /Stopped "Build"\./);
  await staysAt(1, () => studio.agents.prompts().filter(text => /Stopped "Build"\./.test(text)).length, "The lead hears once how its stop went.");
});

/** Lab, stopped at `step` of the next call it takes, and started again once it has. */
async function cutAt({ lab, labBox }, step) {
  await labBox.stop();
  const cut = lab.start(undefined, { KUVO_TEST_SEND_STOP: step });
  await cut.ready();
  // (In an object: returned by itself, whoever awaits this would wait for it.)
  return { back: cut.exited.then(() => lab.start().ready()) };
}

for (const step of ["call-claimed", "call-done"]) {
  test(`a start on another computer that stops at ${step} is never made twice`, { timeout: 300000, skip }, async t => {
    const all = await joined(t, ({ lab }) => {
      const api = path.join(lab.home, "..", "projects", "api");
      fs.mkdirSync(api, { recursive: true });
      write(path.join(lab.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: api, name: "api" }] }));
      lab.agents.script("Fix the sign-in.", ["hang"]);
    });
    const { lab, main, tool } = all;
    const { back } = await cutAt(all, step);
    let last;
    const listed = () => until(async () => {
      last = await tool("list_projects", { computer: "Lab" });
      return /Projects on Lab:\n- api: /.test(last.text);
    }, () => `Lab's projects never came: ${JSON.stringify(last)}`, 90000, 500);
    await listed();
    // (It waits for Lab longer than a request does by itself.)
    const { json: said } = await main("POST", "kuvo/agent-tools", { session: "ses_lead", operation: "start-cut", name: "start_session",
      arguments: { computer: "Lab", project: "api", title: "Sign-in", task: "Fix the sign-in." } }, undefined, 180000);
    // A start whose tool no longer waits isn't sent again: its lead is told to look first.
    assert.match(said.text, /^Couldn't confirm the session started on Lab: .* Check with list_sessions before you start it again\.$/);
    assert.equal(said.isError, true);
    await back;
    await listed();
    assert.equal(storedSessions(lab).filter(each => each.title === "Sign-in").length, step === "call-done" ? 1 : 0);
    assert.ok(lab.agents.prompts().filter(text => text.includes("Fix the sign-in.")).length <= 1);
    // (The lists it was asked for are kept as answered.)
    const begun = doneRows(lab.home, "call").filter(row => row.at === null);
    assert.equal(begun.length, 1, `Lab keeps that it began, and only that: ${JSON.stringify(begun)}`);
    assert.equal(begun[0].answer, null);
  });

  test(`a kept call that stops at ${step} on another computer isn't done again, and its lead hears so once`, { timeout: 300000, skip }, async t => {
    const all = await joined(t, ({ lab, studioKey }) => {
      const work = { startedBy: "ses_lead", line: ["ses_lead"], depth: 1 };
      lab.agents.seed("ses_build", { title: "Build", directory: path.join(lab.home, "..", "app"), metadata: { kuvo: work } });
      write(path.join(lab.home, "run", "work", "homes.json"), JSON.stringify({ ses_lead: { key: studioKey, at: Date.now() } }));
    });
    const { studio, lab, main, tool } = all;
    const { back } = await cutAt(all, step);
    let last;
    await until(async () => {
      last = await tool("list_sessions", { all: true });
      return /On Lab/.test(last.text);
    }, () => `The lead never listed its sessions on Lab: ${JSON.stringify(last)}`, 90000, 500);
    const lists = new Set(doneRows(lab.home, "call").map(row => row.id));
    const { json: said } = await main("POST", "kuvo/agent-tools", { session: "ses_lead", operation: "summary-cut", name: "compact_session",
      arguments: { session: "ses_build" } }, undefined, 180000);
    await back;
    // It's said as the tool's answer or, where that no longer waited, as a message: once.
    const words = "Kuvo can't tell there whether this was already done";
    const heard = () => studio.agents.prompts().filter(text => text.includes(words)).length;
    if (!said.text.includes(words)) {
      assert.match(said.text, /^Lab isn't answering \(.*\)\. Your summary is kept and done when it's back/);
      await until(heard, () => `Its lead never heard how it went: ${JSON.stringify(doneRows(lab.home, "call"))}`, 150000, 250);
    }
    // Its lead's computer has the answer: Lab lets it go, and keeps that it was done.
    let rows;
    await until(() => (rows = doneRows(lab.home, "call").filter(row => !lists.has(row.id))).length === 1 && rows[0].at && rows[0].answer === null,
      () => `The answer is still there: ${JSON.stringify(rows)}`, 90000, 250);
    assert.ok(heard() <= 1);
  });
}

test("a conversation writes to one on another computer and reads its conversation there", { timeout: 180000, skip }, async t => {
  const { studio, lab, labBox, tool } = await joined(t, ({ lab }) => {
    lab.agents.seed("ses_docs", { title: "Docs", directory: path.join(lab.home, "..", "app"), updated: 5, messages: [
      { id: "msg_1", type: "user", text: "Write the release notes.", time: { created: 1 } },
      { id: "msg_2", type: "assistant", content: [{ type: "text", text: "The notes are in NOTES.md." }], time: { created: 2, completed: 2 } },
      { type: "idle", outcome: "succeeded", time: { created: 2 } },
    ] });
  });
  // Once Lab has told the lead's computer who's there.
  let last;
  await until(async () => {
    last = await tool("list_agents");
    return /- Docs \(session, on Lab[^)]*\) address: ses_docs/.test(last.text);
  }, () => `Lab's agents never came: ${JSON.stringify(last)}`, 60000, 500);
  const sent = await tool("send_message", { to: "Docs", text: "Add the new flag." });
  // (With what became of it, for the app to draw by (43677eba7).)
  assert.deepEqual(sent, { text: "On its way to Docs on Lab. Its answer, if it writes one, comes to you as a message.", isError: false,
    sendResult: { outcome: "sent", target: "Docs", words: "It's on its way." } });
  const told = await until(() => lab.agents.prompts().find(text => text.includes("Add the new flag.")), () => "The message never reached Docs: " + JSON.stringify(lab.agents.prompts()) + "\nThe lead heard: " + JSON.stringify(studio.agents.prompts()).slice(-1500) + "\n" + labBox.log().slice(-4000) + "\n" + kept(lab.home, "ses_docs") + "\n" + runFiles(lab.home) + "\nStudio:\n" + runFiles(studio.home), 60000, 250);
  assert.match(withoutPersonLine(told), /(?:^|\n)\[Message from Lead[^\]]* · ses_lead\] \(To answer, use send_message to ses_lead\.\)\n\nAdd the new flag\.$/);
  const read = await tool("read_conversation", { of: "Docs" });
  assert.equal(read.isError, false, read.text);
  assert.match(read.text, /^Docs's conversation \(session, on Lab[^)]*, address ses_docs\), oldest first\./);
  assert.match(read.text, /The notes are in NOTES\.md\./);
});

test("a letter from another computer honors now and explicitly queued delivery", {
  timeout: 120000, skip: skip || (lead?.typescript && "Send Now from another computer is the Rust box's (KUVO_LEAD_BIN to a Rust box)."),
}, async t => {
  const { lab, labCall, tool } = await joined(t, ({ lab }) => {
    lab.agents.seed("ses_docs", { title: "Docs", directory: path.join(lab.home, "..", "app") });
    lab.agents.script("Check now.", [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Heard now." } } }]);
  });
  await begin(lab, labCall, "ses_docs", "Being busy", lab.agents.waitsOnHelper("letter-done"));
  lab.agents.takesSteers("Being busy");
  await until(async () => (await tool("list_agents")).text.includes("address: ses_docs"), "Lab did not announce Docs", 60000, 250);
  const sent = await tool("send_message", { to: "ses_docs", text: "Check now." });
  assert.equal(sent.isError, false, sent.text);
  // The running agent takes a "now" letter while it waits on a subagent, without being stopped.
  await until(() => lab.agents.prompts().some(text => withoutPersonLine(text).endsWith("Check now.")),
    () => "The now letter never reached the running turn: " + JSON.stringify(lab.agents.heard().slice(-8)), 60000, 250);
  await until(async () => (await lab.agents.rows(readJSON(path.join(lab.home, "run", "serve.json")), "ses_docs")).some(row => row.content?.some(part => part.text?.includes("Heard now."))),
    "The now letter was never answered in the running turn.", 20000, 250);
  assert.equal(lab.agents.sent("session/cancel").length, 0);
  const queued = await tool("send_message", { to: "ses_docs", text: "After this turn.", delivery: "queue" });
  assert.equal(queued.isError, false, queued.text);
  await until(async () => {
    const queue = await labCall("GET", "kuvo/agents/api/session/ses_docs/inbox", undefined, { "x-kuvo-from": "app" });
    return queue.json?.data?.some(item => JSON.stringify(item).includes("After this turn."));
  }, "The queued letter did not arrive", 60000, 250);
  assert.equal(lab.agents.sent("session/cancel").length, 0);
  lab.agents.go("letter-done");
  await until(() => lab.agents.prompts().some(text => withoutPersonLine(text).endsWith("After this turn.")), "The queued letter never reached Docs.");
});

// Pair before starting either resident so a released starter can run here too.
async function askPair(t, binary, wake = ["asks"]) {
  const { computer, relay } = await bench(t, { agents: true, presenceEvents: true });
  const studio = await computer("Studio", boxBinary(binary)), lab = await computer("Lab");
  const { main, member } = seedPeerSetup(studio.home, relay.url, 1);
  seedPeerSetup(lab.home, relay.url, 2);
  const directory = machine => {
    const folder = path.join(machine.home, "..", "work");
    fs.mkdirSync(folder, { recursive: true });
    return folder;
  };
  studio.agents.seed("ses_lead", { title: "Lead", directory: directory(studio) });
  lab.agents.seed("ses_pick", { title: "Pick", directory: directory(lab),
    metadata: { kuvo: { startedBy: "ses_lead", line: ["ses_lead"], wake, depth: 1 } } });
  write(path.join(lab.home, "run/work/homes.json"), JSON.stringify({ ses_lead: { key: main.key, at: Date.now() } }));
  const studioBox = studio.start(), labBox = lab.start();
  const call = studio.connect(await studioBox.ready()), labCall = lab.connect(await labBox.ready());
  const tool = async (name, args) => (await call("POST", "kuvo/agent-tools", { name, arguments: args, session: "ses_lead" })).json;
  await until(async () => (await tool("list_sessions", { all: true })).text.includes("ses_pick"), "Lab never listed Pick.", 30000);
  return { studio, lab, labCall, call, tool, relay, main, member };
}

const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
for (const [version, binary] of [["current", leadFile], ["previous release", previous]]) {
  test(`a starter on another computer (${version}) gets two turns before the user hears the question`, {
    timeout: 90000, skip: !binary || skip,
  }, async t => {
    const { studio, lab, labCall, tool } = await askPair(t, binary);
    studio.agents.script("[Session asks]", [{ until: "first" }]);
    await begin(lab, labCall, "ses_pick", "Pick one", [asksWhich("pick", "Which size?", ["Small", "Large"])]);
    const heard = () => studio.agents.inputs().filter(line => line.includes("[Session asks]"));
    const notices = async () => (await labCall("GET", "kuvo/notices")).json.notices.filter(row => row.notice.category === "question" && row.notice.data?.session === "ses_pick");
    const needs = async () => (await labCall("GET", "kuvo/sessions/list")).json.needsYou.map(row => row.session);
    await until(() => heard().length === 1, () => "Missing first delivery. " + JSON.stringify(studio.agents.inputs()).slice(-800), 20000);
    const short = /\(ask (\w{3,8})\)/.exec(heard()[0])?.[1];
    assert.ok(short, heard()[0]);
    const [letter] = Object.values(savedTold(lab.home).sessions.ses_pick.askLetters);
    if (binary === process.env.KUVO_BOX_BIN) assert.equal(letter.legacy, false);
    assert.deepEqual(await notices(), []);
    assert.ok(!(await needs()).includes("ses_pick"));
    const wrong = await tool("answer_ask", { session: "ses_pick", ask: short + "1", answer: "Large", reason: "Plan" });
    assert.ok(wrong.isError && wrong.text.includes(short) && wrong.text.includes("Which size?"), wrong.text);
    studio.agents.script("[Session asks]", [{ until: "second" }]);
    studio.agents.go("first");
    await until(() => heard().length === 2, () => "Missing reminder. " + JSON.stringify(heard()).slice(-800), 20000);
    assert.ok(heard()[1].includes(short) && heard()[1].includes("Which size?"), heard()[1]);
    assert.deepEqual(await notices(), []);
    assert.ok(!(await needs()).includes("ses_pick"));
    studio.agents.go("second");
    await until(async () => (await needs()).includes("ses_pick") && (await notices()).length === 1, "Lab never passed it on.", 20000);
    assert.equal(heard().length, 2);
  });
}

test("a starter on another computer cannot leave an answer without an ID for a different ask", { timeout: 120000 }, async t => {
  const { lab, labCall, call, tool, relay, member } = await askPair(t, process.env.KUVO_BOX_BIN, ["finished"]);
  const reach = async () => (await call("GET", "kuvo/computers")).json.computers.find(row => row.key === member.key)?.reach;
  const route = "kuvo/sessions/ses_pick/asks", app = { "x-kuvo-from": "app" };
  const question = async () => (await labCall("GET", route, undefined, app)).json.asks[0];
  const answer = { session: "ses_pick", answer: "Yes", reason: "Plan" };
  await begin(lab, labCall, "ses_pick", "Choose", [asksWhich("first", "Write?", ["Yes", "No"]), asksWhich("second", "Publish?", ["Yes", "No"])]);
  const first = await until(question, "Missing first ask.", 20000);
  await until(async () => (await tool("list_sessions", { all: true })).text.includes("Write?"), "Lab never listed the first ask.", 30000);
  const reconnect = relay.disconnect(Buffer.from(member.address, "base64url"));
  t.after(reconnect);
  await until(async () => await reach() === "away", "Lab did not go away.", 30000);
  const refused = await tool("answer_ask", answer);
  assert.ok(refused.isError, refused.text);
  const { key, options } = first.questions[0];
  assert.equal((await labCall("POST", route + "/" + encodeURIComponent(first.id), { answers: { [key]: options[0].value } }, app)).status, 200);
  await until(async () => { const next = await question(); return next && next.id !== first.id; }, "Missing second ask.", 20000);
  reconnect();
  await until(async () => await reach() === "connected", "Lab never returned.", 30000);
  await until(async () => (await tool("list_sessions", { all: true })).text.includes("Publish?"), "The answer was applied to the next question.", 20000);
  const live = await tool("answer_ask", { ...answer, answer: "No" });
  assert.equal(live.isError, false, live.text);
});

test("a starter on another computer already blocked on a question can pass on a child's ask without a turn receipt", {
  timeout: 90000, skip: !previous,
}, async t => {
  const { studio, call, lab, labCall } = await askPair(t, previous);
  await begin(studio, call, "ses_lead", "Blocked", [asksWhich("lead", "What next?", ["Start", "Stop"])]);
  const needs = async request => (await request("GET", "kuvo/sessions/list")).json.needsYou.map(row => row.session);
  await until(async () => (await needs(call)).includes("ses_lead"), "The lead never blocked.", 20000);
  await begin(lab, labCall, "ses_pick", "Child", [asksWhich("child", "Which project?", ["App", "Library"])]);
  await until(async () => (await needs(labCall)).includes("ses_pick"), "Both conversations stayed blocked.", 20000);
});

test("my_asks closes the same question after a starter has passed it to the person", { skip, timeout: 90000 }, async t => {
  const { lab, labCall, tool } = await askPair(t, leadFile);
  const session = "ses_pick";
  await begin(lab, labCall, session, "Pick one", [asksWhich("pick", "Which size?", ["Small", "Large"])]);
  const needs = async () => (await labCall("GET", "kuvo/sessions/list")).json.needsYou.some(row => row.session === session);
  const notices = async () => (await labCall("GET", "kuvo/notices")).json.notices.filter(row =>
    row.notice.category === "question" && row.notice.data?.session === session);
  await until(async () => await needs() && (await notices()).length === 1, "Lab never passed it on.", 30000);
  const own = async args => {
    await lab.agents.holdTurn(session, { name: "my_asks", args });
    const said = (await labCall("POST", "kuvo/agent-tools", { session, name: "my_asks", arguments: args })).json;
    await lab.agents.finishTurn(session);
    assert.equal(said.isError, false, said.text);
    return said.text;
  };
  const list = await own({});
  assert.match(list, /Which size/);
  const id = list.split(/\s/)[0];
  await own({ id, why: "I found the size in the notes." });
  await until(async () => !await needs() && !(await notices()).length, "The closed question still needs the person.", 20000);
  const cards = await labCall("GET", "kuvo/sessions/ses_pick/asks", undefined, { "x-kuvo-from": "app" });
  assert.deepEqual(cards.json.asks, []);
  assert.ok((await tool("answer_ask", { session, answer: "Large", reason: "Plan" })).isError);
});
