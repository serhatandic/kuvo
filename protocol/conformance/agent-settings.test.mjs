// An agent's `settings_read` and `settings_change`: the settings pages' own rows and actions, and
// what an agent may do with each. Real: the resident, its pages, routes, tools and files, and the
// conversation. Stand-in: the coding agent, scripted.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { openLine, readJSON, until, write } from "./adapter.mjs";

const app = { "x-kuvo-from": "app" };
const everything = [{ action: "*", resource: "*", effect: "allow" }];
const row = (page, id) => page.groups.flatMap(group => group.rows).flatMap(each => [each, ...(each.items ?? [])]).find(each => each.id === id);

/** A computer with a conversation in Ask First and one in Full Access, and their tools. */
async function lab(t, before = () => {}) {
  const { computer } = await bench(t, { agents: true });
  const box = await computer("Lab");
  const directory = path.join(box.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  box.agents.seed("ses_asks", { title: "Asks First", directory });
  box.agents.seed("ses_full", { title: "Full Access", directory, permissions: everything });
  before(box);
  const record = await box.start().ready();
  return { box, record, ...toolsOf(box.connect(record)) };
}

function toolsOf(ask) {
  const call = async (name, args, session) => {
    const answer = await ask("POST", "kuvo/agent-tools", { name, arguments: args, session });
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const read = async (args = {}) => {
    const answer = await call("settings_read", args, "ses_full");
    assert.equal(answer.isError, false, answer.text);
    return answer.text;
  };
  const page = async id => {
    const answer = await ask("GET", `kuvo/settings/${id}`);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  // (Read as an agent reads it: the revision is what the tool's own answer says.)
  const revision = async (page, id, action) => {
    const said = await read({ page, row: id });
    const line = said.split("\n").find(line => line.trim().startsWith(action ? `action ${action}:` : `- ${id}:`));
    return line?.match(/ was=(\S+)/)?.[1];
  };
  const change = async (args, session = "ses_full") => call("settings_change", { was: await revision(args.page, args.row, args.action) ?? "none", ...args }, session);
  return { ask, call, read, page, change, revision };
}

test("a setting easy to put back is changed at once: an open page shows it, and the answer says what it was and is", { timeout: 90000 }, async t => {
  const { record, read, page, change } = await lab(t);
  assert.match(await read(), /- git: Git/);
  assert.match(await read({ find: "branch prefix" }), /page git, row branch-prefix/);
  assert.match(await read({ page: "git" }), /- branch-prefix: Branch prefix = "kuvo\/" \[you can\] was=/);
  const followed = await openLine(record, "", "kuvo/settings/git/events", {}, 45000);
  const frames = followed.frames();
  try {
    assert.equal(row((await frames.next()).value, "branch-prefix").value, "kuvo/");
    for (const [session, value, before] of [["ses_asks", "mira/", "kuvo/"], ["ses_full", "feat/", "mira/"]]) {
      const done = await change({ page: "git", row: "branch-prefix", value }, session);
      assert.equal(done.isError, false, done.text);
      assert.ok(done.text.startsWith(`Git › Branch prefix: it was ${JSON.stringify(before)}, and is now ${JSON.stringify(value)}.`), done.text);
      let shown;
      do shown = row((await frames.next()).value, "branch-prefix").value; while (shown !== value);
      // Put back with what the answer says to send.
      const [, back, was] = done.text.match(/send value (.*) with was=(\S+)\.$/);
      assert.equal(JSON.parse(back), before);
      if (session === "ses_full") {
        const undone = await change({ page: "git", row: "branch-prefix", value: JSON.parse(back), was }, session);
        assert.equal(undone.isError, false, undone.text);
        assert.equal(row(await page("git"), "branch-prefix").value, before);
      }
    }
  } finally { followed.close(); }
  // Each of the others that's an agent's to change.
  for (const [id, setting, value] of [["clock", "time-zone", "Europe/Istanbul"], ["browser", "search-engine", "duckDuckGo"], ["activity", "activity-outputs", false], ["new-sessions", "agent", undefined]]) {
    const before = row(await page(id), setting);
    const to = value ?? before.choices.find(choice => choice.id !== before.value)?.id;
    if (to === undefined) continue;
    const done = await change({ page: id, row: setting, value: to }, "ses_asks");
    assert.equal(done.isError, false, done.text);
    assert.equal(row(await page(id), setting).value, to, setting);
  }
});

test("a change on what's been read before, or one its control wouldn't take, changes nothing", { timeout: 60000 }, async t => {
  const { read, page, change, revision, call } = await lab(t);
  const was = await revision("git", "branch-prefix");
  assert.equal((await change({ page: "git", row: "branch-prefix", value: "one/" })).isError, false);
  const late = await change({ page: "git", row: "branch-prefix", value: "two/", was });
  assert.equal(late.isError, true);
  assert.match(late.text, /changed since you read it\. Now:\n- branch-prefix: Branch prefix = "one\/"/);
  for (const [args, why] of [
    [{ page: "browser", row: "search-engine", value: "no-such-engine" }, /Pick one of its choices/],
    [{ page: "browser", row: "tidies", value: "yes" }, /true or false/],
    [{ page: "git", row: "branch-prefix", value: "one/" }, /already so/],
    [{ page: "git", row: "no-such-row", value: "x", was: "x" }, /no row no-such-row/],
    [{ page: "no-such-page", row: "x", value: "x", was: "x" }, /no settings page/],
    [{ page: "storage", row: "used", action: "format", was: "x" }, /no action format/],
  ]) {
    const refused = args.was ? await call("settings_change", args, "ses_full") : await change(args);
    assert.equal(refused.isError, true, JSON.stringify(args));
    assert.match(refused.text, why);
  }
  assert.equal(row(await page("git"), "branch-prefix").value, "one/");
  assert.match(await read({ page: "models", refresh: true }), /model lists were read again/);
  // What fills the disk is the Storage page's own numbers, once it has them.
  const storage = await until(async () => {
    const said = await read({ page: "storage" });
    return !said.includes("Measuring…") && said.includes("- browser-downloads: Browser downloads · ") && said;
  }, "The storage page never measured.", 30000);
  const shown = await page("storage");
  assert.ok(storage.includes(`- browser-downloads: Browser downloads · ${row(shown, "browser-downloads").aside}\n`), storage);
  assert.ok(storage.includes(row(shown, "logs").line), storage);
  assert.match(storage, /action refresh: Refresh \[you can\]/);
});

test("what's never an agent's is refused with where the person does it, in full access too", { timeout: 60000 }, async t => {
  const { box, ask, call } = await lab(t);
  const never = [
    ["computer", "state", "stop", /Only the person stops Kuvo/], ["computer", "devices", undefined, /in Computers/],
    ["advanced", "remove-kuvo", "remove-kuvo", /Settings › Advanced › Remove Kuvo/], ["advanced", "logs-folder", "show", /Show Logs/],
    ["advanced", "cancel-sandbox", "cancel-sandbox", /pay/], ["accounts", "account-agents-grok-cli", "signIn", /Only the person signs in/],
    ["accounts", "account-agents-grok-cli", "addAnother", /Only the person signs in/], ["mcp", "server-notes", "sign-in", /MCP Servers/],
    ["vault", "items", "add", /Settings › Vault/], ["vault", "pause", undefined, /Settings › Vault/],
  ];
  const before = fs.readdirSync(path.join(box.home, "run")).filter(name => ["stopped", "off"].includes(name));
  for (const session of ["ses_asks", "ses_full"]) for (const [page, id, action, why] of never) {
    const refused = await call("settings_change", { page, row: id, ...(action ? { action } : { value: true }), was: "any", reason: "The user told me to." }, session);
    assert.equal(refused.isError, true, `${page}/${id}/${action}: ${refused.text}`);
    assert.match(refused.text, why);
  }
  const vault = await call("settings_read", { page: "vault" }, "ses_full");
  assert.equal(vault.isError, true);
  assert.match(vault.text, /vault_items/);
  assert.deepEqual(fs.readdirSync(path.join(box.home, "run")).filter(name => ["stopped", "off"].includes(name)), before);
  assert.equal((await ask("GET", "kuvo/info")).status, 200);
});

test("no answer has a secret in it, and none is taken from an agent", { timeout: 90000 }, async t => {
  const secret = "s3cr3t-value-" + "q".repeat(20);
  const { box, ask, read, change, call } = await lab(t, box => {
    write(path.join(box.home, "box", "opencode.json"), JSON.stringify({ mcp: { servers: {
      notes: { type: "local", command: ["notes-server", "--api-key", secret], environment: { NOTES_TOKEN: secret }, disabled: true },
      web: { type: "remote", url: `https://example.test/mcp?key=${secret}`, headers: { Authorization: `Bearer ${secret}` }, disabled: true },
    } } }));
  });
  const servers = (await ask("GET", "kuvo/settings/mcp", undefined, app)).text;
  assert.ok(servers.includes(secret), "The page itself has it for the person's own form.");
  const pages = (await read()).split("\n").filter(line => line.startsWith("- ")).map(line => line.slice(2).split(":")[0]);
  assert.ok(pages.includes("mcp") && !pages.includes("vault"), pages.join());
  for (const id of pages) {
    const said = await read({ page: id });
    assert.ok(!said.includes(secret), `${id}: ${said}`);
    for (const each of said.matchAll(/^\s*- ([^:\s]+(?::(?:session|weekly))?): /gm)) {
      const whole = await call("settings_read", { page: id, row: each[1] }, "ses_full");
      assert.ok(!whole.text.includes(secret), `${id}/${each[1]}: ${whole.text}`);
    }
  }
  assert.ok(!(await read({ find: "server" })).includes(secret));
  assert.match(await read({ page: "mcp", row: "server-notes" }), /values\.environment: .*only the person fills this in/);
  for (const values of [{ environment: [{ key: "A", value: "b" }] }, { command: `notes-server --api-key ${secret}2` }]) {
    const refused = await change({ page: "mcp", row: "server-notes", action: "edit", values });
    assert.equal(refused.isError, true);
    assert.match(refused.text, /takes no keys or passwords/);
    assert.ok(!refused.text.includes(secret));
  }
});

const seen = (session, card, answer) => [`kuvo/sessions/${session}/asks/${card.id}`, { answer, version: card.proposal.version }, app];

/** The one proposal open in a conversation, as its app reads it. */
async function proposal(ask, session, title) {
  let asks;
  return until(async () => {
    asks = (await ask("GET", `kuvo/sessions/${session}/asks`, undefined, app)).json?.asks ?? [];
    return asks.find(each => each.proposal?.kind === "setting" && (!title || each.title.includes(title)));
  }, () => `No card for ${title}: ${JSON.stringify(asks)}`, 20000);
}

test("one that's the person's to decide goes on a card, in full access too, and changes only by their yes", { timeout: 120000 }, async t => {
  const { ask, page, change } = await lab(t);
  const before = row(await page("permissions"), "default-mode");
  const to = before.choices.find(choice => choice.id !== before.value).id;
  for (const session of ["ses_asks", "ses_full"]) {
    const asked = await change({ page: "permissions", row: "default-mode", value: to, reason: "The user told me to." }, session);
    assert.equal(asked.isError, false, asked.text);
    assert.match(asked.text, /Nothing is changed yet/);
    const card = await proposal(ask, session);
    assert.equal(card.proposal.reason, "The user told me to.");
    assert.deepEqual([card.title, card.proposal.line], ["Permissions", "Setting on Lab"]);
    assert.deepEqual(card.proposal.changes.map(({ title, was }) => [title, was]), [[before.title, before.choices.find(choice => choice.id === before.value).title]]);
    assert.ok(card.proposal.accept, JSON.stringify(card));
    assert.equal(row(await page("permissions"), "default-mode").value, before.value, "Asking changes nothing.");
  }
  // Not Now leaves it.
  const first = await proposal(ask, "ses_asks");
  assert.equal((await ask("POST", ...seen("ses_asks", first, "reject"))).status, 200);
  assert.equal(row(await page("permissions"), "default-mode").value, before.value);
  // Yes changes it, through the page's own control.
  const second = await proposal(ask, "ses_full");
  const yes = await ask("POST", ...seen("ses_full", second, "once"));
  assert.equal(yes.status, 200, yes.text);
  assert.equal(row(await page("permissions"), "default-mode").value, to);

  // A row changed meanwhile isn't changed by a yes to how it was.
  const text = "instructions";
  const own = (await page(text)).groups.flatMap(group => group.rows).find(each => ["text", "multiline"].includes(each.kind) && each.can !== false);
  assert.ok(own, "The instructions page has a text to change.");
  const asked = await change({ page: text, row: own.id, value: "Write plainly." });
  assert.equal(asked.isError, false, asked.text);
  const old = await proposal(ask, "ses_full");
  const theirs = await ask("PATCH", `kuvo/settings/${text}`, { row: own.id, value: "Mine.", was: own.revision }, app);
  assert.equal(theirs.status, 200, theirs.text);
  const late = await ask("POST", ...seen("ses_full", old, "once"));
  assert.equal(late.status, 409, late.text);
  assert.equal(row(await page(text), own.id).value, "Mine.");
  // The card says how it is now, and a yes to that is a yes.
  const now = await proposal(ask, "ses_full");
  assert.equal(now.proposal.changes[0].was, "Mine.");
  assert.equal((await ask("POST", ...seen("ses_full", now, "once"))).status, 200);
  assert.equal(row(await page(text), own.id).value, "Write plainly.");
});

test("deleting asks on a card that says what it takes with it, and a subagent's is asked in its main conversation", { timeout: 90000 }, async t => {
  const { ask, read, page, change } = await lab(t, box => {
    const directory = path.join(box.home, "..", "work");
    box.agents.seed("ses_old", { title: "Old plans", directory });
    box.agents.seed("ses_sub", { title: "Helper", directory, parent: "ses_full" });
  });
  assert.equal((await ask("POST", "kuvo/sessions/ses_old/archive", { archived: true }, app)).status, 200);
  const listed = async () => row(await page("archived"), "session-ses_old");
  await until(listed, "The archived session is on its page.", 20000);
  assert.match(await read({ page: "archived" }), /action delete: .*\[asks the person\]/);
  const asked = await change({ page: "archived", row: "session-ses_old", action: "delete" }, "ses_sub");
  assert.equal(asked.isError, false, asked.text);
  const card = await proposal(ask, "ses_full");
  assert.equal(card.proposal.destructive, true);
  assert.match(card.proposal.line, /Old plans.*Lab/);
  assert.ok(card.proposal.warning, JSON.stringify(card));
  assert.ok(await listed(), "Asking deletes nothing.");
  const yes = await ask("POST", ...seen("ses_full", card, "once"));
  assert.equal(yes.status, 200, yes.text);
  await until(async () => !await listed(), "The session was never deleted.", 20000);
});

test("an agent on another computer of the setup asks for a usage limit, and the main computer keeps it", { timeout: 150000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const main = await computer("Studio"), lab = await computer("Lab");
  const primary = main.connect(await main.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json.setup;
  const invite = await primary("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup), "The main computer did not claim a relay lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const directory = path.join(lab.home, "..", "work");
  fs.mkdirSync(directory, { recursive: true });
  lab.agents.seed("ses_full", { title: "Full Access", directory, permissions: everything });
  const { ask, change } = toolsOf(lab.connect(await lab.start().ready()));
  const asked = await change({ page: "usage", row: "cap-default-weekly", value: "80" });
  assert.equal(asked.isError, false, asked.text);
  const caps = async () => (await primary("GET", "kuvo/settings/usage")).json;
  const before = row(await caps(), "cap-default-weekly").value;
  const card = await proposal(ask, "ses_full");
  const yes = await ask("POST", ...seen("ses_full", card, "once"));
  assert.equal(yes.status, 200, yes.text);
  const after = await until(async () => {
    const value = row(await caps(), "cap-default-weekly").value;
    return value !== before && value;
  }, "The main computer never kept the limit.", 30000);
  assert.match(String(after), /80/);
});
