import assert from "node:assert/strict";
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync } from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { request, scratch, until, write } from "./adapter.mjs";
import { generateCurrent } from "./compat/generate.mjs";
import { withAgentFixture } from "./agent-fixture.mjs";

test("saved agent transcript pages honor order and cursor without reopening the agent",
  { timeout: 60000 }, t => {
    const id = "ses_golden_saved";
    const route = `kuvo/agents/api/session/${id}/message`;
    const trace = process.env.KUVO_CONFORMANCE_SESSION_TRANSCRIPT;
    const folderOf = home => path.join(home, "agents", "sessions", id);
    const messages = [
      { id: "msg_a", type: "user", text: "Start here", time: { created: 10 } },
      { id: "msg_b", type: "assistant", agent: "build", model: { providerID: "codex-cli", id: "stand-in" },
        content: [{ type: "text", text: "An answer" }], time: { created: 11, completed: 12 } },
      { id: "msg_c", type: "idle", outcome: "succeeded", time: { created: 13 } },
    ];
    let original;
    return withAgentFixture(t, home => {
      const folder = folderOf(home);
      mkdirSync(folder, { recursive: true });
      write(path.join(folder, "session.json"), JSON.stringify({
        id, projectID: "golden", location: { directory: home },
        time: { created: 10, updated: 13, activity: 13, idle: 13 }, outcome: "succeeded",
        title: "Golden conversation", cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
      }));
      write(path.join(folder, "messages.json"), "[]");
      const file = path.join(folder, "messages-v1.sqlite");
      const db = new DatabaseSync(file);
      try {
        db.exec(`CREATE TABLE message(position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL, insight TEXT, artifacts TEXT);
          CREATE INDEX message_id ON message(id);`);
        const add = db.prepare("INSERT INTO message(position, id, body) VALUES (?, ?, ?)");
        for (const [index, message] of messages.entries()) add.run(index, message.id, JSON.stringify(message));
      } finally {
        db.close();
      }
      original = readFileSync(file);
    }, async (listener, home) => {
      const log = [];
      // (A box with Edit and resend, `agents.edit-resend`, says of each of your messages whether it
      // can be: this one, in a folder that isn't a Git repository (its files stay as they are), can.
      // And it says the files each carries, #5557: none here. A turn's end says its line and tone,
      // here none, #5615.)
      const shown = message => message.type === "user" ? { ...message, canEdit: true, attachments: [] }
        : message.type === "idle" ? { ...message, line: null, tone: null } : message;
      for (const [query, data, next] of [
        ["limit=1", [messages[2]], "desc:msg_c"],
        ["cursor=desc%3Amsg_c&limit=2", [messages[1], messages[0]]],
        ["order=asc&limit=2", messages.slice(0, 2), "asc:msg_b"],
        ["cursor=asc%3Amsg_b&limit=2", [messages[2]]],
        ["cursor=desc%3Amsg_gone", []],
      ]) {
        const answer = await request(listener, "GET", `${route}?${query}`, undefined, { "x-kuvo-from": "app" });
        assert.equal(answer.status, 200, answer.text);
        assert.deepEqual(answer.json, { data: data.map(shown), cursor: next ? { next } : {} });
        log.push({ status: answer.status, data: answer.json.data, cursor: answer.json.cursor });
      }
      const file = readFileSync(path.join(folderOf(home), "messages-v1.sqlite"));
      assert.deepEqual(file, original);
      assert.equal(readFileSync(path.join(folderOf(home), "messages.json"), "utf8"), "[]");
      if (trace) write(trace, JSON.stringify({ log, database: file.toString("base64") }) + "\n", { flag: "wx" });
    });
  });

test("a saved agent conversation's menu, rename, pin, archive and delete",
  { timeout: 60000 }, t => {
    const id = "ses_golden_actions";
    const folderOf = home => path.join(home, "agents", "sessions", id);
    const trace = process.env.KUVO_CONFORMANCE_SESSION_ACTIONS;
    return withAgentFixture(t, home => {
      const folder = folderOf(home);
      mkdirSync(folder, { recursive: true });
      write(path.join(folder, "session.json"), JSON.stringify({
        id, projectID: "golden", agent: "build", model: { providerID: "codex-cli", id: "stand-in" },
        location: { directory: home }, time: { created: 10, updated: 13, activity: 13, idle: 13 },
        outcome: "succeeded", title: "Golden conversation", cost: 0,
        tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
        metadata: { kuvoAgent: "codex", kuvo: { messages: "kept", approval: "askFirst" } },
      }));
      write(path.join(folder, "messages.json"), "[]");
    }, async (listener, home) => {
      const app = { "x-kuvo-from": "app" };
      const log = [];
      const call = async (method, route, body) => {
        let answer;
        for (let tries = 0; tries < 50; tries++) {
          answer = await request(listener, method, route, body, app);
          if (answer.status !== 503) break;
          await new Promise(resolve => setTimeout(resolve, 200));
        }
        log.push({ method, route, status: answer.status, json: answer.json ?? answer.text });
        return answer;
      };
      const saved = () => JSON.parse(readFileSync(path.join(folderOf(home), "session.json"), "utf8"));
      await call("GET", `kuvo/sessions/${id}/actions`);
      await call("POST", `kuvo/sessions/${id}/rename`, { title: "  Renamed  " });
      await call("POST", `kuvo/sessions/${id}/pin`, { pinned: true });
      await call("POST", `kuvo/sessions/${id}/archive`, { archived: true, was: { updated: 1, archived: false } });
      const before = saved();
      await call("POST", `kuvo/sessions/${id}/archive`, { archived: true, was: { updated: before.time.updated, archived: false } });
      await call("GET", `kuvo/sessions/${id}/actions`);
      await call("POST", `kuvo/sessions/${id}/archive`, { archived: false });
      const kept = saved();
      await call("DELETE", `kuvo/sessions/${id}`, {});
      log.push({ kept });
      assert.deepEqual(log.slice(0, -1).map(entry => entry.status), [200, 200, 200, 409, 200, 200, 200, 200]);
      assert.deepEqual(log[0].json.actions.map(action => action.id), ["pin", "rename", "archive", "delete"]);
      assert.deepEqual(log[0].json.actions[3].confirm,
        { title: "Delete “Golden conversation”?", message: "This can’t be undone.", label: "Delete" });
      assert.equal(log[1].json.info.title, "Renamed");
      assert.equal(log[1].json.info.summarize, undefined);
      assert.equal(log[2].json.info.summarize.value, "400000");
      assert.deepEqual(log[5].json.actions.map(action => action.id), ["unarchive", "delete"]);
      // The bridge's own notes survive every metadata replacement.
      assert.deepEqual(kept.metadata, { kuvoAgent: "codex", kuvo: { messages: "kept", approval: "askFirst" },
        "kuvo.pinned": true, "kuvo.archived": false });
      assert.equal(kept.title, "Renamed");
      assert.equal(existsSync(folderOf(home)), false);
      if (trace) write(trace, JSON.stringify(log) + "\n", { flag: "wx" });
    });
  });

test("Storage's Clean Up deletes sessions not used for its age but never a pinned one, and empties the logs",
  { timeout: 60000 }, t => {
    const now = Date.now();
    const seed = (home, id, updated, metadata = {}) => {
      const folder = path.join(home, "agents", "sessions", id);
      mkdirSync(folder, { recursive: true });
      write(path.join(folder, "session.json"), JSON.stringify({
        id, projectID: "golden", agent: "build", model: { providerID: "codex-cli", id: "stand-in" },
        location: { directory: home }, time: { created: updated, updated, activity: updated, idle: updated },
        outcome: "succeeded", title: id, cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
        metadata: { kuvoAgent: "codex", kuvo: { messages: "kept", approval: "askFirst" }, ...metadata },
      }));
      write(path.join(folder, "messages.json"), "[]");
    };
    const old = now - 200 * 86_400_000;
    return withAgentFixture(t, home => {
      seed(home, "ses_cleanOld", old);
      seed(home, "ses_cleanPinned", old, { "kuvo.pinned": true });
      seed(home, "ses_cleanRecent", now - 86_400_000);
      write(path.join(home, "run", "test-clean.log"), "a line\n".repeat(100));
      write(path.join(home, "run", "test-clean.log.previous"), "an older line\n");
    }, async (listener, home) => {
      const app = { "x-kuvo-from": "app" };
      const ask = (method, route, body) => request(listener, method, route, body, app, 30000);
      const row = (page, id) => page.groups.flatMap(group => group.rows).find(row => row.id === id);
      const page = async () => {
        const answer = await ask("GET", "kuvo/settings/storage");
        assert.equal(answer.status, 200, answer.text);
        return answer.json;
      };
      const cleaning = await until(async () => {
        const old = row(await page(), "old-sessions");
        return old?.value?.length && old;
      }, "Storage didn't list the old session.");
      assert.deepEqual(cleaning.value.map(each => each.id), ["ses_cleanOld"]);
      assert.equal(cleaning.actions[0].confirm.button, "Delete");
      assert.match(cleaning.actions[0].confirm.body, /Pinned sessions, bots’ sessions, ones at work and the files in your projects stay\.$/);
      const cleaned = await ask("POST", `kuvo/settings/storage/${cleaning.id}/clean-up`, { was: cleaning.revision });
      assert.equal(cleaned.status, 200, cleaned.text);
      const kept = id => existsSync(path.join(home, "agents", "sessions", id));
      assert.deepEqual(["ses_cleanOld", "ses_cleanPinned", "ses_cleanRecent"].map(kept), [false, true, true]);
      // A longer age: nothing's that old.
      const age = row(await page(), "older-than");
      assert.equal((await ask("PATCH", "kuvo/settings/storage", { row: age.id, was: age.revision, value: "365" })).status, 200);
      assert.match(row(await page(), "old-sessions").title, /^No sessions older than a year$/);
      // Logs: emptied where they're written, an older one gone.
      const logs = row(await page(), "logs");
      assert.ok(logs.value > 0, JSON.stringify(logs));
      const deleted = await ask("POST", `kuvo/settings/storage/${logs.id}/delete`, { was: logs.revision });
      assert.equal(deleted.status, 200, deleted.text);
      assert.equal(readFileSync(path.join(home, "run", "test-clean.log"), "utf8"), "");
      assert.equal(existsSync(path.join(home, "run", "test-clean.log.previous")), false);
    });
  });

test("Storage's Clean Up deletes the archived sessions with their size, and leaves the rest",
  { timeout: 60000 }, t => {
    const now = Date.now();
    const seed = (home, id, metadata = {}, bytes = 0) => {
      const folder = path.join(home, "agents", "sessions", id);
      mkdirSync(folder, { recursive: true });
      write(path.join(folder, "session.json"), JSON.stringify({
        id, projectID: "golden", agent: "build", model: { providerID: "codex-cli", id: "stand-in" },
        location: { directory: home }, time: { created: now, updated: now, activity: now, idle: now },
        outcome: "succeeded", title: id, cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
        metadata: { kuvoAgent: "codex", kuvo: { messages: "kept", approval: "askFirst" }, ...metadata },
      }));
      write(path.join(folder, "messages.json"), "[]");
      if (bytes) write(path.join(folder, "kept"), Buffer.alloc(bytes, 3));
    };
    return withAgentFixture(t, home => {
      seed(home, "ses_archivedOne", { "kuvo.archived": true }, 400000);
      seed(home, "ses_archivedTwo", { "kuvo.archived": true }, 200000);
      seed(home, "ses_open");
    }, async (listener, home) => {
      const app = { "x-kuvo-from": "app" };
      const ask = (method, route, body) => request(listener, method, route, body, app, 30000);
      const row = (page, id) => page.groups.flatMap(group => group.rows).find(row => row.id === id);
      const page = async () => {
        const answer = await ask("GET", "kuvo/settings/storage");
        assert.equal(answer.status, 200, answer.text);
        return answer.json;
      };
      const archived = await until(async () => {
        const shown = row(await page(), "archived-sessions");
        return shown?.value?.length === 2 && /^[\d.]+ KB$/.test(shown.aside ?? "") && shown;
      }, "Storage didn't measure the archived sessions.");
      assert.equal(archived.title, "2 archived sessions");
      assert.ok(Number.parseFloat(archived.aside) >= 600, archived.aside);
      // Asked first in the words deleting them has everywhere.
      assert.deepEqual(archived.actions[0].confirm, { title: "Delete 2 sessions?",
        body: "Their messages and undo snapshots go too. This can’t be undone.", button: "Delete" });
      const deleted = await ask("POST", `kuvo/settings/storage/${archived.id}/delete-archived`, { was: archived.revision });
      assert.equal(deleted.status, 200, deleted.text);
      const kept = id => existsSync(path.join(home, "agents", "sessions", id));
      assert.deepEqual(["ses_archivedOne", "ses_archivedTwo", "ses_open"].map(kept), [false, false, true]);
      const after = row(await page(), "archived-sessions");
      assert.equal(after.title, "No archived sessions");
      assert.equal(after.actions[0].can.why, "None now.");
    });
  });

test("starting a coding agent's conversation saves it with the agent's notes and its task",
  { timeout: 60000 }, t => {
    const trace = process.env.KUVO_CONFORMANCE_AGENT_START;
    return withAgentFixture(t, home => {
      // (Its folder is a project listed here: a folder no project holds is a chat, never a project
      // of its own, PROTOCOL.md "Session lists".)
      mkdirSync(path.join(home, "work"), { recursive: true });
      write(path.join(home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: path.join(home, "work") }] }));
    }, async (listener, home) => {
      const app = { "x-kuvo-from": "app" };
      const folder = path.join(home, "work");
      const model = { providerID: "codex-cli", id: "stand-in" };
      const start = async body => {
        let answer;
        for (let tries = 0; tries < 50; tries++) {
          answer = await request(listener, "POST", "kuvo/sessions", body, app);
          if (answer.status !== 503) break;
          await new Promise(resolve => setTimeout(resolve, 200));
        }
        return answer;
      };
      const saved = id => JSON.parse(readFileSync(path.join(home, "agents", "sessions", id, "session.json"), "utf8"));
      const made = await start({ folder, model, title: "Agent start", approval: "askFirst" });
      assert.equal(made.status, 200, made.text);
      const { session, info } = made.json;
      assert.match(session, /^ses_[0-9a-f]{12}[0-9A-Za-z]{14}$/);
      assert.deepEqual({ ...made.json, session: "<id>", info: undefined },
        { session: "<id>", title: "Agent start", folder, project: "work", info: undefined });
      const header = saved(session);
      assert.equal(header.agent, "build");
      assert.deepEqual(header.model, model);
      assert.equal(header.title, "Agent start");
      assert.equal(header.metadata.kuvoAgent, "codex");
      assert.deepEqual(header.metadata.kuvo, { approval: "askFirst", applied: "askFirst" });
      assert.equal(info.id, session);
      assert.equal(info.summarize.value, "400000");

      const tasked = await start({ folder, model, task: "Say hi", approval: "askFirst" });
      assert.equal(tasked.status, 200, tasked.text);
      const id = tasked.json.session;
      let user;
      await until(async () => {
        const page = await request(listener, "GET", `kuvo/agents/api/session/${id}/message?order=asc&limit=5`, undefined, app);
        user = page.json?.data?.find(message => message.type === "user");
        return Boolean(user);
      }, "the task never reached the conversation");
      assert.equal(user.text, "Say hi");
      assert.deepEqual(user.metadata, { kuvo: { parts: { words: "Say hi" } } });
      const log = {
        made: { ...made.json, session: "<id>", folder: "<folder>",
          info: { ...info, id: "<id>", time: "<time>", location: "<home>", projectID: "<project>" } },
        header: { ...header, id: "<id>", time: "<time>", location: "<home>", projectID: "<project>" },
        tasked: { ...tasked.json, session: "<id>", folder: "<folder>" },
        user: { ...user, id: "<id>", time: "<time>" },
      };
      if (trace) write(trace, JSON.stringify(log) + "\n", { flag: "wx" });
    });
  });

test("the current beta's coding-agent conversation, its waiting message and account open the same",
  { timeout: 90000 }, async t => {
    const golden = scratch();
    t.after(() => rmSync(golden, { recursive: true, force: true }));
    const source = generateCurrent(path.join(golden, "current")).home;
    const trace = process.env.KUVO_CONFORMANCE_AGENT_GOLDEN;
    const id = "ses_golden";
    const app = { "x-kuvo-from": "app" };
    return withAgentFixture(t, home => {
      for (const part of ["sessions/ses_golden", "accounts.json", "codex"]) {
        cpSync(path.join(source, "agents", part), path.join(home, "agents", part), { recursive: true });
      }
    }, async (listener, home) => {
      const get = async route => {
        const answer = await request(listener, "GET", route, undefined, app);
        assert.equal(answer.status, 200, route + ": " + answer.text);
        return answer.json;
      };
      // Its turn was left open: the resident closes it as one a restart cut short.
      const messages = await until(async () => {
        const rows = (await get(`kuvo/agents/api/session/${id}/message?order=asc`)).data;
        return rows.at(-1)?.type === "idle" && rows;
      }, "The golden conversation's open turn was not closed.");
      assert.deepEqual(messages.map(row => [row.type, row.id === "msg_golden" ? row.id : "new"]),
        [["user", "msg_golden"], ["idle", "new"]]);
      assert.equal(messages[0].text, "Keep this conversation.");
      assert.equal(messages[1].outcome, "interrupted");
      assert.equal(messages[1].reason, "restart");
      const queue = await get(`kuvo/sessions/${id}/queue`);
      assert.deepEqual(queue, { paused: false, held: [] });
      // The account index is kept as the TypeScript box wrote it.
      const accounts = readFileSync(path.join(home, "agents", "accounts.json"), "utf8");
      assert.equal(accounts, readFileSync(path.join(source, "agents", "accounts.json"), "utf8"));
      const folder = path.join(home, "agents", "sessions", id);
      const agent = JSON.parse(readFileSync(path.join(folder, "agent.json"), "utf8"));
      assert.equal(agent.threads["codex-cli"].state.codexThread, "thr_golden");
      assert.deepEqual(agent.inbox.map(input => input.id), ["msg_goldeninbox"]);
      // (The header follows the end's row.)
      const header = await until(() => {
        const saved = JSON.parse(readFileSync(path.join(folder, "session.json"), "utf8"));
        return saved.outcome && saved;
      }, "The golden conversation's header did not say how its turn ended.");
      assert.equal(header.outcome, "interrupted");
      if (trace) {
        // (Generated per run: the account's ID and the scratch folder. The
        // bridge also adds an empty Undo record as it closes the turn; Undo is 4.6.)
        const { snapshots, ...kept } = agent;
        assert.deepEqual(snapshots ?? {}, {});
        const log = {
          messages: messages.map(row => row.type === "idle" ? { ...row, id: "<idle>" } : row),
          queue, agent: kept,
          accounts: JSON.parse(accounts).map(account => account.id ? { ...account, id: "<id>" } : account),
          header: { ...header, location: { directory: "<project>" } },
        };
        write(trace, JSON.stringify(log) + "\n", { flag: "wx" });
      }
    });
  });
