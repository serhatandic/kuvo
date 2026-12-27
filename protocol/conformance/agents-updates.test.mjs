// Updating the coding agents' programs, as every client sees it: Settings › Accounts' rows
// (`kuvo/agents/api/integration`, `metadata.programUpdate` and `metadata.updateAll`), the updates
// (`kuvo/agents/api/kuvo/updates`), the update notices, and the agents' events on the line
// (`kuvo/agents/api/event`). Real: each box, its sessions and its records. Stand-ins: Codex,
// Claude Code and Antigravity (`agy`) (their versions and own updaters, finished when the
// case says), OpenCode's native releases, and npm's registry. Cursor uses a Bun SDK, not a CLI.
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { test } from "node:test";
import { launch, openLine, request, until, write } from "./adapter.mjs";
import { providers as acpProviders, scriptedAcp } from "./acp.mjs";
import { bench } from "./bench.mjs";
import { offShape } from "./match.mjs";
import { provider as claudeProvider, scriptedClaude } from "./claude.mjs";
import { provider, scriptedCodex } from "./codex.mjs";
import { choose } from "./settings-store.mjs";
import { registry } from "./stand-ins/npm-registry.mjs";

const headers = { "x-kuvo-from": "app" };
const updates = "kuvo/agents/api/kuvo/updates";

/** The check of the programs that comes a while after a start, with nobody looking: at once. */
const checksSoon = (box) => { box.env.KUVO_TEST_FIRST_AGENT_CHECK_MS = "0"; };

/** A box with Codex at `installed`, npm's newest `latest`, and (`work`) an account added to it. */
async function withPrograms({ installed, latest, work = false, prepare = () => {} }, check) {
  const npm = await registry(latest);
  const codex = await scriptedCodex();
  try {
    codex.env.KUVO_TEST_NPM_REGISTRY = npm.url;
    write(path.join(codex.root, "codex-version"), installed);
    prepare(codex);
    const listener = await codex.start();
    if (work) {
      const added = await request(listener, "POST", "kuvo/agents/api/kuvo/accounts", { agent: "codex", label: "Work" }, headers);
      assert.equal(added.status, 200, added.text);
      codex.work = added.json.data.providerID;
    }
    const box = {
      codex, npm, listener,
      /** Each account's row, by provider (`fresh`: asked anew). */
      async rows(fresh = false) {
        const answer = await request(box.listener, "GET", "kuvo/agents/api/integration" + (fresh ? "?fresh=1" : ""), undefined, headers, 30000);
        assert.equal(answer.status, 200, answer.text);
        return Object.fromEntries(answer.json.data.map((row) => [row.id, row.metadata]));
      },
      /** The rows asked anew, once its version and the newest have come (a read waits two
       * seconds for them at most, and says them the next time). */
      async known() {
        await box.rows(true);
        return until(async () => {
          const rows = await box.rows();
          return rows[provider].latestVersion && rows;
        }, "Its newest version never came.");
      },
      async ask(route, method = "POST", body = {}) {
        const answer = await request(box.listener, method, route, method === "GET" || method === "DELETE" ? undefined : body, headers, 30000);
        return { status: answer.status, value: answer.json, text: answer.text };
      },
      /** Until its update is no longer under way: how it went. */
      async settled() {
        let row;
        return until(async () => {
          row = (await box.rows())[provider];
          return row.programUpdate && row.programUpdate.state !== "updating" && row;
        }, () => "The update never ended: " + JSON.stringify(row) + "\n" + codex.log(), 30000);
      },
      updatesRun: () => codex.heard().filter((line) => line.update).length,
      async notices() {
        const answer = await box.ask(updates + "/notices", "GET");
        assert.equal(answer.status, 200, answer.text);
        return answer.value.data.notices;
      },
      /** Read anew, until the notices served are `ids` (each read decides them once its versions come). */
      async noticesAre(ids) {
        let now = [];
        await until(async () => {
          await box.rows(true);
          now = (await box.notices()).map((each) => each.id);
          return JSON.stringify(now) === JSON.stringify(ids);
        }, () => `The notices were ${JSON.stringify(now)}, not ${JSON.stringify(ids)}.`);
      },
    };
    await check(box);
  } catch (error) {
    throw new Error([error.message, codex.log()].join("\n"), { cause: error });
  } finally {
    await codex.close();
    await npm.close();
  }
}


// Simulating a real terminal update means the installed executable changed, not just the
// stand-in's version answer. Append a harmless blank line to change its file stamp.
function terminalUpdate(codex, version) {
  write(path.join(codex.root,"codex-version"),version);
  const executable=path.join(codex.root,".local","bin",process.platform==="win32"?"codex.cmd":"codex");
  fs.appendFileSync(executable,process.platform==="win32"?"\r\n":"\n");
}

test("the background version read is cached, and reopening Settings or restarting doesn't run the unchanged binary", {timeout:90000}, () =>
  withPrograms({installed:"1.0.0",latest:"2.0.0",prepare:checksSoon}, async box => {
    const versions=()=>box.codex.heard().filter(line=>line.version).length;
    // The resident now reads versions without the page. The picker does not
    // restart an unchanged executable on top of that background read.
    await until(() => versions() === 1, "The resident did not read the version.");
    const picker = await box.ask("kuvo/models/offered","GET");
    assert.equal(picker.status,200,picker.text);
    assert.equal(versions(),1);
    assert.equal((await box.known())[provider].version,"1.0.0");
    assert.equal(versions(),1);
    await box.rows(true);
    assert.equal(versions(),1);
    await box.codex.stop();
    box.listener=await box.codex.start();
    assert.equal((await box.known())[provider].version,"1.0.0");
    assert.equal(versions(),1);
    terminalUpdate(box.codex,"1.1.0");
    assert.equal((await box.known())[provider].version,"1.1.0");
    assert.equal(versions(),2);
  }));

test("Settings reuses the version the model picker read from the staged program first", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0" }, async box => {
    const versions = () => box.codex.heard().filter(line => line.version).length;
    const picker = await box.ask("kuvo/models/offered", "GET");
    assert.equal(picker.status, 200, picker.text);
    assert.equal(versions(), 1);
    assert.equal((await box.known())[provider].version, "1.0.0");
    assert.equal(versions(), 1, "the installed program and the copy just staged are the same version");
  }));

test("Update All: the box picks a program behind once, answers as it starts, a second client sees it under way, then how it went", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", work: true, prepare: (codex) => {
    codex.go("codex-update-waits");
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
  } }, async (box) => {
    const before = await box.known();
    // Said of the agent's own sign-in: once for its program.
    assert.deepEqual([before[provider].updateAll, before[box.codex.work].updateAll], [true, false]);
    assert.deepEqual([before[provider].version, before[provider].latestVersion, before[provider].outdated, before[provider].updates], ["1.0.0", "2.0.0", true, true]);
    assert.equal(before[provider].updateCommand, "codex update");
    assert.equal(before[provider].programUpdate, undefined);
    // One program shows one update across all its accounts; added accounts still show the version.
    assert.equal(before[box.codex.work].version, "1.0.0");
    assert.equal(before[box.codex.work].latestVersion, undefined);
    assert.equal(before[box.codex.work].outdated, false);
    assert.equal(before[box.codex.work].updates, false);
    assert.equal(before[box.codex.work].updateCommand, undefined);
    assert.equal(before[box.codex.work].programUpdate, undefined);

    // The Mac's Update All: answered while the update still runs.
    assert.deepEqual((await box.ask(updates)).value.data, { updating: ["codex"] });
    // A second client sees it under way and not offered again.
    const during = await box.rows();
    assert.equal(during[provider].programUpdate.state, "updating");
    assert.equal(during[box.codex.work].programUpdate, undefined);
    assert.equal(during[provider].updateAll, false);
    assert.deepEqual((await box.ask(updates)).value.data, { updating: [] });

    box.codex.go("codex-update-go");
    const after = await box.settled();
    assert.equal(after.programUpdate.state, "updated", JSON.stringify(after));
    assert.equal(after.programUpdate.version, "2.0.0");
    assert.deepEqual([after.version, after.outdated, after.updateAll], ["2.0.0", false, false]);
    assert.equal((await box.rows())[box.codex.work].programUpdate, undefined);
    assert.equal(box.updatesRun(), 1);
  }));

test("the bell's update follows the owner's progress and settles in place", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: codex => {
    checksSoon(codex);
    codex.go("codex-update-waits");
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
  } }, async box => {
    const bell = async state => until(async () => {
      const rows = (await box.ask("kuvo/notices", "GET")).value.notices.filter(row => row.notice.data?.service === "codex");
      return rows.length === 1 && rows[0].notice.data.updateState === state && rows[0];
    }, "The update notice never reached " + state, 30000);
    // The resident offers the update before anyone opens Accounts.
    const initial = await bell("available");
    assert.equal(initial.notice.data.action, "update");
    await box.ask(updates + "/" + provider);
    await box.known();
    const running = await bell("updating");
    assert.equal(running.id, initial.id);
    assert.equal(running.notice.data.action, undefined);
    assert.equal(running.notice.data.updateLabel, "Updating…");
    assert.ok(running.notice.data.computerName);
    box.codex.go("codex-update-go");
    const done = await bell("updated");
    assert.equal(done.id, running.id);
    assert.equal(done.notice.data.version, "2.0.0");
    assert.equal(done.notice.data.action, undefined);
    assert.equal(done.notice.data.updateLabel, "Updated");
    // (Its title says the version it has now: nothing repeats it under it.)
    assert.equal(done.notice.body, "");
    await box.codex.stop();
    box.listener = await box.codex.start();
    assert.equal((await bell("updated")).id, done.id);
    box.npm.said.latest = "2.1.0";
    await box.noticesAre(["codex-available-2.1.0"]);
    const offered = await until(async () => {
      const rows = (await box.ask("kuvo/notices", "GET")).value.notices.filter(row => row.notice.data?.service === "codex");
      return rows.length === 1 && rows[0].notice.data.version === "2.1.0" && rows[0];
    }, "The old completed row wasn't replaced.");
    assert.equal(offered.notice.data.action, "update");
    box.codex.go("codex-update-fails");
    await box.ask(updates + "/" + provider);
    const failed = await bell("failed");
    assert.equal(failed.id, offered.id);
    assert.equal(failed.notice.data.action, "update");
    assert.equal(failed.notice.data.updateLabel, "Try Again");
    assert.equal(failed.notice.data.updateError, "The update could not be installed. Look in Settings › Updates.");
    assert.match((await box.settled()).programUpdate.message, /no network/);
  }));

test("Settings › Accounts says why an update failed, without the program's output, and clears it once a retry works", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: codex => {
    // What the updater prints can name the person's folders and keys.
    write(path.join(codex.root, "codex-update-fails"), "EACCES /Users/someone/.codex/auth.json\nOPENAI_API_KEY=sk-fixture-secret\n");
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
  } }, async box => {
    const accountsRow = async () => {
      const tab = await request(box.listener, "GET", "kuvo/settings/tabs/accounts", undefined, headers, 30000);
      assert.equal(tab.status, 200, tab.text);
      const found = tab.json.sections.flatMap(s => s.groups ?? []).flatMap(g => g.rows ?? []).find(r => r.id === `program-${provider}`);
      assert.ok(found, tab.text);
      return found;
    };
    await box.known();
    await box.ask(updates + "/" + provider);
    // The diagnostic stays for those who read it; the reason is made apart from it.
    const outcome = (await box.settled()).programUpdate;
    assert.equal(outcome.state, "failed");
    assert.doesNotMatch(outcome.message, /sk-fixture/);
    const failed = await accountsRow();
    assert.equal(failed.notice.tone, "warning");
    assert.doesNotMatch(failed.notice.words, /[\r\n]|auth\.json|someone|no network/);
    assert.match(failed.value.details.output, /no network/);
    assert.doesNotMatch(JSON.stringify(failed), /sk-fixture/);
    assert.equal(failed.actions.filter(a => a.id === "update").length, 1);

    fs.rmSync(path.join(box.codex.root, "codex-update-fails"));
    await box.ask(updates + "/" + provider);
    await until(async () => (await box.rows())[provider].programUpdate?.state === "updated", "The retry never finished.", 30000);
    const retried = await accountsRow();
    assert.equal(retried.notice, undefined, JSON.stringify(retried));
    assert.equal(retried.versionWords, "2.0.0");
  }));

for (const fails of [false, true]) test(`a newer version replaces an updating row without inheriting the older ${fails ? "failure" : "success"}`, { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: codex => {
    codex.go("codex-update-waits");
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
  } }, async box => {
    await box.known();
    await box.ask(updates + "/" + provider);
    let running;
    const bell = async state => until(async () => {
      const rows = (await box.ask("kuvo/notices", "GET")).value.notices.filter(row => row.notice.data?.service === "codex");
      return rows.length === 1 && rows[0].notice.data.version === "2.1.0" && rows[0].notice.data.updateState === state && rows[0];
    }, "The new version never reached " + state);
    try {
      // The installer has already chosen the earlier version and is waiting on its gate.
      await until(() => box.updatesRun() === 1, "The first update never reached its installer.");
      box.npm.said.latest = "2.1.0";
      await box.noticesAre(["codex-available-2.1.0"]);
      running = await bell("updating");
      if (fails) box.codex.go("codex-update-fails");
    } finally {
      // Release the stand-in even if a preceding assertion fails, so cleanup cannot mask it.
      box.codex.go("codex-update-go");
      await box.settled();
    }
    const offered = await bell("available");
    assert.equal(offered.id, running.id);
    assert.equal(offered.notice.data.from, fails ? "1.0.0" : "2.0.0");
    assert.equal(offered.notice.data.updateError, undefined);
    assert.equal(offered.notice.data.action, "update");
  }));

test("an interrupted update settles after the owner restarts", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: codex => {
    write(path.join(codex.home, "agents", "update-notices.json"), JSON.stringify({
      versions: { codex: "1.0.0" },
      notices: [{ id: "codex-available-2.0.0", program: "codex", name: "Codex",
        kind: "available", version: "2.0.0", from: "1.0.0", at: 1,
        provider, updates: true, progress: { state: "updating" } }],
    }));
  } }, async box => {
    const row = await until(async () => {
      const bell = (await box.ask("kuvo/notices", "GET")).value;
      return bell.notices.find(entry => entry.notice.data?.updateState === "failed");
    }, "The interrupted update never settled.");
    assert.equal(row.notice.data.notice, "codex-available-2.0.0");
    assert.equal(row.notice.data.action, "update");
    assert.equal(row.notice.data.updateError, "The update was interrupted. Try again.");
    await box.known();
    write(path.join(box.codex.root, "codex-update-to"), "2.0.0");
    await box.ask(updates + "/" + provider);
    const done = await until(async () => {
      const bell = (await box.ask("kuvo/notices", "GET")).value;
      return bell.notices.find(entry => entry.notice.data?.updateState === "updated");
    }, "Retrying the interrupted update never settled.");
    assert.equal(done.id, row.id);
    assert.equal(done.notice.data.action, undefined);
  }));

test("an interrupted update already installed settles to Updated on restart", { timeout: 90000 }, () =>
  withPrograms({ installed: "2.0.0", latest: "2.0.0", prepare: codex => {
    write(path.join(codex.home, "agents", "update-notices.json"), JSON.stringify({
      versions: { codex: "1.0.0" },
      notices: [{ id: "codex-available-2.0.0", program: "codex", name: "Codex",
        kind: "available", version: "2.0.0", from: "1.0.0", at: 1,
        provider, updates: true, progress: { state: "updating" } }],
    }));
  } }, async box => {
    const row = await until(async () => {
      const bell = (await box.ask("kuvo/notices", "GET")).value;
      return bell.notices.find(entry => entry.notice.data?.updateState === "updated");
    }, "The installed version did not settle the interrupted update.");
    assert.equal(row.notice.data.notice, "codex-available-2.0.0");
    assert.equal(row.notice.data.action, undefined);
  }));

test("one that fails says why to every client, and is offered again until the version moves on", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "1.1.0", work: true, prepare: (codex) => codex.go("codex-update-fails") }, async (box) => {
    await box.known();
    assert.deepEqual((await box.ask(updates + "/" + provider)).value.data, { updating: ["codex"] });
    const failed = await box.settled();
    assert.equal(failed.programUpdate.state, "failed");
    assert.equal(failed.programUpdate.message, "Codex is still 1.0.0 after “codex update”.\n\nno network");
    assert.equal(failed.updateAll, true);
    // A failed update is shown once for the program, never repeated on added accounts.
    assert.equal((await box.rows())[box.codex.work].programUpdate, undefined);
    // Updated in a terminal since: no longer news.
    terminalUpdate(box.codex, "1.1.0");
    assert.equal((await box.rows(true))[provider].programUpdate, undefined);
  }));

test("why one failed, seen on one client, is gone for every client; one seen before a newer outcome leaves that one", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "1.1.0", prepare: (codex) => codex.go("codex-update-fails") }, async (box) => {
    await box.known();
    await box.ask(updates + "/" + provider);
    const failed = (await box.settled()).programUpdate;
    // Seen on an older outcome: this one stays.
    assert.equal((await box.ask(`${updates}/${provider}?at=${failed.at - 1}`, "DELETE")).status, 200);
    assert.equal((await box.rows())[provider].programUpdate.state, "failed");
    assert.equal((await box.ask(`${updates}/${provider}?at=${failed.at}`, "DELETE")).status, 200);
    const now = (await box.rows())[provider];
    assert.equal(now.programUpdate, undefined);
    assert.equal(now.updateAll, true);
  }));

test("an update asked for goes on after the client stops waiting, a client opened again sees it, then that it was already the newest; the old way of asking is gone", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "1.0.0", prepare: (codex) => codex.go("codex-update-waits") }, async (box) => {
    await box.rows(true);
    assert.deepEqual((await box.ask(updates + "/" + provider)).value.data, { updating: ["codex"] });
    assert.equal((await box.rows())[provider].programUpdate.state, "updating");
    // Asked again meanwhile: the one under way.
    assert.deepEqual((await box.ask(updates + "/" + provider)).value.data, { updating: ["codex"] });
    box.codex.go("codex-update-go");
    const after = await box.settled();
    assert.equal(after.programUpdate.state, "current", JSON.stringify(after));
    assert.equal(after.programUpdate.version, "1.0.0");
    // The way a Mac of 0.7 or before asked, waiting for its answer, is no route now.
    assert.equal((await box.ask(`kuvo/agents/api/integration/${provider}/update`)).status, 404);
    assert.equal(box.updatesRun(), 1);
  }));

test("a program under someone else's node_modules isn't the box's to update, alone or in Update All", { skip: process.platform === "win32" && "Links to programs are Unix's here.", timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "1.1.0", prepare: (codex) => {
    const bin = path.join(codex.root, ".local", "bin");
    const project = path.join(codex.root, "project", "node_modules", "codex-wrapper");
    fs.mkdirSync(project, { recursive: true });
    fs.renameSync(path.join(bin, "codex"), path.join(project, "codex"));
    fs.symlinkSync(path.join(project, "codex"), path.join(bin, "codex"));
  } }, async (box) => {
    const row = (await box.known())[provider];
    assert.deepEqual([row.outdated, row.updates, row.updateAll, row.updateCommand], [true, false, false, undefined]);
    assert.deepEqual((await box.ask(updates)).value.data, { updating: [] });
    assert.equal(box.updatesRun(), 0);
  }));

test("a bot's reply is system-only, but an agent update is news for the bell", { timeout: 120000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: codex => {
    write(path.join(codex.home, "bin", "bot-words.json"), fs.readFileSync(new URL("../../box/resources/shared/bot-words.json", import.meta.url)));
    write(path.join(codex.root, ".codex", "models_cache.json"), JSON.stringify({ models: [{ slug: "gpt-test", display_name: "GPT Test", visibility: "list", priority: 0 }] }));
    // The previous release kept both kinds of news together, with no destination.
    write(path.join(codex.home, "run", "notices", "told.json"), JSON.stringify(
      ["report", "finished", "message", "usage"].map(category => ({
        id: "ntc_old_" + category, at: Date.now(), notice: { category, title: "Old news", body: "Earlier." }
      }))
    ));
  } }, async box => {
    const { codex } = box;
    const ask = (method, route, body) => request(box.listener, method, route, body, headers, 45000);
    const history = async () => {
      const result = await ask("GET", "kuvo/notices");
      assert.equal(result.status, 200, result.text);
      return result.json.notices;
    };
    const destinations = entries => entries.filter(entry => entry.id.startsWith("ntc_old_"))
      .map(entry => [entry.notice.category, entry.notice.data?.bell ?? "1"]);
    const expected = [["report", "0"], ["finished", "0"], ["message", "0"], ["usage", "1"]];
    // Legacy entries have the right destinations immediately on startup, before any new save.
    assert.deepEqual(destinations(await history()), expected);
    await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(each => each.providerID === provider && each.id === "gpt-test"), "The bot's model was never offered.", 45000, 250);
    const made = await ask("POST", "kuvo/bots", { name: "Scout", model: { providerID: provider, id: "gpt-test" }, request: "notice-destinations" });
    assert.equal(made.status, 201, made.text);
    const { session } = made.json.bot;
    await codex.idles(session);
    codex.script("How is the build?", [["item/completed", { item: { type: "agentMessage", id: "reply", text: "The build passed." } }]]);
    const sent = await ask("POST", `kuvo/sessions/${session}/send`, { id: "msg_bellReply", words: "How is the build?", delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
    const reply = await until(async () => (await history()).find(entry => entry.notice.thread === session && entry.notice.body === "The build passed."), "The system notification for the bot's reply was lost.", 30000, 100);
    assert.equal(reply.notice.category, "report");
    assert.equal(reply.notice.data.bell, "0", "A bot's reply must never enter the bell.");
    const saved = JSON.parse(fs.readFileSync(path.join(codex.home, "run", "notices", "told.json"), "utf8"));
    assert.deepEqual(destinations(saved), expected);
    assert.equal(saved.find(entry => entry.id === reply.id).notice.data.bell, "0");
    await box.known();
    const update = await until(async () => (await history()).find(entry => entry.notice.category === "update" && entry.notice.data?.notice === "codex-available-2.0.0"), "The update did not reach the notice stream.", 30000, 100);
    assert.equal(update.notice.title, "Codex 2.0.0 is available");
    assert.notEqual(update.notice.data.bell, "0");
    // It names its agent, offers Update, and is worth a system notification too.
    const { computerID, computerName, ...data } = update.notice.data;
    assert.ok(computerID && computerName, "The update did not name its computer.");
    assert.equal(update.notice.subtitle, computerName);
    assert.deepEqual(data, { notice: "codex-available-2.0.0", pending: "1", service: "codex", provider, version: "2.0.0", from: "1.0.0", update: "available", updateState: "available", updateLabel: "Update", action: "update" });
    const line = await openLine(box.listener, "", "kuvo/setup/notices/events", headers, 30000);
    try {
      assert.equal(line.status, 200);
      const { value: frame } = await line.frames().next();
      const related = frame.notices.filter(entry => [reply.id, update.id].includes(entry.id));
      assert.equal(related.length, 2);
      assert.deepEqual(related.filter(entry => entry.notice.data?.bell !== "0").map(entry => entry.id), [update.id]);
    } finally { line.close(); }

    // The pending update lives only in its own durable store, not transient news. A
    // restarted resident serves the same notice without duplicating the reply.
    await codex.stop();
    const file = path.join(codex.home, "run", "notices", "told.json");
    const kept = JSON.parse(fs.readFileSync(file, "utf8"));
    assert.ok(!kept.some(entry => entry.notice.category === "update"));
    box.listener = await codex.start();
    const updates = await until(async () => {
      const entries = (await history()).filter(entry => entry.notice.data?.notice === "codex-available-2.0.0");
      return entries.length && entries;
    }, "The update decision was not recovered from its own store.", 30000, 100);
    assert.equal(updates.length, 1);
    assert.equal(updates[0].id, update.id);
    assert.equal(updates[0].at, update.at);
    assert.equal(updates[0].notice.data?.bell === "0", false);
    assert.deepEqual((await history()).filter(entry => entry.id === reply.id), [reply]);
  }));

test("a cached reply from an older computer is system-only, but its update remains in the bell", { timeout: 90000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const resident = studio.start();
  const ask = studio.connect(await resident.ready());
  const setup = await ask("GET", "kuvo/setup");
  const invite = await ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "Studio didn't claim its lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  const peer = await until(async () => (await ask("GET", "kuvo/setup")).json.computers?.find(each => each.name === "Lab"),
    "Lab never joined Studio's setup.");
  await resident.stop();

  // Studio has an older box's last copy, with neither destination marked.
  const at = Date.now();
  write(path.join(studio.home, "run", "peers", peer.key, "notices-v1.json"), JSON.stringify({
    at, seen: at, telling: true, notices: [
      { id: "ntc_peerReply", at, notice: { category: "report", body: "Yes.", data: { session: "ses_peer" } } },
      { id: "ntc_peerUpdate", at, notice: { category: "update", title: "Codex 2.0.0 is available", body: "You have 1.0.0.", data: { from: "1.0.0", update: "available" } } },
    ],
  }));
  const listener = await studio.start().ready();
  const line = await openLine(listener, "", "kuvo/setup/notices/events", headers, 30000);
  try {
    assert.equal(line.status, 200);
    const { value: frame } = await line.frames().next();
    const related = frame.notices.filter(entry => entry.computer.id === peer.key);
    assert.deepEqual(related.map(entry => [entry.id, entry.notice.category, entry.notice.data?.bell ?? "1"]),
      [["ntc_peerReply", "report", "0"], ["ntc_peerUpdate", "update", "1"]]);
    assert.equal(related[0].notice.body, "Yes.");
    assert.equal(related[0].notice.data.session, "ses_peer");
    const update = frame.bell.find(row => row.id === "ntc_peerUpdate");
    assert.equal(update.detail, "Lab");
    assert.ok(update.atWords);
  } finally { line.close(); }
});

test("update notices are shared, seen without removal, dismissed individually and cleared across computers", { timeout: 120000 }, async t => {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  write(path.join(studio.home, "agents", "update-notices.json"), JSON.stringify({
    versions: { codex: "1.2.0" },
    notices: [{ id: "codex-available-2.0.0", program: "codex", name: "Codex", kind: "available",
      version: "2.0.0", from: "1.2.0", at: Date.now() - 86400000, provider, updates: true }],
  }));
  let studioResident = studio.start();
  const studioListener = await studioResident.ready();
  const main = studio.connect(studioListener);
  const setup = await main("GET", "kuvo/setup");
  const invite = await main("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), "Studio didn't claim its lease.");
  const joined = await lab.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);

  // The updater's real persisted format after discovering a version yesterday. No app
  // was following Lab then, and ordinary news from that time would already have expired.
  const at = Date.now() - 86400000;
  const id = "codex-available-2.0.0";
  write(path.join(lab.home, "agents", "update-notices.json"), JSON.stringify({
    versions: { codex: "1.0.0" },
    notices: [{ id, program: "codex", name: "Codex", kind: "available", version: "2.0.0",
      from: "1.0.0", at, provider, updates: true },
      { id: "antigravity-available-2.0.0", program: "antigravity", name: "Antigravity", kind: "available", version: "2.0.0",
        from: "1.0.0", at: at + 1, provider: "antigravity", updates: true }],
  }));
  let resident = lab.start();
  let member = lab.connect(await resident.ready());
  const peer = (await member("GET", "kuvo/setup")).json.you.key;
  const local = await member("GET", "kuvo/notices", undefined, headers);
  assert.equal(local.status, 200, local.text);
  const pending = local.json.notices.filter(entry => entry.notice.data?.notice === id);
  assert.equal(pending.length, 1, local.text);
  assert.deepEqual(pending[0].notice.data, {
    notice: id, pending: "1", provider, service: "codex", version: "2.0.0",
    update: "available", updateState: "available", updateLabel: "Update", action: "update", from: "1.0.0", computerID: peer, computerName: "Lab",
  });
  assert.equal(pending[0].notice.subtitle, "Lab");
  assert.equal(pending[0].notice.title, "Codex 2.0.0 is available");
  assert.equal(pending[0].at, at);

  // An app connected to Studio sees the same notice, with the computer to reach for both
  // the action and the acknowledgement. Keep the line open to see the acknowledgement.
  const line = await openLine(studioListener, "", "kuvo/setup/notices/events", headers, 60000);
  try {
    assert.equal(line.status, 200);
    const frames = line.frames();
    let heard;
    for (;;) {
      const { value: frame, done } = await frames.next();
      if (done) break;
      const matches = frame.notices.filter(entry => entry.notice.data?.notice === id && entry.computer.id === peer);
      if (!matches.length) continue;
      assert.equal(matches.length, 1, JSON.stringify(matches));
      heard = matches[0];
      const offers = frame.bell.filter(row => row.action?.id === "update");
      assert.deepEqual(offers.map(row => row.detail).sort(), ["Lab", "Lab", "Studio"]);
      assert.ok(offers.every(row => row.action.primary === false && row.atWords));
      assert.deepEqual(frame.updateAll.ids, offers.map(row => row.id));
      break;
    }
    assert.ok(heard, "Lab's old but unseen update never reached Studio.");
    assert.deepEqual(heard.computer, { id: peer, name: "Lab" });
    assert.equal(heard.id, pending[0].id);
    // A damaged store must not say it saved the acknowledgement. Leave the file
    // as it was so a later acknowledgement can still save the seen ID.
    const keptFile = path.join(lab.home, "agents", "update-notices.json");
    const kept = fs.readFileSync(keptFile);
    write(keptFile, "{broken");
    const broken = await member("DELETE", `${updates}/notices/${id}`, undefined, headers);
    assert.equal(broken.status, 503, broken.text);
    assert.equal(broken.json.message, "Could not save the update as seen.");
    write(keptFile, kept);
    // Beta.56's acknowledgement is still accepted, but may only mark seen.
    const ack = await member("DELETE", `${updates}/notices/${id}`, undefined, headers);
    assert.equal(ack.status, 200, ack.text);
    const next = async predicate => {
      for (;;) {
        const { value: frame, done } = await frames.next();
        assert.ok(!done, "Studio stopped receiving the setup's notices.");
        if (predicate(frame)) return frame;
      }
    };
    const seen = await next(frame => frame.notices.some(entry => entry.id === heard.id && entry.notice.data?.seen === "1"));
    assert.equal(seen.notices.find(entry => entry.id === heard.id).notice.data.action, "update");
    const agy = seen.notices.find(entry => entry.notice.data?.service === "antigravity");
    assert.ok(agy);
    const studioCodex = seen.notices.find(entry => entry.id !== heard.id && entry.notice.data?.notice === id);
    assert.ok(studioCodex, "The other computer's same update must remain a separate actionable row.");
    assert.equal(studioCodex.notice.data.from, "1.2.0");

    // The new app marks the displayed IDs seen through whichever computer it follows.
    const seenAll = await main("POST", "kuvo/setup/notices/seen", { ids: [agy.id, studioCodex.id] }, headers);
    assert.equal(seenAll.status, 200, seenAll.text);
    assert.equal(offShape("POST", "kuvo/setup/notices/seen", seenAll), null);
    await until(async () => (await member("GET", "kuvo/notices", undefined, headers)).json.notices.some(entry => entry.id === agy.id && entry.notice.data?.seen === "1"),
      "Lab did not learn the seen state from Studio.");
    assert.deepEqual((await member("GET", `${updates}/notices`, undefined, headers)).json.data.notices, []);
    assert.equal((await main("GET", "kuvo/notices", undefined, headers)).json.notices.find(entry => entry.id === studioCodex.id).notice.data.seen, "1");

    // Seen state survives a restart on the computer that owns the notices.
    await resident.stop();
    resident = lab.start();
    member = lab.connect(await resident.ready());
    const seenAgain = (await member("GET", "kuvo/notices", undefined, headers)).json.notices;
    assert.equal(seenAgain.find(entry => entry.id === agy.id).notice.data.seen, "1");
    assert.equal(seenAgain.find(entry => entry.id === heard.id).notice.data.seen, "1");

    const dismissed = await main("POST", "kuvo/setup/notices/dismiss", { ids: [heard.id] }, headers);
    assert.equal(dismissed.status, 200, dismissed.text);
    assert.equal(offShape("POST", "kuvo/setup/notices/dismiss", dismissed), null);
    const remaining = await next(frame => !frame.notices.some(entry => entry.id === heard.id));
    assert.ok(remaining.notices.some(entry => entry.id === agy.id));
    assert.ok(remaining.notices.some(entry => entry.id === studioCodex.id));
    await until(async () => !(await member("GET", "kuvo/notices", undefined, headers)).json.notices.some(entry => entry.id === heard.id),
      "Lab did not learn the dismissal from Studio.");

    // Clear All on Studio reaches Lab even if it is off when the user clicks.
    await resident.stop();
    const cleared = await main("POST", "kuvo/setup/notices/clear", {}, headers);
    assert.equal(cleared.status, 200, cleared.text);
    assert.equal(offShape("POST", "kuvo/setup/notices/clear", cleared), null);
    await next(frame => !frame.notices.some(entry => entry.notice.category === "update"));
  } finally { line.close(); }
  await studioResident.stop();
  studioResident = studio.start();
  const restartedMain = studio.connect(await studioResident.ready());
  assert.ok(!(await restartedMain("GET", "kuvo/notices", undefined, headers)).json.notices.some(entry => entry.notice.category === "update"));
  resident = lab.start();
  member = lab.connect(await resident.ready());
  await until(async () => !(await member("GET", "kuvo/notices", undefined, headers)).json.notices.some(entry => entry.notice.category === "update"),
    "Lab did not learn Clear All after reconnecting.");
  await resident.stop();
  resident = lab.start();
  member = lab.connect(await resident.ready());
  assert.ok(!(await member("GET", "kuvo/notices", undefined, headers)).json.notices.some(entry => entry.notice.category === "update"),
    "Dismissed notices came back after restart.");
});

test("legacy retained update metadata is restored without opening Accounts", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: codex => {
    checksSoon(codex);
    // This is the format before the updater kept provider and installer metadata.
    write(path.join(codex.home, "agents", "update-notices.json"), JSON.stringify({
      versions: { codex: "1.0.0" },
      notices: [{ id: "codex-available-2.0.0", program: "codex", name: "Codex",
        kind: "available", version: "2.0.0", from: "1.0.0", at: Date.now() - 86400000 }],
    }));
  } }, async box => {
    const row = await until(async () => {
      const bell = (await box.ask("kuvo/notices", "GET")).value;
      return bell.notices.find(entry => entry.notice.data?.action === "update");
    }, "The kept update never recovered its action without opening Accounts.", 30000);
    assert.equal(row.notice.data.provider, provider);
    assert.equal(row.notice.data.notice, "codex-available-2.0.0");
    assert.equal(row.notice.body, "");
  }));

test("update notices, off: a newer version is available with Update, once, also after a restart, and not once seen; once it's updated, its notice goes", { timeout: 120000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0" }, async (box) => {
    await box.rows(true);
    const [notice] = await until(async () => {
      const notices = await box.notices();
      return notices.length && notices;
    }, "No notice was raised.");
    assert.deepEqual({ ...notice, at: 0 }, {
      id: "codex-available-2.0.0", program: "codex", provider, kind: "available", version: "2.0.0",
      title: "Codex 2.0.0 is available", body: "", at: 0, action: { id: "update", label: "Update" },
    });
    const row = await until(async () => (await box.ask("kuvo/notices", "GET")).value.notices.find(entry => entry.notice.data?.notice === notice.id),
      "The real update decision was not in the bell feed.");
    assert.deepEqual({ ...row.notice.data, computerID: "<id>", computerName: "<name>" }, {
      notice: notice.id, pending: "1", service: "codex", provider, version: "2.0.0",
      update: "available", updateState: "available", updateLabel: "Update", action: "update", from: "1.0.0", computerID: "<id>", computerName: "<name>",
    });
    // Read again, and after the box starts again: still the one.
    await box.known();
    await box.codex.stop();
    box.listener = await box.codex.start();
    await box.known();
    assert.deepEqual((await box.notices()).map((each) => each.id), ["codex-available-2.0.0"]);
    // Seen on one client: gone for every client, and not raised again.
    assert.equal((await box.ask(`${updates}/notices/${notice.id}`, "DELETE")).status, 200);
    await box.known();
    assert.deepEqual(await box.notices(), []);
    await until(async () => (await box.ask("kuvo/notices", "GET")).value.notices.some(entry => entry.notice.data?.notice === notice.id && entry.notice.data?.seen === "1"),
      "The acknowledged update was not kept seen in the bell.");
    // A newer one is raised; once it's updated in Terminal, it goes.
    box.npm.said.latest = "2.1.0";
    await box.noticesAre(["codex-available-2.1.0"]);
    terminalUpdate(box.codex, "2.1.0");
    await box.noticesAre([]);
    await until(async () => !(await box.ask("kuvo/notices", "GET")).value.notices.some(entry => entry.notice.category === "update"),
      "An update that arrived was still in the bell.");
  }));

test("update notices, on: nothing is raised for what's out: it's updated by itself, and that's said once", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: (codex) => {
    write(path.join(codex.home, "box", "agents-update-themselves.json"), "true");
    codex.go("codex-update-waits");
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
    // In older stores seen also meant suppressed by the automatic-update setting.
    write(path.join(codex.home, "agents", "update-notices.json"), JSON.stringify({
      versions: { codex: "1.0.0" },
      notices: [{ id: "codex-available-2.0.0", program: "codex", name: "Codex",
        kind: "available", version: "2.0.0", from: "1.0.0", at: Date.now() - 86400000,
        provider, updates: true, seen: true }],
    }));
  } }, async (box) => {
    assert.ok(!(await box.ask("kuvo/notices", "GET")).value.notices.some(entry => entry.notice.category === "update"),
      "A notice suppressed by the automatic-update setting must not return at startup.");
    await box.known();
    await until(() => box.updatesRun() === 1, "It never updated by itself.");
    assert.deepEqual(await box.notices(), []);
    box.codex.go("codex-update-go");
    const notices = await until(async () => {
      const notices = await box.notices();
      return notices.length && notices;
    }, "No notice was raised.");
    assert.deepEqual(notices.map((each) => [each.id, each.title, each.body, each.action]), [
      ["codex-updated-2.0.0", "Codex updated to 2.0.0", "", undefined],
    ]);
    await box.rows(true);
    assert.equal((await box.notices()).length, 1);
  }));

test("an agent that updated itself is news for the bell, but not a system notification", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: (codex) => {
    checksSoon(codex);
    write(path.join(codex.home, "box", "agents-update-themselves.json"), "true");
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
  } }, async (box) => {
    const told = await until(async () => {
      const answer = await request(box.listener, "GET", "kuvo/notices", undefined, headers, 30000);
      return answer.json?.notices?.find((entry) => entry.notice.category === "update");
    }, "The update never reached the notice history.", 30000, 100);
    assert.equal(told.notice.title, "Codex updated to 2.0.0");
    const { computerID, computerName, ...data } = told.notice.data;
    assert.ok(computerID && computerName, "The update did not name its computer.");
    assert.equal(told.notice.subtitle, computerName);
    assert.deepEqual(data, { notice: "codex-updated-2.0.0", pending: "1", from: "1.0.0", service: "codex", provider, version: "2.0.0", update: "updated", updateState: "updated", system: "0" });
  }));

test("the agents' events reach a client following them on the line: an update said as it starts and as it ends", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: (codex) => {
    codex.go("codex-update-waits");
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
  } }, async (box) => {
    await box.rows(true);
    const watch = Buffer.from(JSON.stringify({ agents: "kuvo/agents/api/event" })).toString("base64url");
    const line = await openLine(box.listener, "?watch=" + watch);
    try {
      const frames = line.frames();
      const seen = [];
      const next = async (wanted, what) => {
        for (;;) {
          const { value: frame, done } = await frames.next().catch((error) => {
            throw new Error("Waiting for " + what + ": " + JSON.stringify(seen), { cause: error });
          });
          assert.equal(done, false, "The line ended waiting for " + what + ": " + JSON.stringify(seen));
          if (frame?.t !== "agents" || !frame.d?.type) {
            seen.push(frame);
            continue;
          }
          seen.push(frame.d.type);
          if (wanted(frame.d)) return frame.d;
        }
      };
      await next((event) => event.type === "server.connected", "the feed");
      assert.equal((await box.ask(updates + "/" + provider)).status, 200);
      const told = (event) => event.type === "integration.updated" && event.data?.integrationID === provider;
      await next(told, "the update starting");
      box.codex.go("codex-update-go");
      await next(told, "the update ending");
      assert.match((await next((event) => event.type === "model.updated", "the new program")).data.program, /^codex$/);
    } finally {
      line.close();
    }
  }));

function stagedDirs(home, program) {
  const dir = path.join(home, "run", "agents", "programs", program);
  if (!fs.existsSync(dir)) return [];
  return fs.readdirSync(dir).filter((name) => name.startsWith("v_") && fs.statSync(path.join(dir, name)).isDirectory()).sort();
}

function stagedDirOf(home, program, scriptPath) {
  const dir = fs.realpathSync(path.join(home, "run", "agents", "programs", program));
  const actual = fs.existsSync(scriptPath) ? fs.realpathSync(scriptPath) : scriptPath;
  const rel = path.relative(dir, actual);
  const top = rel.split(path.sep)[0];
  assert.ok(top && top.startsWith("v_"), `Expected ${actual} inside ${dir}/v_*`);
  return top;
}

async function rowsOf(listener) {
  const answer = await request(listener, "GET", "kuvo/agents/api/integration", undefined, headers, 30000);
  assert.equal(answer.status, 200, answer.text);
  return Object.fromEntries(answer.json.data.map((row) => [row.id, row.metadata]));
}

async function waitUpdated(listener, providerId, log) {
  let row;
  return until(async () => {
    row = (await rowsOf(listener))[providerId];
    return row?.programUpdate && row.programUpdate.state !== "updating" && row;
  }, () => `The update for ${providerId} never ended: ${JSON.stringify(row)}\n${log()}`, 30000);
}

/** The same version's single retained bell row, not a client's account polling state. */
async function waitBellRow(listener, service, state, version) {
  let rows;
  return until(async () => {
    const answer = await request(listener, "GET", "kuvo/notices", undefined, headers, 30000);
    assert.equal(answer.status, 200, answer.text);
    rows = answer.json.notices.filter(row => row.notice.data?.service === service);
    return rows.length === 1 && rows[0].notice.data.updateState === state
      && rows[0].notice.data.version === version && rows[0];
  }, () => `The bell never showed one ${service} ${version} row as ${state}: ${JSON.stringify(rows)}`, 30000);
}

function assertUpdatedBell(row, offered) {
  assert.equal(row.id, offered.id);
  assert.equal(row.notice.data.updateLabel, "Updated");
  assert.equal(row.notice.data.action, undefined);
  assert.equal(row.notice.body, "");
}

test("Codex updates side by side while a turn runs: new turns use the new version at once, the running turn finishes on the old, then the old version is removed", { timeout: 90000 }, () =>
  withPrograms({ installed: "1.0.0", latest: "2.0.0", prepare: (codex) => {
    write(path.join(codex.root, "codex-update-to"), "2.0.0");
    codex.script("hold codex", [{ until: "codex-turn-go" }, ["item/completed", { item: { type: "agentMessage", id: "a1", text: "Finished on v1." } }]]);
    codex.script("fresh codex", [["item/completed", { item: { type: "agentMessage", id: "a2", text: "Ran on v2." } }]]);
    codex.seed("ses_sbs_codex_1");
    codex.seed("ses_sbs_codex_2");
    codex.seed("ses_sbs_codex_3");
  } }, async (box) => {
    // A conversation already opened on the original shared server must also switch on its next turn.
    await box.codex.prompt("ses_sbs_codex_3", "warm codex");
    await box.codex.idles("ses_sbs_codex_3");
    const warm = box.codex.heard().filter(line => line.message?.method === "turn/start").at(-1);
    assert.ok(warm);
    await box.codex.prompt("ses_sbs_codex_1", "hold codex");
    await until(() => box.codex.sent("turn/start").length === 2, "Codex's held turn never started.");
    const firstStart = box.codex.heard().find((line) => line.argv);
    const v1 = stagedDirOf(box.codex.home, "codex", firstStart.script);
    assert.equal(firstStart.startedVersion, "1.0.0");
    assert.equal(warm.pid, firstStart.pid);
    assert.equal(box.codex.heard().filter(line => line.message?.method === "turn/start").at(-1).pid, firstStart.pid);

    await box.known();
    const offered = await waitBellRow(box.listener, "codex", "available", "2.0.0");
    // Request the update while Turn 1 is still running: it installs immediately without waiting.
    assert.deepEqual((await box.ask(updates + "/" + provider)).value.data, { updating: ["codex"] });
    const after = await box.settled();
    assert.equal(after.programUpdate.state, "updated", JSON.stringify(after));
    assert.equal(after.version, "2.0.0");

    // Both v1 (leased by Turn 1) and v2 (active for new turns) exist side by side.
    const both = stagedDirs(box.codex.home, "codex");
    assert.equal(both.length, 2, `Expected both versions side by side, saw ${JSON.stringify(both)}`);
    const v2 = both.find((each) => each !== v1);

    // The new version is ready; the bell does not wait for the old turn to finish.
    assertUpdatedBell(await waitBellRow(box.listener, "codex", "updated", "2.0.0"), offered);

    // While Turn 1 is still held on v1, a new turn starts on v2 immediately.
    await box.codex.prompt("ses_sbs_codex_2", "fresh codex");
    await box.codex.idles("ses_sbs_codex_2");
    const starts = box.codex.heard().filter((line) => line.argv);
    const secondStart = starts.find((line) => line.pid !== firstStart.pid);
    assert.ok(secondStart, "New turn should have started a new Codex process on v2");
    assert.equal(secondStart.startedVersion, "2.0.0");
    assert.equal(stagedDirOf(box.codex.home, "codex", secondStart.script), v2);
    assert.equal(box.codex.heard().filter(line => line.message?.method === "turn/start").at(-1).pid, secondStart.pid);

    // An existing native thread resumes on the new shared server, not the old cached one.
    await box.codex.prompt("ses_sbs_codex_3", "resume codex");
    await box.codex.idles("ses_sbs_codex_3", 2);
    const resumed = box.codex.heard().filter(line => line.message?.method === "turn/start").at(-1);
    assert.equal(resumed.pid, secondStart.pid);
    assert.equal(resumed.message.params.threadId, warm.message.params.threadId);
    assert.ok(fs.existsSync(path.join(box.codex.home, "run", "agents", "programs", "codex", v1)));

    // Release Turn 1: it finishes cleanly on v1, then v1 is automatically removed.
    assert.equal((await box.codex.rows("ses_sbs_codex_1")).filter(row => row.type === "idle").length, 0);
    box.codex.go("codex-turn-go");
    const ended = await box.codex.idles("ses_sbs_codex_1");
    assert.equal(ended.find(row => row.type === "idle").outcome, "succeeded");
    assert.ok(ended.some(row => row.type === "assistant" && row.content?.some(part => part.text === "Finished on v1.")));
    await until(() => !fs.existsSync(path.join(box.codex.home, "run", "agents", "programs", "codex", v1)),
      () => `Old Codex version ${v1} was not removed after Turn 1 finished: ${JSON.stringify(stagedDirs(box.codex.home, "codex"))}`, 15000);
    assert.deepEqual(stagedDirs(box.codex.home, "codex"), [v2]);
    assertUpdatedBell(await waitBellRow(box.listener, "codex", "updated", "2.0.0"), offered);
  }));

test("Claude Code updates side by side while a turn runs: new turns use the new version at once, the running turn finishes on the old, then the old version is removed", { timeout: 90000 }, async () => {
  const npm = await registry("2.0.0", "@anthropic-ai/claude-code");
  const claude = await scriptedClaude({ nativeInstall: true, env: { KUVO_TEST_NPM_REGISTRY: npm.url } });
  try {
    write(path.join(claude.env.HOME, "claude-version"), "1.0.0");
    write(path.join(claude.env.HOME, "claude-update-to"), "2.0.0");
    claude.script("hold claude", [
      { until: "claude-turn-go" },
      { type: "assistant", parent_tool_use_id: null, session_id: "$SESSION", message: { id: "a1", role: "assistant", content: [{ type: "text", text: "Finished on v1." }] } },
      { type: "result", subtype: "success", is_error: false, result: "", session_id: "$SESSION", user_message_uuids: ["$UUID"] },
    ]);
    claude.script("fresh claude", [
      { type: "assistant", parent_tool_use_id: null, session_id: "$SESSION", message: { id: "a2", role: "assistant", content: [{ type: "text", text: "Ran on v2." }] } },
      { type: "result", subtype: "success", is_error: false, result: "", session_id: "$SESSION", user_message_uuids: ["$UUID"] },
    ]);
    claude.seed("ses_sbs_claude_1");
    claude.seed("ses_sbs_claude_2");
    claude.seed("ses_sbs_claude_3");
    const listener = await claude.start();

    await claude.prompt("ses_sbs_claude_3", "fresh claude");
    await claude.idles("ses_sbs_claude_3");
    const warm = claude.heard().filter(line => line.type === "user").at(-1);
    assert.equal(claude.heard().find(line => line.argv && line.pid === warm.pid).startedVersion, "1.0.0");
    await claude.prompt("ses_sbs_claude_1", "hold claude");
    await until(() => claude.heard().filter(line => line.type === "user").length === 2, "Claude's held turn never started.");
    const firstUser = claude.heard().filter(line => line.type === "user").at(-1);
    const firstStart = claude.heard().find((line) => line.argv && line.pid === firstUser.pid);
    const v1 = stagedDirOf(claude.home, "claude", firstStart.script);
    assert.equal(firstStart.startedVersion, "1.0.0");

    await rowsOf(listener);
    const offered = await waitBellRow(listener, "claude", "available", "2.0.0");
    // Request update while Turn 1 is still running: it installs immediately without waiting.
    const ask = await request(listener, "POST", `${updates}/${claudeProvider}`, {}, headers, 30000);
    assert.equal(ask.status, 200, ask.text);
    assert.deepEqual(ask.json.data, { updating: ["claude"] });
    const after = await waitUpdated(listener, claudeProvider, claude.log);
    assert.equal(after.programUpdate.state, "updated", JSON.stringify(after));
    assert.equal(after.version, "2.0.0");

    const both = stagedDirs(claude.home, "claude");
    assert.equal(both.length, 2, `Expected both Claude versions side by side, saw ${JSON.stringify(both)}`);
    const v2 = both.find((each) => each !== v1);

    assertUpdatedBell(await waitBellRow(listener, "claude", "updated", "2.0.0"), offered);

    // Start a new turn on another conversation while Turn 1 is still running on v1.
    await claude.prompt("ses_sbs_claude_2", "fresh claude");
    await claude.idles("ses_sbs_claude_2");
    const secondUser = claude.heard().filter(line => line.type === "user").at(-1);
    assert.notEqual(secondUser.pid, firstUser.pid, "New Claude turn should have run on a new process");
    const secondStart = claude.heard().find((line) => line.argv && line.pid === secondUser.pid);
    assert.equal(secondStart.startedVersion, "2.0.0");
    assert.equal(stagedDirOf(claude.home, "claude", secondStart.script), v2);

    // A previously opened, quiet conversation also starts its next turn on the new version.
    await claude.prompt("ses_sbs_claude_3", "fresh claude");
    await claude.idles("ses_sbs_claude_3", 2);
    const resumed = claude.heard().filter(line => line.type === "user").at(-1);
    assert.notEqual(resumed.pid, warm.pid);
    const resumedStart = claude.heard().find(line => line.argv && line.pid === resumed.pid);
    assert.equal(resumedStart.startedVersion, "2.0.0");
    assert.equal(stagedDirOf(claude.home, "claude", resumedStart.script), v2);
    assert.ok(fs.existsSync(path.join(claude.home, "run", "agents", "programs", "claude", v1)));

    // Release Turn 1: it finishes on v1, its outdated holder stops, and v1 is removed.
    assert.equal((await claude.rows("ses_sbs_claude_1")).filter(row => row.type === "idle").length, 0);
    claude.go("claude-turn-go");
    const ended = await claude.idles("ses_sbs_claude_1");
    assert.equal(ended.find(row => row.type === "idle").outcome, "succeeded");
    assert.ok(ended.some(row => row.type === "assistant" && row.content?.some(part => part.text === "Finished on v1.")));
    await until(() => !fs.existsSync(path.join(claude.home, "run", "agents", "programs", "claude", v1)),
      () => `Old Claude version ${v1} was not removed after Turn 1 finished: ${JSON.stringify(stagedDirs(claude.home, "claude"))}`, 15000);
    assert.deepEqual(stagedDirs(claude.home, "claude"), [v2]);
    assertUpdatedBell(await waitBellRow(listener, "claude", "updated", "2.0.0"), offered);
  } catch (error) {
    throw new Error([error.message, claude.log()].join("\n"), { cause: error });
  } finally {
    await claude.close();
    await npm.close();
  }
});

for (const { label, name, providerId, program } of [
  { label: "Antigravity", name: "agy", providerId: acpProviders.agy, program: "antigravity" },
]) {
  test(`${label} updates side by side while a turn runs: new turns use the new version at once, the running turn finishes on the old, then the old version is removed`, { timeout: 90000 }, async () => {
    const acp = await scriptedAcp({ names: [name] });
    try {
      write(path.join(acp.root, `${name}-version`), "1.0.0");
      write(path.join(acp.root, `${name}-update-to`), "2.0.0");
      acp.script("hold acp", [
        { until: "acp-turn-go" },
        { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Finished on v1." } } },
      ]);
      acp.script("fresh acp", [
        { update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Ran on v2." } } },
      ]);
      acp.seed(`ses_sbs_${name}_1`, providerId);
      acp.seed(`ses_sbs_${name}_2`, providerId);
      const listener = await acp.start();

      await acp.prompt(`ses_sbs_${name}_1`, "hold acp");
      await until(() => acp.sent("session/prompt").length === 1, `${label}'s first turn never started.`);
      const firstStart = acp.started(name)[0];
      const v1 = stagedDirOf(acp.home, program, firstStart.script);
      assert.equal(firstStart.startedVersion, "1.0.0");

      // Request update while Turn 1 is still running: it installs immediately without waiting.
      const ask = await request(listener, "POST", `${updates}/${providerId}`, {}, headers, 30000);
      assert.equal(ask.status, 200, ask.text);
      assert.deepEqual(ask.json.data, { updating: [program] });
      const after = await waitUpdated(listener, providerId, acp.log);
      assert.equal(after.programUpdate.state, "updated", JSON.stringify(after));
      assert.equal(after.version, "2.0.0");

      const both = stagedDirs(acp.home, program);
      assert.equal(both.length, 2, `Expected both ${label} versions side by side, saw ${JSON.stringify(both)}`);
      const v2 = both.find((each) => each !== v1);

      // Start a new turn on another conversation while Turn 1 is still running on v1.
      await acp.prompt(`ses_sbs_${name}_2`, "fresh acp");
      await acp.idles(`ses_sbs_${name}_2`);
      const secondStart = acp.started(name).find((line) => line.pid !== firstStart.pid);
      assert.ok(secondStart, `New ${label} turn should have started a new process on v2`);
      assert.equal(secondStart.startedVersion, "2.0.0");
      assert.equal(stagedDirOf(acp.home, program, secondStart.script), v2);

      // Release Turn 1: it finishes on v1, its retired process stops, and v1 is removed.
      acp.go("acp-turn-go");
      await acp.idles(`ses_sbs_${name}_1`);
      await until(() => !fs.existsSync(path.join(acp.home, "run", "agents", "programs", program, v1)),
        () => `Old ${label} version ${v1} was not removed after Turn 1 finished: ${JSON.stringify(stagedDirs(acp.home, program))}`, 15000);
      assert.deepEqual(stagedDirs(acp.home, program), [v2]);
    } catch (error) {
      throw new Error([error.message, acp.log()].join("\n"), { cause: error });
    } finally {
      await acp.close();
    }
  });
}

/** Maker's registry: only the terminal installation may download a release. */
async function opencodeRegistry(box, good, initial, release = "2.2.6") {
  const { createHash } = await import("node:crypto");
  const { execFileSync } = await import("node:child_process");
  const pack = path.join(box.root, "fixture");
  write(path.join(pack,"package","bin","opencode"),good(release),{mode:0o700});
  const archive = execFileSync("tar", ["-czf", "-", "-C", pack, "package"]);
  const integrity = "sha512-" + createHash("sha512").update(archive).digest("base64");
  const packageName = `@opencode%2Fcli-${process.platform === "darwin" ? "darwin" : "linux"}-${process.arch === "arm64" ? "arm64" : "x64"}`;
  const said = { latest: initial, downloads: 0 };
  const npm = http.createServer((ask,answer) => {
    const send = value => {answer.setHeader("content-type","application/json"); answer.end(JSON.stringify(value));};
    if (ask.url === "/@opencode%2Fcli/latest") send({version:said.latest});
    else if ([`/${packageName}/latest`,`/${packageName}/${release}`].includes(ask.url)) {
      send({version:release,dist:{tarball:`http://127.0.0.1:${npm.address().port}/archive`,integrity}});
    } else if (ask.url === "/archive") {
      said.downloads++;
      if (said.offline) answer.writeHead(503);
      answer.end(said.corrupt ? "corrupt" : archive);
    } else { answer.writeHead(404); answer.end("{}"); }
  });
  await new Promise(resolve => npm.listen(0,"127.0.0.1",resolve));
  return { said, url:`http://127.0.0.1:${npm.address().port}`, close:()=>new Promise(resolve => npm.close(resolve)) };
}

// Start with a disposable computer's own setup and the broker record a
// joined rental keeps. Only the lease service and vendor programs are fakes.
async function startSandbox(box, t) {
  const local = await box.start();
  const { setup, you } = (await request(local, "GET", "kuvo/setup", undefined, headers)).json;
  assert.ok(setup && you.key);
  await box.stop();
  const broker = http.createServer((req, res) => {
    req.resume();
    if (req.url !== "/v1/rentals/sbx_test/heartbeat") return res.writeHead(404).end();
    res.end(JSON.stringify({ paid: true, mayWork: true, demandRevision: 1, serverAt: 1, paidUntil: 3600001 }));
  });
  await new Promise(resolve => broker.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => broker.close(resolve)));
  box.env.KUVO_RENTAL_BROKER = `http://127.0.0.1:${broker.address().port}`;
  box.env.KUVO_RENTAL_ID = "sbx_test";
  write(path.join(box.home, "run/rental-broker.json"), JSON.stringify({
    rental: "sbx_test", computer: you.key, setup, enrolled: true,
    broker: Buffer.alloc(32, 7).toString("base64url"), nonce: 0, revision: 0, demand_revision: 0,
  }));
  return box.start();
}

const legacy = `#!/bin/sh
case "$*" in
  --version) echo 1.19.6;;
  "upgrade --major") echo "Permission denied" >&2; exit 1;;
  *) exit 2;;
esac
`;

async function sandboxRegistry(box, t) {
  const { installOpenCode } = await import("./stand-ins/opencode-sign-ins.mjs");
  const fixture = path.join(installOpenCode(path.join(box.root, "vendor")), "opencode");
  const npm = await opencodeRegistry(box, () => fs.readFileSync(fixture, "utf8"), "2.2.6");
  t.after(() => npm.close());
  return npm;
}

for (const older of [false, true]) test(`sandbox OpenCode starts automatically with ${older ? "a system v1" : "no installation"}`, {
  skip: process.platform === "win32", timeout: 60000,
}, async t => {
  const box = await scriptedCodex({ signedIn: false });
  t.after(() => box.close());
  const npm = await sandboxRegistry(box, t);
  box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  const system = path.join(box.root, ".local/bin/opencode");
  if (older) write(system, legacy, { mode: 0o755 });
  const listener = await startSandbox(box, t);
  // Nothing has asked for Accounts, a sign-in or a session yet.
  await until(() => npm.said.downloads > 0, () => "No automatic download. " + box.log(), 15000);
  const row = async () => (await rowsOf(listener))["opencode-agent"];
  await until(async () => (await row()).version === "2.2.6", () => "Sandbox didn't get OpenCode. " + box.log(), 20000);
  assert.equal(npm.said.downloads, 1);
  assert.equal((await row()).compatibility, undefined);
  if (older) assert.equal(fs.readFileSync(system, "utf8"), legacy);
  const started = await request(listener, "GET", "kuvo/sign-in/methods?integration=openai", undefined, headers, 20000);
  assert.equal(started.status, 200, started.text);
  assert.ok(fs.existsSync(path.join(box.home, "tools/opencode/opencode")));
  if (!older) {
    const refused = await request(listener, "POST", "kuvo/sign-in/start?integration=anthropic",
      { methodID: "nonesuch" }, headers, 20000);
    assert.ok(refused.status >= 400);
    assert.match(refused.json.message, /OpenCode couldn’t open.*Accounts/);
  }
});

test("sandbox OpenCode Update All replaces the user copy even when the image returns a newer version", {
  skip: process.platform === "win32", timeout: 45000,
}, async t => {
  const box = await scriptedCodex();
  t.after(() => box.close());
  const { runOpenCode } = await import("./stand-ins/opencode-sign-ins.mjs");
  const good = version => `#!/bin/sh
case "$*" in
  --version) echo ${version};;
  "serve --help") echo "--hostname --port";;
  "serve "*) ${runOpenCode};;
  "api --help") echo GET;;
  *) exit 2;;
esac
`;
  const npm = await opencodeRegistry(box, good, "2.2.7", "2.2.7");
  t.after(() => npm.close());
  box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  const owned = path.join(box.home, "tools/opencode/opencode");
  const system = path.join(box.root, ".local/bin/opencode");
  write(owned, good("2.2.6"), { mode: 0o755 });
  write(system, good("3.0.0"), { mode: 0o755 });
  write(path.join(box.home, "box/agents-update-themselves.json"), "false");
  const listener = await startSandbox(box, t);
  await until(async () => (await rowsOf(listener))["opencode-agent"].updateAll,
    () => "The user’s copy wasn’t offered an update. " + box.log(), 15000);
  const update = await request(listener, "POST", updates, {}, headers);
  assert.deepEqual(update.json.data.updating, ["opencode"]);
  const row = await waitUpdated(listener, "opencode-agent", box.log);
  assert.equal(row.programUpdate.state, "updated");
  assert.equal(fs.readFileSync(owned, "utf8"), good("2.2.7"));
  assert.equal(fs.readFileSync(system, "utf8"), good("3.0.0"));
});

test("sandbox OpenCode update keeps the reason and a way forward when the download fails", {
  skip: process.platform === "win32", timeout: 45000,
}, async t => {
  const box = await scriptedCodex();
  t.after(() => box.close());
  const npm = await sandboxRegistry(box, t);
  npm.said.offline = true;
  box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  write(path.join(box.root, ".local/bin/opencode"), legacy, { mode: 0o755 });
  const listener = await startSandbox(box, t);
  const update = await request(listener, "POST", updates + "/opencode-agent", {}, headers);
  assert.equal(update.status, 200, update.text);
  const row = await waitUpdated(listener, "opencode-agent", box.log);
  assert.equal(row.version, "1.19.6");
  assert.equal(row.programUpdate.state, "failed");
  assert.match(row.programUpdate.reason, /download.*try again/i);
  const catalog = await request(listener, "GET", "kuvo/accounts/catalog?fresh=1", undefined, headers, 20000);
  const agent = catalog.json.agents.find(item => item.id === "opencode-agent");
  assert.ok(agent.actions.some(action => action.id === "update"));
  assert.equal(agent.metadata.programUpdate.reason, row.programUpdate.reason);
  npm.said.offline = false;
  npm.said.corrupt = true;
  await request(listener, "POST", updates + "/opencode-agent", {}, headers);
  const invalid = await waitUpdated(listener, "opencode-agent", box.log);
  assert.match(invalid.programUpdate.reason, /verify.*try again/i);
  assert.equal(invalid.version, "1.19.6");
  assert.equal(fs.existsSync(path.join(box.home, "tools/opencode/opencode")), false);

  npm.said.corrupt = false;
  const retry = await request(listener, "POST", updates + "/opencode-agent", {}, headers);
  assert.equal(retry.status, 200, retry.text);
  const repaired = await waitUpdated(listener, "opencode-agent", box.log);
  assert.equal(repaired.programUpdate.state, "updated");
  assert.equal(repaired.programUpdate.version, "2.2.6");
});

test("sandbox OpenCode offers Install if the first download failed without an existing program", {
  skip: process.platform === "win32", timeout: 45000,
}, async t => {
  const box = await scriptedCodex({ signedIn: false });
  t.after(() => box.close());
  const npm = await sandboxRegistry(box, t);
  npm.said.offline = true;
  box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  const listener = await startSandbox(box, t);
  const row = await waitUpdated(listener, "opencode-agent", box.log);
  assert.match(row.programUpdate.reason, /download.*try again/i);
  const catalog = await request(listener, "GET", "kuvo/accounts/catalog?fresh=1", undefined, headers, 20000);
  const agent = catalog.json.agents.find(item => item.id === "opencode-agent");
  assert.ok(agent.actions.some(action => action.id === "install"));
  assert.equal(agent.metadata.programUpdate.reason, row.programUpdate.reason);
});

test("OpenCode reports permission refusal instead of repeating the minimum version", {
  skip: process.platform === "win32", timeout: 30000,
}, async t => {
  const box = await scriptedCodex();
  t.after(() => box.close());
  const npm = await registry("2.2.6", "@opencode/cli");
  t.after(() => npm.close());
  box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  write(path.join(box.root, ".local/bin/opencode"), legacy, { mode: 0o755 });
  const listener = await box.start();
  const update = await request(listener, "POST", updates + "/opencode-agent", {}, headers);
  assert.equal(update.status, 200, update.text);
  const row = await waitUpdated(listener, "opencode-agent", box.log);
  assert.equal(row.programUpdate.state, "failed");
  assert.match(row.programUpdate.reason, /permission.*user account/i);
});

test("sandbox sign-ins start independently of an incompatible OpenCode", {
  skip: process.platform === "win32", timeout: 90000,
}, async t => {
  const box = await scriptedCodex({ signedIn: false });
  t.after(() => box.close());
  const npm = await registry("0.179.0");
  t.after(() => npm.close());
  box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
  const { standInClaude } = await import("./stand-ins/claude-stand-in.mjs");
  const { standInAcp } = await import("./acp.mjs");
  const { writeStandInCursorSdk } = await import("./cursor.mjs");
  standInClaude({ root: box.root, signedIn: false });
  standInAcp(box.root, ["agy"]);
  // On resume the login shell sees the image tools first. All managed
  // programs must still come from the unprivileged user's directories.
  for (const name of ["claude", "codex", "agy"]) {
    write(path.join(box.root, "image", name), "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  }
  box.env.SHELL = path.join(box.root, "login");
  write(box.env.SHELL, `#!/bin/sh
export PATH="$HOME/image:$HOME/.local/bin:/usr/bin:/bin"
exec /bin/sh -c "$2"
`, { mode: 0o700 });
  box.env.KUVO_ACP_ROOT = box.root;
  const control = path.join(box.root, "control");
  fs.mkdirSync(control);
  writeStandInCursorSdk(box.home, control);
  // Accept the sidecar only. Even a changed SDK pin cannot run a package install.
  box.env.KUVO_CURSOR_BUN = path.join(control, "bun");
  write(box.env.KUVO_CURSOR_BUN, `#!${process.execPath}
const script = process.argv.at(-1);
if (!script.endsWith("/kuvo-cursor-worker.mjs")) process.exit(1);
import(script);
`, { mode: 0o755 });
  write(path.join(box.root, ".local/bin/opencode"), "#!/bin/sh\necho 1.19.6\n", { mode: 0o755 });
  const listener = await startSandbox(box, t);
  const programs = await rowsOf(listener);
  assert.equal(programs["antigravity"].program.path, "~/.local/bin/agy");
  const start = (id, methodID, agents = true) => request(listener, "POST",
    "kuvo/sign-in/start?integration=" + id + (agents ? "&agents=1" : ""),
    { methodID, browserReturn: true }, { "x-kuvo-sign-in-client": "a".repeat(32) }, 20000);
  for (const [id, method, page] of [
    ["codex-cli", "chatgpt", "auth.example.test"],
    ["claude-code", "console", "claude.example.test"],
    ["antigravity", "oauth-personal", "accounts.example.test"],
    ["cursor", "browser", "cursor.example.test"],
  ]) {
    const reply = await start(id, method);
    assert.equal(reply.status, 200, id + " " + reply.text + box.log());
    assert.equal(new URL(reply.json.url).hostname, page);
    assert.ok(reply.json.attemptID);
    if (id === "codex-cli") assert.equal(reply.json.url, "https://auth.example.test/codex");
  }
  const refused = await start("openai", "oauth", false);
  assert.equal(refused.status, 503, refused.text);
  assert.match(refused.json.message, /OpenCode.*Updates/);
});

test("sandbox sign-ins offer a device code when Codex refuses browser login", {
  skip: process.platform === "win32", timeout: 45000,
}, async t => {
  const box = await scriptedCodex({ signedIn: false });
  t.after(() => box.close());
  box.env.KUVO_TEST_NPM_REGISTRY = "http://127.0.0.1:1";
  box.go("codex-refuses-browser");
  const listener = await startSandbox(box, t);
  const reply = await request(listener, "POST", "kuvo/sign-in/start?integration=codex-cli&agents=1",
    { methodID: "chatgpt", browserReturn: true }, { "x-kuvo-sign-in-client": "a".repeat(32) }, 20000);
  assert.equal(reply.status, 200, reply.text);
  assert.equal(reply.json.url, "https://auth.example.test/device");
  assert.equal(reply.json.userCode, "ABCD-1234");
  assert.deepEqual(box.sent("account/login/start").map(call => call.params.type), ["chatgpt", "chatgptDeviceCode"]);
});

// Compatibility includes a live HTTP probe, which can finish before the next Accounts read.
async function terminalOpenCode(folder) {
  const { runOpenCode } = await import("./stand-ins/opencode-sign-ins.mjs");
  return version => `#!/bin/sh
case "$*" in
  --version) echo 'opencode v${version}';;
  'serve --help') echo '--hostname --port';;
  'serve '*) ${runOpenCode};;
  'api --help') echo 'GET POST';;
  'upgrade') cp "$HOME/opencode-next" "$HOME/${folder}/bin/opencode";;
  *) exit 2;;
esac
`;
}

// The maker's shell installer, the terminal's executable and npm are stand-ins. The
// resident must discover the new login PATH, not its private conversation executable.
for (const alreadyPrivate of [true,false]) test(alreadyPrivate
  ? "OpenCode installs on PATH, checks compatibility and leaves the retained private engine alone"
  : "a fresh OpenCode Install provisions only the terminal program", {
  skip: process.platform === "win32",
  timeout: 90000,
}, async () => {
  const box = await scriptedCodex();
  const bin = path.join(box.root, ".opencode", "bin");
  const program = path.join(bin, "opencode");
  const fixture = path.join(box.root, ".local", "bin");
  const login = path.join(box.root, "login-shell");
  const versionFile = path.join(box.root, "opencode-version");
  const good = await terminalOpenCode(".opencode");
  const install = (version) => write(program, good(version), { mode: 0o700 });
  const privateProgram = path.join(box.home, "engine", "2.2.6", "opencode");
  const npm = await opencodeRegistry(box, good, "2.4.4");
  try {
    box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
    // A shell in the disposable user's home returns the PATH a new terminal sees.
    write(login, `#!/bin/sh
export PATH="$HOME/.local/bin:/usr/bin:/bin"
[ ! -f "$HOME/installed-path" ] || export PATH="$HOME/.opencode/bin:$PATH"
exec /bin/sh -c "$2"
`, {mode:0o700});
    box.env.SHELL = login;
    if (alreadyPrivate) write(privateProgram, good("2.2.6"), {mode:0o700});
    write(versionFile, good("2.2.5"), {mode:0o700});
    write(path.join(fixture, "curl"), `#!/bin/sh
[ "$*" = "-fsSL https://opencode.ai/v2/install" ] || exit 2
cat <<'INSTALL'
mkdir -p "$HOME/.opencode/bin"
cp "$HOME/opencode-version" "$HOME/.opencode/bin/opencode"
touch "$HOME/installed-path"
INSTALL
`, {mode:0o700});
    const listener = await box.start();
    const ask = async (method, route, body) => {
      const reply = await request(listener, method, route, body, headers, 30000);
      assert.equal(reply.status, 200, reply.text);
      return reply.json;
    };
    const account = async () => (await ask("GET", "kuvo/accounts/catalog?fresh=1")).agents.find(row => row.id === "opencode-agent");
    const row = async fresh => (await ask("GET", "kuvo/agents/api/integration" + (fresh ? "?fresh=1" : ""))).data.find(row => row.id === "opencode-agent").metadata;
    assert.equal((await account())?.state, "notInstalled", "The private engine is not the terminal install.");
    assert.deepEqual((await account()).actions.map(action => action.id), ["install"]);
    const result = (await ask("POST", "kuvo/agents/api/integration/opencode-agent/install", {})).data;
    assert.equal(result.version, "2.2.5");
    assert.equal(result.installed,true);
    assert.equal(fs.existsSync(privateProgram),alreadyPrivate,"Install never provisions a private runtime.");
    assert.equal(npm.said.downloads,0);
    assert.equal(fs.existsSync(program), true, "The installer put OpenCode in the user's PATH.");
    await row(true);
    await until(async () => (await row()).latestVersion === "2.4.4", "OpenCode's newest didn't arrive.");
    assert.equal((await row()).version, "2.2.5");
    assert.match((await row()).message, /2\.2\.6/);
    // (And Remove, as on every installed agent's own row since 2853940f3 (#993).)
    const actions = (await account()).actions;
    assert.deepEqual(actions.map(action => action.id), ["update", "remove"]);
    const { confirm } = actions.find(action => action.id === "remove");
    assert.ok(confirm.title && confirm.message && confirm.label, JSON.stringify(confirm));
    write(path.join(box.root, "opencode-next"), good("2.4.4"), {mode:0o700});
    assert.deepEqual((await ask("POST", updates, {})).data, {updating:["opencode"]});
    await until(async () => (await row()).programUpdate?.state === "updated", "OpenCode's update didn't finish.");
    assert.equal((await row()).version, "2.4.4");
    assert.equal((await row()).outdated, false);
    assert.equal((await row()).message, undefined);
    const staged = path.join(box.home, "run", "agents", "programs", "opencode");
    const current = fs.readFileSync(path.join(staged,"current"),"utf8").trim();
    assert.equal(fs.readFileSync(path.join(staged,current,"opencode"),"utf8"),good("2.4.4"));
    // A terminal replacement reporting a high version but missing the required commands
    // is not a compatible install, and replacing it invalidates the cached probe.
    write(program, "#!/bin/sh\necho 2.4.5\n", {mode:0o700});
    npm.said.latest = "2.4.6";
    await row(true);
    await until(async () => (await row()).version === "2.4.5", "Terminal replacement wasn't found.");
    assert.match((await row()).message, /compatible|compatibility/i);
    install("2.4.6");
    await row(true);
    await until(async () => (await row()).version === "2.4.6", "Terminal update wasn't found.");
    assert.equal((await row()).message, undefined);
    // A transient --version failure must be retried on refresh without changing
    // the executable's identity.
    const recovering = good("2.4.7").replace("--version) ", '--version) [ -f "$HOME/probe-ready" ] || exit 1; ');
    write(program,recovering,{mode:0o700});
    await row(true);
    await until(async () => /didn’t report a version.*Updates/.test((await row()).message ?? ""), "The failed version probe was not reported.");
    write(path.join(box.root,"probe-ready"),"");
    await row(true);
    await until(async () => (await row()).version === "2.4.7", "An unchanged executable stayed unchecked after recovery.");
    assert.equal((await row()).message, undefined);
    if (alreadyPrivate) assert.equal(fs.readFileSync(privateProgram,"utf8"),good("2.2.6"),"The retained historical program was not updated.");
    else assert.equal(fs.existsSync(privateProgram),false);
    npm.said.latest = "2.4.8";
    await row(true);
    const available = async () => (await ask("GET",updates+"/notices")).data.notices.some(each => each.id === "opencode-available-2.4.8");
    await until(available,"The next update notice was missing.");
    fs.unlinkSync(program);
    await row(true);
    assert.equal((await account()).state,"notInstalled");
    assert.equal(await available(),false,"A removed terminal program has no update notice.");
  } finally {
    await box.close();
    await npm.close();
  }
});

// This tests the resident's startup check, not an Accounts page read. A fresh
// Kuvo home with a terminal-discovered OpenCode leases only that program
// and receives the common background update notices.
test("a PATH-only OpenCode gets leases and background notices without a private download", {
  skip: process.platform === "win32",
  timeout: 90000,
}, async () => {
  const { spawnSync } = await import("node:child_process");
  const box = await scriptedCodex();
  let lease;
  const bin = path.join(box.root, ".local", "bin");
  const program = path.join(bin, "opencode");
  const privateProgram = path.join(box.home,"engine","2.2.6","opencode");
  const good = await terminalOpenCode(".local");
  const npm = await opencodeRegistry(box,good,"2.4.4");
  try {
    box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
    checksSoon(box);
    write(program, good("2.2.6"), {mode:0o700});
    let listener = await box.start();
    const notices = async () => {
      const answer = await request(listener, "GET", updates + "/notices", undefined, headers, 30000);
      assert.equal(answer.status, 200, answer.text);
      return answer.json.data.notices.filter(each => each.program === "opencode");
    };
    await until(async () => (await notices()).some(each => each.id === "opencode-available-2.4.4"), "No background OpenCode update notice.");
    assert.equal(fs.existsSync(privateProgram),false);
    assert.equal(npm.said.downloads,0);
    const staged = path.join(box.home,"run","agents","programs","opencode");
    const current = fs.readFileSync(path.join(staged,"current"),"utf8").trim();
    assert.equal(fs.readFileSync(path.join(staged,current,"opencode"),"utf8"),good("2.2.6"));
    // Hold exactly the shared OS file lock used by the program store while a
    // new terminal version is discovered. No real agent or server is launched.
    const python = "/usr/bin/python3";
    if (fs.existsSync(python) && spawnSync(python, ["--version"], {env:box.env}).status === 0) {
      const ready = path.join(box.root,"lease-ready");
      lease = launch(python, ["-c", "import fcntl,sys; f=open(sys.argv[1],'rb'); fcntl.flock(f,fcntl.LOCK_SH); open(sys.argv[2],'w').close(); sys.stdin.read()", path.join(staged,current+".lease"),ready],box.env,box.root);
      await until(() => fs.existsSync(ready), "The staged version's shared lease wasn't acquired.");
    }
    await box.stop();
    // Terminal update with no Accounts page open; a fresh resident reconciles it.
    write(program, good("2.4.4"), {mode:0o700});
    listener = await box.start();
    await until(async () => !(await notices()).some(each => each.id === "opencode-available-2.4.4"), "The terminal update didn't retire the notice.");
    await until(() => fs.readFileSync(path.join(staged,"current"),"utf8").trim() !== current, "The terminal version wasn't staged.");
    if (lease) {
      assert.equal(fs.existsSync(path.join(staged,current)),true,"The leased predecessor must remain.");
      assert.equal(fs.readFileSync(path.join(staged,current,"opencode"),"utf8"),good("2.2.6"));
      lease.child.stdin.end();
      await lease.exited;
      lease = undefined;
      // Startup runs the usual store sweep after the last outside lock goes.
      await box.stop();
      listener = await box.start();
      await until(() => !fs.existsSync(path.join(staged,current)), "The unleased predecessor was not retired.");
    } else {
      assert.equal(fs.existsSync(path.join(staged,current)),false,"An unused staged predecessor is cleaned up.");
    }
    assert.equal(npm.said.downloads,0,"No private runtime was downloaded.");
    // The automatic setting uses the same startup checker and owning updater.
    await box.stop();
    const latest = npm.said.latest = "2.4.5";
    write(path.join(box.root,"opencode-next"),good(latest),{mode:0o700});
    choose(box.home,"agent-updates",{themselves:true});
    // Force the normal four-hour cache to expire rather than wait for it.
    const cache = path.join(box.home,"run","agents","program-cache");
    for (const file of fs.readdirSync(cache)) {
      const where = path.join(cache,file);
      const value = JSON.parse(fs.readFileSync(where,"utf8"));
      value.at = 0;
      write(where, JSON.stringify(value));
    }
    listener = await box.start();
    await until(() => fs.readFileSync(program,"utf8") === good(latest),"Background automatic update did not run.",30000);
    await until(async () => (await notices()).some(each => each.id === "opencode-updated-2.4.5"), "Automatic update didn't publish its notice.");
    assert.equal(fs.existsSync(privateProgram),false);
    assert.equal(npm.said.downloads,0);
  } finally {
    await lease?.stop();
    await box.close();
    await npm.close();
  }
});

// Native Windows npm's command shim can stay byte-for-byte identical when its
// underlying native binary changes. No installer or real registry is used.
test("Windows OpenCode follows the npm-owned binary behind its unchanged command shim", {
  skip: process.platform !== "win32",
  timeout: 90000,
}, async () => {
  const box = await scriptedCodex();
  const npm = await registry("2.4.4", "@opencode/cli");
  const bin = path.join(box.root,".local","bin");
  const shim = path.join(bin,"opencode.cmd");
  const pkg = path.join(bin,"node_modules","@opencode","cli");
  const program = path.join(pkg,"bin","opencode.exe");
  const privateProgram = path.join(box.home,"engine","2.2.6","opencode.exe");
  try {
    box.env.KUVO_TEST_NPM_REGISTRY = npm.url;
    write(privateProgram,"private fixture");
    write(path.join(pkg,"package.json"),'{"version":"2.2.6"}');
    write(program,"2.2.6\r\n");
    const contents = `@echo off
if "%~1"=="--version" (type "%~dp0node_modules\\@opencode\\cli\\bin\\opencode.exe" & exit /b 0)
if "%~1"=="serve" (echo --hostname --port & exit /b 0)
if "%~1"=="api" (echo GET POST & exit /b 0)
exit /b 2
`;
    write(shim,contents.replace(/\n/g,"\r\n"));
    write(path.join(bin,"npm.cmd"),`@echo off\r\nif not "%~1"=="install" exit /b 2\r\ncopy /y "%USERPROFILE%\\opencode-next" "%~dp0node_modules\\@opencode\\cli\\bin\\opencode.exe" >nul\r\n`);
    const listener = await box.start();
    const row = async fresh => {
      const reply = await request(listener,"GET","kuvo/agents/api/integration"+(fresh?"?fresh=1":""),undefined,headers,30000);
      assert.equal(reply.status,200,reply.text);
      return reply.json.data.find(each => each.id === "opencode-agent").metadata;
    };
    await row(true);
    await until(async () => (await row()).version === "2.2.6","The shim wasn't discovered.");
    assert.equal((await row()).updateCommand,"npm install -g @opencode/cli@latest");
    write(program,"2.4.3\r\n");
    await row(true);
    await until(async () => (await row()).version === "2.4.3","The executable behind the unchanged shim wasn't rechecked.");
    write(path.join(box.root,"opencode-next"),"2.4.4\r\n");
    const update = await request(listener,"POST",updates,{},headers,30000);
    assert.equal(update.status,200,update.text);
    assert.deepEqual(update.json.data,{updating:["opencode"]});
    await until(async () => (await row()).programUpdate?.state === "updated","The owning npm updater didn't finish.");
    assert.equal((await row()).version,"2.4.4");
    assert.equal(fs.readFileSync(privateProgram,"utf8"),"private fixture");
  } finally {
    await box.close();
    await npm.close();
  }
});

// The native Windows method downloads the maker's standalone executable into
// a user PATH directory. The fixture already has that directory on PATH so
// it can never edit the real Windows user's registry.
test("native Windows Install downloads OpenCode to the isolated user's PATH", {
  skip: process.platform !== "win32",
  timeout: 90000,
}, async () => {
  const { execFileSync } = await import("node:child_process");
  const { createHash } = await import("node:crypto");
  const box = await scriptedCodex();
  const bin = path.join(box.root,".opencode","bin");
  const program = path.join(bin,"opencode.exe");
  const pack = path.join(box.root,"fixture");
  const standalone = path.join(pack,"package","bin","opencode.exe");
  const system = path.join(box.env.SystemRoot,"System32");
  fs.mkdirSync(path.dirname(standalone),{recursive:true});
  fs.mkdirSync(bin,{recursive:true});
  const source = path.join(box.root,"opencode.cs");
  write(source,`using System;
public class Program {
  public static int Main(string[] args) {
    if (args.Length == 1 && args[0] == "--version") { Console.WriteLine("2.2.6"); return 0; }
    if (args.Length == 2 && args[1] == "--help") {
      if (args[0] == "serve") { Console.WriteLine("--port --hostname"); return 0; }
      if (args[0] == "api") { Console.WriteLine("GET POST"); return 0; }
    }
    return 2;
  }
}`);
  let downloads = 0, npm;
  try {
    // Compile a local stand-in using the OS's compiler. Never execute a vendor installer.
    execFileSync(path.join(system,"WindowsPowerShell","v1.0","powershell.exe"), [
      "-NoProfile","-NonInteractive","-Command",
      "$ErrorActionPreference='Stop'; Add-Type -Path $env:KUVO_TEST_SOURCE -OutputAssembly $env:KUVO_TEST_EXE -OutputType ConsoleApplication",
    ], {env:{...box.env,KUVO_TEST_SOURCE:source,KUVO_TEST_EXE:standalone},cwd:box.root});
    const archive = execFileSync(path.join(system,"tar.exe"),["-czf","-","-C",pack,"package"],{env:box.env});
    const integrity = "sha512-"+createHash("sha512").update(archive).digest("base64");
    npm = http.createServer((ask,answer)=>{
      if (ask.url === "/archive") { downloads++; answer.end(archive); }
      else if (/^\/@opencode%2Fcli(?:-windows-(?:arm64|x64)(?:-baseline)?)?\/(?:latest|2\.2\.6)$/.test(ask.url)){
        answer.setHeader("content-type","application/json");
        answer.end(JSON.stringify({version:"2.2.6",dist:{tarball:`http://127.0.0.1:${npm.address().port}/archive`,integrity}}));
      } else { answer.writeHead(404); answer.end("{}"); }
    });
    await new Promise(resolve=>npm.listen(0,"127.0.0.1",resolve));
    box.env.KUVO_TEST_NPM_REGISTRY = `http://127.0.0.1:${npm.address().port}`;
    box.env.PATH = [bin,box.env.PATH].join(path.delimiter);
    const listener = await box.start();
    const install = await request(listener,"POST","kuvo/agents/api/integration/opencode-agent/install",{},headers,30000);
    assert.equal(install.status,200,install.text);
    assert.deepEqual(install.json.data,{installed:true,version:"2.2.6"});
    assert.equal(fs.existsSync(program),true);
    assert.equal(execFileSync(program,["--version"],{env:box.env}).toString().trim(),"2.2.6");
    assert.equal(fs.existsSync(path.join(box.home,"engine","2.2.6","opencode.exe")),false);
    assert.equal(downloads,1,"Only the terminal program is installed.");
  } finally {
    await box.close();
    if (npm) await new Promise(resolve=>npm.close(resolve));
  }
});
