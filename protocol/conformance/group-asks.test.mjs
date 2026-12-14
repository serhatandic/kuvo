// What a bot asks you while it answers a group chat is the group's too: its card says the group,
// the bell opens the group, the group's row waits on you, and once it's answered anywhere it's
// gone from both computers and the group keeps one quiet line its bots don't read. The group on
// one computer, its bot on another; real residents, a scripted coding agent and a stand-in relay.
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { openLine, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { providers } from "./acp.mjs";

const headers = { "x-kuvo-from": "app" };
const said = text => [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } }];

function bot(here, id, name) {
  const folder = path.join(here.home, "bots", id), dir = path.join(folder, "workspace"), session = "ses_" + id.slice(4);
  fs.mkdirSync(dir, { recursive: true });
  // (It asks before it runs a command, whatever its computer starts bots with.)
  here.agents.seed(session, { directory: dir, title: name, permissions: [{ action: "shell", resource: "*", effect: "ask" }], metadata: { kuvo: { approval: "askFirst", applied: "askFirst" } } });
  write(path.join(folder, "bot.json"), JSON.stringify({ kuvo: 1, id, name, model: { providerID: providers.grok, id: "acp-test" }, created: "2026-10-22T08:00:00Z" }));
  for (const [file, text] of [["session", session], ["via", "bridge"], ["directory", dir], ["MEMORY.md", ""]]) write(path.join(folder, file), text);
  write(path.join(here.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
  return session;
}

/** The bell as a device following it now (its first frame). */
async function bell(record) {
  const line = await openLine(record, "", "kuvo/setup/notices/events", headers, 20000);
  try {
    const first = await line.frames().next();
    assert.equal(first.done, false, "The bell's line ended before its first frame.");
    return first.value;
  } finally {
    line.close();
  }
}

const told = (frame, request) => frame.notices.find(entry => entry.notice.data?.request === request);

const deploy = [
  { update: { sessionUpdate: "tool_call", toolCallId: "t1", kind: "execute", title: "Run `npm run deploy`", status: "pending", rawInput: { command: "npm run deploy" } } },
  { ask: ["session/request_permission", { toolCall: { toolCallId: "t1" }, options: [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }] }] },
];
const where = [{ ask: ["_x.ai/ask_user_question", { toolCallId: "q1", questions: [{ id: "where", question: "Which environment?", options: [{ label: "Staging" }, { label: "Production" }] }] }] }];
const vaultArgs = { need: "the staging deploy token", why: "Deploy the release to staging.", kind: "api-key" };
const token = [
  { update: { sessionUpdate: "tool_call", toolCallId: "v1", kind: "other", title: "mcp__kuvo__vault_ask", status: "in_progress", rawInput: vaultArgs } },
  { until: "vault-given" },
];

/** A group "Team" on Studio with Ada there and Ben on Lab, whose turn plays `steps` then answers;
 * once the user writes, Ben's turn asks. */
async function team(t, steps, otherSteps = []) {
  const { computer, leases } = await bench(t, { agents: true, presenceEvents: true });
  const studio = await computer("Studio"), lab = await computer("Lab");
  const ada = bot(studio, "bot_ada", "Ada");
  studio.agents.script("Check the release", [...otherSteps, ...said("Looks ready to me.")]);
  const studioRun = studio.start(), studioRecord = await studioRun.ready();
  const ask = (method, route, body) => request(studioRecord, method, route, body, headers, 30000);
  const setup = await ask("GET", "kuvo/setup");
  assert.equal(setup.status, 200, setup.text);
  const invite = await ask("POST", "kuvo/computers/add/code", {});
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "Studio never claimed its setup lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const ben = bot(lab, "bot_ben", "Ben");
  lab.agents.script("Check the release", [...steps, ...said("Deployed to staging.")]);
  const labRun = lab.start(), labRecord = await labRun.ready();
  const there = (method, route, body) => request(labRecord, method, route, body, headers, 30000);
  const labKey = (await there("GET", "kuvo/setup")).json.you.key;
  const secret = "fixture-" + randomBytes(18).toString("base64url");
  // (Just joined, its Vault waits a moment to hear whether the others have a list.)
  await until(async () => (await there("POST", "kuvo/vault/items", { kind: "key", name: "STAGING_TOKEN", values: { value: secret } })).status === 200,
    "The Vault item was never added on Lab.", 60000, 500);
  await until(async () => (await ask("GET", "kuvo/groups/joinable")).json?.bots?.some(bot => bot.id === "bot_ben"), "Ben was never announced.", 90000, 500);
  const made = await ask("POST", "kuvo/groups", { name: "Team", members: ["bot_ada", "bot_ben"] });
  assert.equal(made.status, 201, made.text);
  const group = made.json.group.id, route = `kuvo/groups/${group}`;
  const remote = made.json.group.members.find(member => member.id === "bot_ben");
  assert.equal(remote.box, labKey);
  assert.equal(remote.session, ben);
  assert.equal((await ask("POST", route, { text: "Check the release before Friday." })).status, 200);
  const cards = `kuvo/sessions/${ben}/asks`;

  /** Ben's `kind` waits: its card on Lab says the group, both bells have it and open the group,
   * and the group's row waits on you. Answered on Lab, it's gone from all, and the group says `line`. */
  async function asked(kind, answer, line) {
    const card = await until(async () => (await there("GET", cards)).json?.asks?.find(card => card.kind === kind),
      `Ben's ${kind} never waited.`, 90000, 300).catch(async error => {
      const listed = await there("GET", cards);
      error.message += ` Lab lists: ${listed.status} ${listed.text}\nThe group: ${JSON.stringify((await ask("GET", route)).json)}`;
      throw error;
    });
    assert.equal(card.group, group, JSON.stringify(card));
    // The app on Studio follows Ben's cards through Studio, using the key from the group.
    const peer = await openLine(studioRecord, "", `kuvo/peer-session/${remote.box}/${remote.session}/asks/events`, headers, 30000);
    try {
      assert.equal(peer.status, 200);
      const first = await peer.frames().next();
      assert.equal(first.value.asks.find(ask => ask.id === card.id)?.group, group);
    } finally {
      peer.close();
    }
    for (const [record, name] of [[labRecord, "Lab"], [studioRecord, "Studio"]]) {
      const entry = await until(async () => told(await bell(record), card.id), `Ben's ${kind} never reached ${name}'s bell.`, 30000);
      assert.equal(entry.notice.data.group, group);
      assert.equal(entry.notice.data.open, `group:${group}`);
      assert.equal(entry.notice.subtitle, "Team");
      const row = (await bell(record)).bell.find(row => row.id === entry.id);
      assert.equal(row?.open, `group:${group}`);
      assert.equal(row?.session, undefined, "the bell opens the group, not Ben's conversation");
      assert.equal(row?.computer, labKey);
    }
    await until(async () => (await ask("GET", "kuvo/groups")).json?.groups?.find(each => each.id === group)?.asking === true,
      `The group's row didn't wait on you for Ben's ${kind}.`, 30000);
    const answered = await there("POST", `${cards}/${card.id}`, answer(card));
    assert.equal(answered.status, 200, answered.text);
    for (const [record, name] of [[labRecord, "Lab"], [studioRecord, "Studio"]]) {
      await until(async () => !told(await bell(record), card.id), `Ben's answered ${kind} stayed in ${name}'s bell.`, 30000);
    }
    await until(async () => !(await ask("GET", "kuvo/groups")).json?.groups?.find(each => each.id === group)?.asking,
      `The group's row still waited on you after Ben's ${kind}.`, 30000);
    await until(async () => (await ask("GET", route)).json?.messages?.some(message => message.kind === "note" && message.text === line),
      `The group never said “${line}”.`, 30000);
    // (Answered once, it's offered nowhere again.)
    const again = await there("POST", `${cards}/${card.id}`, answer(card));
    assert.equal(again.status, 404, again.text);
  }

  /** The group's text holds no value and nothing typed, and its other bot never reads its lines. */
  async function settled(lines) {
    await until(async () => (await ask("GET", route)).json?.messages?.some(message => message.author === "bot_ben" && message.text === "Deployed to staging."),
      "Ben's answer never reached the group.", 60000);
    const text = JSON.stringify((await ask("GET", route)).json.messages);
    assert.ok(!text.includes(secret), "no Vault value in the group");
    assert.ok(!text.includes("Production"), "no answer that was typed in the group");
    assert.ok(studio.agents.prompts().every(prompt => lines.every(line => !prompt.includes(line))), "the group's other bot doesn't read its quiet lines");
    for (const run of [studioRun, labRun]) assert.ok(!run.log().includes(secret), "no log holds the value");
    assert.equal((await ask("DELETE", route)).status, 200);
  }
  return { studio, studioRecord, ask, ada, group, route, lab, labRun, labRecord, there, ben, asked, settled };
}

test("a bot's permission in a group's turn is the group's, on both computers, until it's answered", { timeout: 200000 }, async t => {
  const { asked, settled } = await team(t, deploy);
  await asked("permission", () => ({ answer: "once" }), "Ben was allowed, this once.");
  await settled(["Ben was allowed"]);
});

test("a bot's question in a group's turn is the group's, and what you typed never reaches the group", { timeout: 200000 }, async t => {
  const { asked, settled } = await team(t, where);
  await asked("question", card => ({ answers: { [card.questions[0].key]: "Production" } }), "Ben’s question was answered.");
  await settled(["question was answered"]);
});

test("a bot's Vault request in a group's turn is the group's, and no value reaches the group", { timeout: 200000 }, async t => {
  const { lab, labRecord, there, ben, asked, settled } = await team(t, token);
  await until(async () => (await lab.agents.rows(labRecord, ben)).some(row => row.content?.some(part => part.name === "kuvo_vault_ask" && part.state?.status === "running")),
    "Ben's Vault request never ran in its turn.", 90000, 200);
  const waiting = there("POST", "kuvo/vault/tools", { session: ben, name: "vault_ask", arguments: vaultArgs });
  waiting.catch(() => {});
  await asked("vault", card => ({ answer: "once", item: card.choices.find(choice => choice.answer === "once")?.item }), "Ben got “STAGING_TOKEN”, this once.");
  assert.equal((await waiting).json.isError, false);
  lab.agents.go("vault-given");
  await settled(["Ben got"]);
});

test("a detached Vault request still belongs to the group after the turn and computer restart", { timeout: 240000 }, async t => {
  const { lab, labRun, labRecord, there, ben, group, route, ask, studioRecord } = await team(t, token);
  await until(async () => (await lab.agents.rows(labRecord, ben)).some(row => row.content?.some(part => part.name === "kuvo_vault_ask" && part.state?.status === "running")),
    "Ben's Vault request never ran in its turn.", 90000, 200);
  const waiting = there("POST", "kuvo/vault/tools", { session: ben, name: "vault_ask", arguments: vaultArgs });
  waiting.catch(() => {});
  const cardRoute = `kuvo/sessions/${ben}/asks`;
  const card = await until(async () => (await there("GET", cardRoute)).json?.asks?.find(card => card.kind === "vault"), "Ben's request didn't arrive.");
  assert.equal(card.group, group);
  lab.agents.go("vault-given");
  await until(async () => (await ask("GET", route)).json?.messages?.some(message => message.author === "bot_ben" && message.text === "Deployed to staging."),
    "The originating group turn did not end.", 60000);
  await labRun.stop();
  const record = await lab.start().ready();
  const resumed = (method, route, body) => request(record, method, route, body, headers, 30000);
  const restored = await until(async () => (await resumed("GET", cardRoute)).json?.asks?.find(each => each.id === card.id), "The group request did not survive its owner restarting.");
  assert.equal(restored.group, group);
  for (const computer of [record, studioRecord]) {
    const entry = await until(async () => told(await bell(computer), card.id), "The request left a computer's bell.");
    assert.equal(entry.notice.data.open, `group:${group}`);
  }
  assert.equal((await ask("GET", "kuvo/groups")).json.groups.find(each => each.id === group).asking, true);
  const item = restored.choices.find(choice => choice.answer === "once" && choice.item)?.item;
  assert.ok(item);
  const given = await resumed("POST", `${cardRoute}/${card.id}`, { answer: "once", item });
  assert.equal(given.status, 200, given.text);
  await until(() => lab.agents.prompts().some(prompt => prompt.includes(card.id) && prompt.includes("STAGING_TOKEN")), "The late answer never reached Ben.", 30000);
  await until(async () => !(await ask("GET", "kuvo/groups")).json.groups.find(each => each.id === group)?.asking, "The group still waits after its request was answered.");
});

test("two bots asking in one group stay independent on both computers", { timeout: 200000 }, async t => {
  const { studio, lab, ask, there, ada, ben, group, studioRecord, labRecord } = await team(t, token, token);
  const members = [
    {box: studio, record: studioRecord, call: ask, session: ada},
    {box: lab, record: labRecord, call: there, session: ben},
  ];
  const running = async member => (await member.box.agents.rows(member.record, member.session)).some(row =>
    row.content?.some(part => part.name === "kuvo_vault_ask" && part.state?.status === "running"));
  // The group speaks one at a time. Once the first turn has gone on without
  // its item, the second can ask while the first request is still waiting.
  const first = await until(async () => {
    for (const member of members) if (await running(member)) return member;
  }, "Neither group bot reached its Vault request.", 90000);
  const open = async member => {
    await until(() => running(member), "The next bot did not reach its Vault request.", 90000);
    const waiting = member.call("POST", "kuvo/vault/tools", {session: member.session, name: "vault_ask", arguments: vaultArgs});
    waiting.catch(() => {});
    const route = `kuvo/sessions/${member.session}/asks`;
    const card = await until(async () => (await member.call("GET", route)).json?.asks?.find(each => each.kind === "vault"), "A bot didn't ask its group.");
    assert.equal(card.group, group);
    return { ...member, route, card, waiting };
  };
  const one = await open(first);
  first.box.agents.go("vault-given");
  const two = await open(members.find(each => each !== first));
  const rows = [one, two];
  assert.notEqual(one.card.session, two.card.session);
  const forCard = (frame, card) => frame.notices.find(entry => entry.notice.data?.request === card.id
    && (entry.notice.data.requestSession ?? entry.notice.data.session) === card.session);
  for (const record of [studioRecord, labRecord]) {
    await until(async () => {
      const frame = await bell(record);
      return rows.every(({card}) => forCard(frame, card));
    }, "A computer's bell missed one of the asks.", 30000);
  }
  const answer = async ({call, route, card}) => {
    const response = await call("POST", `${route}/${card.id}`, { answer: "reject" });
    assert.equal(response.status, 200, response.text);
  };
  await answer(one);
  for (const record of [studioRecord, labRecord]) {
    await until(async () => {
      const frame = await bell(record);
      return !forCard(frame, one.card) && forCard(frame, two.card);
    }, "Answering one bot took the other bot's question away.", 30000);
  }
  assert.equal((await ask("GET", "kuvo/groups")).json.groups.find(each => each.id === group).asking, true);
  await answer(two);
  two.box.agents.go("vault-given");
  await until(async () => !(await ask("GET", "kuvo/groups")).json.groups.find(each => each.id === group)?.asking, "The group kept its mark after both answers.");
});

test("what a bot asks in its own work, outside a group's turn, is never the group's", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const lab = await computer("Lab");
  const ben = bot(lab, "bot_ben", "Ben");
  lab.agents.script("Tidy the notes", [
    { update: { sessionUpdate: "tool_call", toolCallId: "t2", kind: "execute", title: "Run `rm -rf notes/tmp`", status: "pending", rawInput: { command: "rm -rf notes/tmp" } } },
    { ask: ["session/request_permission", { toolCall: { toolCallId: "t2" }, options: [{ optionId: "yes", kind: "allow_once", name: "Allow" }, { optionId: "no", kind: "reject_once", name: "No" }] }] },
    ...said("Tidied."),
  ]);
  const run = lab.start(), record = await run.ready();
  const there = (method, route, body) => request(record, method, route, body, headers, 30000);
  const sent = await there("POST", `kuvo/agents/api/session/${ben}/prompt`, { id: "msg_tidy", text: "Tidy the notes" });
  assert.equal(sent.status, 200, sent.text);
  const card = await until(async () => (await there("GET", `kuvo/sessions/${ben}/asks`)).json?.asks?.[0], "Ben never asked.", 30000);
  assert.equal(card.kind, "permission");
  assert.equal(card.group, undefined, "its own work's ask isn't a group's");
  assert.equal((await there("POST", `kuvo/sessions/${ben}/asks/${card.id}`, { answer: "reject" })).status, 200);
});
