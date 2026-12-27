// Tagged SSH transcripts and golden homes opened by the selected box binary.
import { hasWire, loadWire } from "./paired.mjs";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, renameSync, rmSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { queueReady, boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, serving, startBox, relayAddress, until, write } from "./adapter.mjs";
import { currentChecks } from "./compat/current-checks.mjs";
import { standInEngine } from "./engine.mjs";
import { providers, seedAcpSession } from "./acp.mjs";
import { generateCurrent, generateRelease } from "./compat/generate.mjs";
import { fixed, runSync, tags, withTag, taggedCommand } from "./compat/tagged.mjs";
import { announcedAgents, publicKey } from "./peer-fixture.mjs";
import { saveItems, savedItems } from "./queue-store.mjs";
import { chosen, save } from "./settings-store.mjs";
import { wakesOf } from "./wakes.mjs";
import { savedQueue } from "./line.mjs";
import { bench } from "./bench.mjs";
import { readSetup } from "./setup-store.mjs";

function command(binary, home, env, args, input) {
  return runSync(binary.file, args, { ...env, KUVO_HOME: home }, home, input);
}

// What beta.1's own link (its one bundled file, copied from its tag into `root`) makes of the
// frames a machine mailed its Mac (compat/released-reader.mjs), each read afresh.
async function releasedReader(root) {
  const script = path.join(root, "beta1-link.mjs");
  await withTag(tags[1], world => copyFileSync(world.script, script));
  const reader = fileURLToPath(new URL("./compat/released-reader.mjs", import.meta.url));
  return (macKey, machineKey, frames) => {
    const folder = mkdtempSync(path.join(root, "mac-")), framesFile = path.join(folder, "frames.json");
    write(framesFile, JSON.stringify(frames));
    return JSON.parse(runSync(process.execPath, [reader, script, macKey.toString("hex"), machineKey, framesFile, folder],
      isolatedEnv(folder), folder));
  };
}

function layout(home) {
  return readJSON(path.join(home, "folder-version.json")).version;
}

for (const tag of tags) {
  test(`a machine set up by ${tag} keeps its identity and settings`, { timeout: 60000 }, async () => {
    const root = scratch();
    const binary = boxBinary();
    const relay = await localRelay();
    let proc;
    try {
      const seed = path.join(root, "release");
      await generateRelease(tag, seed, { app: false });
      const home = path.join(seed, "machine");
      privateHome(home);
      const env = isolatedEnv(root);
      const linkFile = path.join(home, "run/link.json");
      const before = readJSON(linkFile);
      const vectors = path.join(seed, "vectors.json");
      const { setup, mail } = readJSON(vectors);
      write(linkFile, JSON.stringify({ ...before, relay: relay.url }));
      proc = startBox({ binary, home, env, relay });
      const info = await request(await proc.ready(), "GET", "kuvo/info");
      assert.equal(info.status, 200, info.text);
      if (tag === tags[1]) {
        const recipient = relayAddress(Buffer.from(before.secret, "base64url"));
        await until(() => relay.has(recipient), "the beta.1 machine did not connect to the relay");
        const mac = relay.device(fixed(3));
        try {
          mac.send(recipient, Buffer.from(mail.frame, "hex"));
          await until(() => readJSON(linkFile).legacy?.[JSON.parse(setup.input).mac]?.at === JSON.parse(mail.plaintext).at,
            "the newer beta.1 peers list did not arrive");
        } finally {
          mac.leave();
        }
      }
      await proc.stop();
      assert.equal(layout(home), 23);
      const after = readJSON(linkFile);
      assert.equal(after.name, "Fixture Machine");
      assert.equal(after.key, before.key);
      assert.equal(after.secret, before.secret);
      const mac = JSON.parse(setup.input).mac;
      if (mac) assert.deepEqual(after.legacy[mac], { ...before.peersFrom[mac], at: JSON.parse(mail.plaintext).at });
    } finally {
      await proc?.stop();
      await relay.close();
      rmSync(root, { recursive: true, force: true });
    }
  });

  test(`the ${tag} app folder moves its conversations and attachments`,
    { timeout: 120000, skip: process.platform !== "darwin" && "The released Mac move requires APFS and plutil." }, async () => {
      const root = scratch();
      try {
        const destination = path.join(root, "release");
        await generateRelease(tag, destination);
        const mac = readJSON(path.join(destination, "app-world.json"));
        const env = { ...isolatedEnv(root), HOME: mac.home, USERPROFILE: mac.home };
        const args = ["rehome", ".kuvo-code", "--run", "--app", mac.bundle, "--release", mac.release, "--engine", mac.engine];
        mkdirSync(mac.K, { recursive: true });
        const old = path.join(mac.S, "phone-link.json");
        const saved = readFileSync(old);
        const output = command(boxBinary(), mac.K, env, args);
        const result = JSON.parse(output.trim().split("\n").at(-1));
        assert.equal(result.result, "done", output);
        assert.equal(layout(mac.K), 23);
        assert.deepEqual(readFileSync(old), saved);
        assert.equal(readFileSync(path.join(mac.K, "box/kind"), "utf8"), "mac\n");
        assert.equal(readFileSync(path.join(mac.K, "attachments/ses_a/with space.png"), "utf8"), "PNGDATA");
        assert.equal(readFileSync(path.join(mac.K, "chats/c1/notes.md"), "utf8"), "chat");
        if (tag === tags[1]) {
          const list = readJSON(old);
          assert.deepEqual(readJSON(path.join(mac.K, "run/outbox/sending/ltr_fixture.json")), {
            from: "ses_source", to: "ses_target", text: "Keep this letter.", wait: false,
            at: 1760000000000, peer: list.machines["fixture-machine"].key,
          });
        }
        const db = new DatabaseSync(path.join(mac.K, "data/opencode/opencode.db"), { readOnly: true });
        try {
          assert.deepEqual(db.prepare("SELECT title FROM session_v2 ORDER BY title").all().map(row => row.title),
            ["chat", "chat (fork #1)", "git edit", "in worktree", "plain"]);
          assert.equal(db.prepare("SELECT count(*) AS n FROM session_message").get().n, 13);
        } finally {
          db.close();
        }
      } finally {
        rmSync(root, { recursive: true, force: true });
      }
    });
}

test("the current TypeScript beta's setup records survive opening at layout 23", {
  timeout: 30000, skip: process.platform === "win32" && "The TypeScript beta never made a native Windows home.",
}, async () => {
  const root = scratch();
  const relay = await localRelay();
  let proc;
  try {
    const binary = boxBinary();
    const { home, env } = generateCurrent(root);
    const linkFile = path.join(home, "run/link.json");
    const original = readJSON(linkFile);
    proc = startBox({ binary, home, env, relay });
    const reply = await request(await serving(proc), "GET", "kuvo/setup");
    assert.equal(reply.status, 200, reply.text);
    assert.equal(reply.json.setup, "set_8gOLfHXdUhmcVfSh9NOsAQ");
    assert.deepEqual(reply.json.computers.map(({ name, role }) => [name, role]), [["Golden Computer", "primary"]]);
    await proc.stop();
    assert.equal(layout(home), 23);
    const link = readJSON(linkFile);
    for (const key of ["key", "computerHistory", "memberRemovals", "releasedSetup", "releasedWork",
      "releasedDatabaseWork", "releasedScopedWork"]) {
      assert.deepEqual(link[key], original[key], key);
    }
  } finally {
    await proc?.stop();
    await relay.close();
    rmSync(root, { recursive: true, force: true });
  }
});

test("the beta.1 Mac alone replaces its peer list, even before its address is known", { timeout: 60000 }, async () => {
  const root = scratch();
  const relay = await localRelay();
  let proc, engine;
  const mac = relay.device(fixed(3)), second = relay.device(fixed(9));
  try {
    const seed = path.join(root, "release");
    await generateRelease(tags[1], seed, { app: false });
    const home = path.join(seed, "machine"), env = isolatedEnv(root);
    privateHome(home);
    engine = await standInEngine(root, env);
    // The Rust box has no engine: the machine's conversations are its coding agents'.
    // Register their project explicitly rather than relying on an engine directory's basename.
    const directory = path.join(root, "project");
    mkdirSync(directory);
    write(path.join(home, "box/projects.json"), JSON.stringify({ version: 1, projects: [{ directory, name: "machine" }] }));
    seedAcpSession(home, "ses_machineWork", providers.agy, { title: "API work", directory });
    seedAcpSession(home, "ses_machineNew", providers.agy, { title: "", directory, updated: 2 });
    const releasedRead = await releasedReader(root);
    const file = path.join(home, "run/link.json");
    const before = readJSON(file), { setup, mail, roster } = readJSON(path.join(seed, "vectors.json"));
    const key = JSON.parse(setup.input).mac;
    const at = JSON.parse(mail.plaintext).at - 1;
    before.peersFrom[key].peers = [];
    write(file, JSON.stringify({ ...before, relay: relay.url }));
    const recipient = relayAddress(Buffer.from(before.secret, "base64url"));
    const send = (device, frame) => device.send(recipient, Buffer.from(frame, "hex"));
    proc = startBox({ binary: boxBinary(), home, env, relay });
    const server = await proc.ready();
    await until(() => relay.has(recipient), "machine connects");
    const peerKeysOf = async record => {
      const result = await request(record, "GET", "kuvo/computers");
      assert.equal(result.status, 200, result.text);
      return result.json.computers.map(row => row.key).sort();
    };
    const peerKeys = async () => {
      const result = await request(server, "GET", "kuvo/computers");
      assert.equal(result.status, 200, result.text);
      return result.json.computers.map(row => row.key).sort();
    };
    const waitFor = async expected => until(async () => JSON.stringify(await peerKeys()) === JSON.stringify(expected.sort()),
      () => "unexpected computer roster: " + JSON.stringify(readJSON(file)), 10000);
    const heard = async (peer, at) => until(() => {
      const entries = path.join(home, "run/peer-agents.json");
      return existsSync(entries) && announcedAgents(home)[peer]?.at === at;
    }, "peer announcement did not arrive");
    await waitFor([roster.own.key]);
    send(mac, roster.added);
    await waitFor([roster.own.key, key, roster.second.key]);
    assert.deepEqual(readJSON(file).legacy[key].peers.map(row => row.key), [key, roster.second.key, roster.own.key]);
    // The Mac asks for the machine's agents (beta.1's own mail), and reads the answer with its own
    // link: the machine's conversations, newest first, by their names and project.
    send(mac, mail.frame);
    const frames = [];
    for (let quiet = Date.now() + 20000; Date.now() < quiet;) {
      const bytes = await mac.next(Math.max(1, quiet - Date.now())).catch(() => null);
      if (!bytes) break;
      frames.push(bytes.subarray(17).toString("hex"));
      const read = releasedRead(fixed(2), roster.own.key, frames);
      if (read.agents[roster.own.key]?.list.length) break;
    }
    assert.deepEqual(releasedRead(fixed(2), roster.own.key, frames).agents[roster.own.key]?.list, [
      { session: "ses_machineNew", name: "New session", kind: "session", project: "machine" },
      { session: "ses_machineWork", name: "API work", kind: "session", project: "machine" },
    ], "what beta.1's link took from the machine's mail");
    send(mac, roster.stale);
    await heard(key, at + 3);
    assert.equal(readJSON(file).legacy[key].at, at + 2);
    send(second, roster.notEnroller);
    await heard(roster.second.key, at + 4);
    assert.deepEqual(Object.keys(readJSON(file).legacy), [key]);
    assert.deepEqual(await peerKeys(), [roster.own.key, key, roster.second.key].sort());
    send(mac, roster.removed);
    await waitFor([roster.own.key, key]);
    assert.equal(readJSON(file).legacy[key].at, at + 3);

    // A beta.1 Mac that never updates is no dead end. The relay found it gone two minutes ago.
    mac.leave();
    await proc.stop();
    write(path.join(home, "run/peer-reach.json"), JSON.stringify({ [key]: Date.now() - 120_000 }));
    proc = startBox({ binary: boxBinary(), home, env, relay });
    const again = await proc.ready();
    const rowOf = async () => (await request(again, "GET", "kuvo/computers")).json.computers.find(row => row.key === key);
    let row;
    await until(async () => (row = await rowOf())?.reach === "away", () => "the quiet Mac isn't away: " + JSON.stringify(row));
    const unlink = () => request(again, "POST", `kuvo/computers/${encodeURIComponent(key)}/unlink`, {}, { "x-kuvo-from": "app" });
    // Rust offers Remove, as the app opens it, and lets the Mac go with the computers it listed.
    const remove = row.actions.find(action => action.id === "remove");
    assert.deepEqual(remove?.removal, { choices: ["unlink"] }, JSON.stringify(row.actions));
    const removed = await unlink();
    assert.equal(removed.status, 200, removed.text);
    assert.equal(removed.json.removal.state, "unlinked");
    // (The list follows just after the answer.)
    await until(async () => (await peerKeysOf(again)).join() === roster.own.key,
      () => "the removed Mac is still listed: " + JSON.stringify(readJSON(file)), 10000);
    const link = readJSON(file);
    assert.equal(link.legacy?.[key], undefined);
    assert.equal((link.macs ?? []).includes(key), false);
  } finally {
    mac.leave(); second.leave();
    await proc?.stop();
    await engine?.close();
    await relay.close();
    rmSync(root, { recursive: true, force: true });
  }
});

// The beta.1 Mac keeps its machines' records: a rename asked on one of them is made there, never saved here.
test("a rename on a beta.1 machine is handed to the Mac that keeps its records", { timeout: 60000, skip: !hasWire() && "Provide the stored release wire fixture" }, async () => {
  const root = scratch();
  const relay = await localRelay();
  let proc;
  const mac = relay.device(fixed(3));
  try {
    const seed = path.join(root, "release");
    await generateRelease(tags[1], seed, { app: false });
    const home = path.join(seed, "machine"), env = isolatedEnv(root);
    privateHome(home);
    const wire = await loadWire(home, env);
    const file = path.join(home, "run/link.json");
    const before = readJSON(file), { setup, mail, roster } = readJSON(path.join(seed, "vectors.json"));
    const key = JSON.parse(setup.input).mac;
    const at = JSON.parse(mail.plaintext).at;
    write(file, JSON.stringify({ ...before, relay: relay.url }));
    const recipient = relayAddress(Buffer.from(before.secret, "base64url"));
    // The Mac signs with fixed(2) and the machine's static key is fixed(6), as in the release's vectors.
    const seal = value => wire.frame(wire.Frame.mail, 0, wire.sealOneWay(Buffer.from(JSON.stringify(value)), fixed(2),
      wire.publicOf(fixed(6)), wire.MAIL_PROLOGUE).message);
    const open = bytes => {
      try { return JSON.parse(wire.openOneWay(wire.readFrame(bytes.subarray(17)).body, fixed(2), wire.publicOf(fixed(6))).payload); }
      catch { return {}; }
    };
    proc = startBox({ binary: boxBinary(), home, env, relay });
    const server = await proc.ready();
    await until(() => relay.has(recipient), "machine connects");
    mac.send(recipient, Buffer.from(roster.added, "hex"));
    await until(async () => (await request(server, "GET", "kuvo/computers")).json?.computers?.some(row => row.key === roster.second.key),
      "the Mac's peer list did not arrive");
    const rename = (computer, name) => request(server, "PATCH", `kuvo/computers/${computer}`, { name }, { "x-kuvo-from": "mac" }, 30000);
    const isMac = await rename(key, "Studio");
    assert.equal(isMac.status, 409, isMac.text);
    assert.match(isMac.json.message, /is a Mac: it goes by the name it has there\./);
    const older = await rename(roster.second.key, "Bench");
    assert.equal(older.status, 409, older.text);
    assert.match(older.json.message, /needs a newer version of Kuvo to rename your machines\./);
    mac.send(recipient, seal({ at: at + 20, agents: { at: at + 20, list: [], features: ["computers.manage"] } }));
    await until(() => {
      const told = path.join(home, "run/peer-agents.json");
      return existsSync(told) && announcedAgents(home)[key]?.features?.includes("computers.manage");
    }, "the Mac's features did not arrive");
    // The received announcement is saved before the in-memory view is
    // published. The route exposes that view's list of advertised features.
    await until(async () => {
      const answer = await request(server, "GET", "kuvo/computers");
      assert.equal(answer.status, 200, answer.text);
      return answer.json.computers.find(row => row.key === key)?.features?.includes("computers.manage");
    }, "The Mac's rename capability was not published");
    const renamed = rename(roster.second.key, "  Bench  ");
    let act;
    while (!act) act = open(await Promise.race([
      mac.next(20000),
      renamed.then(answer => assert.fail("The rename answered without forwarding: " + answer.text)),
    ])).workQueue?.act;
    assert.deepEqual({ area: act.area, item: act.item, method: act.method, body: act.body },
      { area: "computers", item: roster.second.key, method: "PATCH", body: { name: "Bench" } });
    mac.send(recipient, seal({ at: at + 21, workQueue: { acted: { id: act.id, status: 200, value: { name: "Bench" } } } }));
    const answer = await renamed;
    assert.equal(answer.status, 200, answer.text);
    assert.deepEqual(answer.json, { name: "Bench" });
    assert.ok(!readFileSync(file, "utf8").includes("Bench"), "the name stays the Mac's to keep");
  } finally {
    mac.leave();
    await proc?.stop();
    await relay.close();
    rmSync(root, { recursive: true, force: true });
  }
});

// The released Mac invokes these verbs over SSH independently of the relay.
test("the beta.1 Mac reads, adopts and changes machine settings over SSH", { timeout: 60000 }, async () => {
  const root = scratch();
  let proc;
  const relay = await localRelay();
  try {
    const seed = path.join(root, "release");
    await generateRelease(tags[1], seed, { app: false });
    const binary = boxBinary(), env = isolatedEnv(root);
    const target = path.join(root, "ssh");
    privateHome(target);
    const { ssh } = readJSON(path.join(seed, "vectors.json"));
    const denied = JSON.parse(command(binary, target, env, ["box", "change"], ssh[2].input));
    assert.deepEqual(denied, { status: 409, message: "This machine's settings aren't its own yet." });
    for (const item of ssh) {
      // A Rust machine answers routes through its resident. The actual settings
      // verbs must also work between resident starts, as the released Mac uses them.
      if (item.args[1] === "route") {
        proc = startBox({ binary, home: target, env, relay });
        await proc.ready();
      }
      const actual = JSON.parse(command(binary, target, env, item.args, item.input));
      const expected = JSON.parse(item.output);
      // The historical reader decodes these fields and ignores new defaults.
      const select = (found, wanted) => Object.fromEntries(Object.keys(wanted).map(key => [key, found?.[key]]));
      const decoded = select(actual, expected);
      if (expected.settings) decoded.settings = select(decoded.settings, expected.settings);
      if (expected.body) {
        expected.body = JSON.parse(expected.body);
        decoded.body = select(JSON.parse(decoded.body), expected.body);
      }
      assert.deepEqual(decoded, expected, item.args.join(" "));
    }
    assert.equal(readFileSync(path.join(target, "box/keys/KUVO_KEY_NOTION"), "utf8"), "fixture-value");
    const repeat = JSON.parse(command(binary, target, env, ["box", "adopt"], '{"settings":{"instructions":["OLD.md"]}}'));
    assert.equal(repeat.status, "own");
    assert.deepEqual(repeat.settings.instructions, ["UPDATED.md"]);
    const erased = JSON.parse(command(binary, target, env, ["box", "key", "KUVO_KEY_NOTION"], ""));
    assert.deepEqual(erased, {status: 200});
    assert.equal(existsSync(path.join(target, "box/keys/KUVO_KEY_NOTION")), false);
  } finally {
    await proc?.stop();
    await relay.close();
    rmSync(root, { recursive: true, force: true });
  }
});

// A Mac's settings seed in a format this build doesn't know is refused before anything is written;
// the earlier seed (no format) and the current one are both taken.
test("a machine refuses a settings seed in a format it doesn't know before writing", { timeout: 60000 }, async () => {
  const root = scratch();
  try {
    const binary = boxBinary(), env = isolatedEnv(root);
    const run = (home, input) => spawnSync(binary.file, ["box", "adopt"],
      { env: { ...env, KUVO_HOME: home }, cwd: home, input, encoding: "utf8", timeout: 30000 });
    const target = path.join(root, "refused");
    privateHome(target);
    const entries = () => readdirSync(target, { recursive: true }).sort();
    const before = entries();
    const changes = { settings: {}, keys: { KUVO_KEY_NOTION_TOKEN: "test-key" } };
    for (const formatVersion of [2, 77, null, "1"]) {
      const refused = run(target, JSON.stringify({ ...changes, formatVersion }));
      assert.equal(refused.status, 1, refused.stdout + refused.stderr);
      assert.match(refused.stderr, /Box settings seed format version .* is unsupported/);
      assert.deepEqual(entries(), before);
    }
    for (const [name, marker] of [["earlier", {}], ["current", { formatVersion: 1 }]]) {
      const home = path.join(root, name);
      privateHome(home);
      const taken = run(home, JSON.stringify({ ...marker, settings: {}, keys: { KUVO_KEY_NOTION_TOKEN: "seed-value" } }));
      assert.equal(taken.status, 0, taken.stdout + taken.stderr);
      assert.equal(JSON.parse(taken.stdout).seeded, true);
      assert.equal(readFileSync(path.join(home, "box", "keys", "KUVO_KEY_NOTION_TOKEN"), "utf8").trim(), "seed-value");
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// (The TypeScript box syncs folders as it writes, which native Windows refuses, so no computer there
// has this home; WSL 2 does.)
test("the current TypeScript beta's durable records survive opening at layout 23", {
  timeout: 30000, skip: process.platform === "win32" && "The macOS fixture has Unix paths.",
}, async () => {
  const root = scratch();
  const relay = await localRelay();
  let proc;
  try {
    const binary = boxBinary();
    const { home, directory, env } = generateCurrent(root);
    // The immutable TypeScript capture predates automatic summaries. Add the native
    // additive settings and header here, as a newer computer's saved home carries them.
    const summaryFiles = ["conversation-compaction.json", "conversation-compaction-bots.json", "conversation-compaction-sessions.json"];
    for (const [index, file] of summaryFiles.entries()) {
      write(path.join(home, "box", file), JSON.stringify(String(600000 + index * 100000)));
    }
    write(path.join(home, "box/choices-before.json"), JSON.stringify({
      formatVersion: 1, choices: { branch_prefix: "mine/" },
    }));
    const summaryHeader = path.join(home, "agents/sessions/ses_golden/session.json");
    write(summaryHeader, JSON.stringify({ ...readJSON(summaryHeader), summarizeLimit: "900000" }));
    // Synthetic native records added after the TypeScript capture. The installation
    // stores a reference only. An unverified deletion receipt grants no file access.
    write(path.join(home, "box/marketplace/standalone-v1.json"), JSON.stringify({
      format: 1, skills: [], apps: [{
        id: "sample", title: "Sample", category: "Tools", summary: "Sample integration",
        url: "https://example.invalid/mcp", origin: "custom", auth: "vault",
        installation: "5e542bf0-bf27-4226-850e-837318e9c464",
        vault_header: { item: "v_sample", header: "Authorization", bearer: true },
      }],
    }));
    write(path.join(home, "run/feedback/local.json"), JSON.stringify({
      format: 1, install: "a".repeat(32), key: "b".repeat(32), draft: { message: "Unsent feedback" },
    }));
    write(path.join(home, "run/set-up-on.json"), JSON.stringify({ version: 1, salt: "c".repeat(32), machine: "d".repeat(64) }));
    write(path.join(home, "run/tray.json"), JSON.stringify({ version: 1, enabled: false }));
    write(path.join(home, "run/at-computer.json"), JSON.stringify({ v: 1, own: { state: "away", since: 1790000000000 }, others: {} }));
    // The Mac keeps a Not Now decision for 24 hours, even across a restart.
    write(path.join(home, "run/mac-asks/accessibility.json"), JSON.stringify({ v: 1, allowed: false, at: Date.now() }));
    // The resident wrote these for ses_golden. Renew the timestamps in the private
    // copy so the proposal is still waiting (three days) and Undo is live (30 days).
    const [pending, undo] = ["prp_h4bVZXbVg45T.json", "und_Pp7DK4HyGjUX.json"].map(file => {
      const record = readJSON(new URL(`./compat/fixtures/proposals/${file}`, import.meta.url));
      record.at = Date.now();
      write(path.join(home, "run/proposals", file), JSON.stringify(record, null, 2), { mode: 0o600 });
      return record;
    });
    write(path.join(home, "group_chats/group_chat_wait/group_chat.json"),
      readFileSync(new URL("../../box/crates/kuvo_work/tests/group_chats/waiting.json", import.meta.url)));
    write(path.join(home, "group_chats/peer/future.json"), JSON.stringify({ kuvo: 2, future: "delivery" }));
    write(path.join(home, "run/group-chats-away.json"), JSON.stringify({ since: 1790000000000, online: true }));
    write(path.join(home, "run/pages.json"), JSON.stringify([{ url: "https://example.invalid/", verifiedAddress: true }]));
    write(path.join(home, "run/deleted-downloads-v1.json"), JSON.stringify([{
      id: "sample", original: "sample.txt", until: 4102444800000, signature: "unverified",
    }]));
    // Valid computer IDs are kept as they are, and a check made just now isn't due again today.
    write(path.join(home, "run/analytics/identity.json"), JSON.stringify({ install: "0".repeat(31) + "1", setup: "0".repeat(31) + "2" }));
    write(path.join(home, "run/marketplace-waits.json"), JSON.stringify({ v: 1, waits: [{ text: "https://github.com/fixture/skills", title: "skills", until: 4102444800000, since: Date.now() }] }));
    write(path.join(home, "run/skill-updates.json"), JSON.stringify({ checked: Math.floor(Date.now() / 1000), told: { sample: "1.0.0" } }));
    // The capture's Work Queue is in the files earlier versions kept: its item, as this version keeps it.
    const workQueue = path.join(home, "run/work-queue");
    const queueItems = readJSON(path.join(workQueue, "queues/usr_you.json")).items;
    saveItems(workQueue, "usr_you", queueItems);
    // The Vault's list came after the capture: one a computer has of the setup it's in.
    const vaultLists = path.join(home, "box/vault/lists");
    const listName = createHash("sha256").update("set_8gOLfHXdUhmcVfSh9NOsAQ").digest("hex").slice(0, 32) + ".db";
    mkdirSync(vaultLists, { recursive: true, mode: 0o700 });
    const list = new DatabaseSync(path.join(vaultLists, listName));
    list.exec(readFileSync(new URL("../../box/crates/kuvo_store/src/vault_list.rs", import.meta.url), "utf8").match(/CREATE TABLE row \([^]+?WITHOUT ROWID;"/)[0].slice(0, -1) + " PRAGMA user_version = 1;");
    list.close();
    // So did the Vault's records: as they are where the older files couldn't be taken in yet.
    const vaultRecords = path.join(home, "box/vault/vault.db");
    const records = new DatabaseSync(vaultRecords);
    records.exec(readFileSync(new URL("../../box/crates/kuvo_store/src/vault_rows.rs", import.meta.url), "utf8").match(/CREATE TABLE row \([^]+?sealed TEXT NOT NULL\);"/)[0].slice(0, -1) + " PRAGMA user_version = 1;");
    records.close();
    // The capture's wake-up, on a conversation that still has it and at a time to come.
    const wakeFolder = path.join(home, "wakes/ses_golden"), wakeFile = "4102444800-3e5c1f7281e20bca-1w";
    write(path.join(wakeFolder, "session"), "ses_golden");
    renameSync(path.join(wakeFolder, "wakes/1760604800-3e5c1f7281e20bca-1w"), path.join(wakeFolder, "wakes", wakeFile));
    const wake = [wakeFile, readFileSync(path.join(wakeFolder, "wakes", wakeFile), "utf8"), readFileSync(path.join(wakeFolder, "summaries/3e5c1f7281e20bca"), "utf8")];
    const pins = { bot_golden: 0, bot_gone: false, later_kind: "kept" };
    save(home, "pins", pins);
    const families = currentChecks(root);
    const durable = [
      "folder-version.json", "box/projects.json", "box/opencode.json", "box/time-zone.json",
      ...summaryFiles.map(file => "box/" + file),
      "bots/personalities.json",
      "agents/usage/settings.json",
      "box/vault/key.json", "box/vault/items.json", "box/vault/grants.json", "box/vault/paused.json",
      "box/git.json", "box/keys/KUVO_KEY_NOTION",
      "groups/grp_golden/group.json", "groups/grp_golden/messages.json",
    ];
    const bytes = durable.map(file => readFileSync(path.join(home, file)));
    const original = readJSON(path.join(home, "run/link.json"));
    const sessionFile = path.join(home, "agents/sessions/ses_golden/session.json");
    const sessionBefore = readJSON(sessionFile);
    const queueFile = path.join(home, "run/queues.json");
    const queueBefore = readJSON(queueFile).ses_golden;
    const transcriptBefore = new DatabaseSync(path.join(home, "agents/sessions/ses_golden/messages-v1.sqlite"), { readOnly: true });
    let originalMessage;
    try {
      originalMessage = JSON.parse(transcriptBefore.prepare("SELECT body FROM message ORDER BY position").get().body);
    } finally { transcriptBefore.close(); }
    assert.equal(layout(home), 23);
    proc = startBox({ binary, home, env, relay });
    const server = await serving(proc);
    const get = async route => {
      const reply = await request(server, "GET", route);
      assert.equal(reply.status, 200, reply.text);
      return reply.json;
    };
    const { projects } = await get("kuvo/projects");
    assert.match(projects[0].id, /^project_[0-9a-f]{16}$/);
    assert.deepEqual(projects, [{ id: projects[0].id, name: "Golden Project", displayName: "Golden Project", directory, run: "npm test", folders: [] }]);
    assert.deepEqual((await get("kuvo/personalities")).personalities,
      [{ id: "custom.golden", name: "Golden Notes", description: "Keep precise notes.", symbol: "note.text", updated: 1 }]);
    const setup = await get("kuvo/setup");
    assert.equal(setup.setup, "set_8gOLfHXdUhmcVfSh9NOsAQ");
    assert.deepEqual(setup.computers.map(({ name, role }) => [name, role]), [["Golden Computer", "primary"]]);
    const queueReply = await queueReady((method, route) => request(server, method, route), "kuvo/work-queue/items/wqi_golden12345678901234");
    const { item } = queueReply.json;
    assert.equal(item.title, "Keep this item");
    assert.equal(item.number, 1);
    assert.deepEqual((await get("kuvo/bots")).bots.map(bot => bot.name), ["Golden Bot"]);
    const { asks, undos } = await get("kuvo/sessions/ses_golden/asks");
    const card = asks.find(ask => ask.id === pending.id);
    assert.equal(card?.proposal?.kind, pending.kind);
    assert.equal(card.title, pending.title);
    assert.deepEqual(undos, [{ id: undo.id }]);
    assert.notEqual(server.pid, 2147483647);
    const agents = readJSON(path.join(home, "run/agents.json"));
    assert.ok(Array.isArray(agents.agents), "the resident publishes the agents directory");
    await until(() => !existsSync(path.join(home, "run/outbox/sending/ltr_golden.json")),
      "the expired letter remained in the outbox");
    // The captured turn was open when its writer stopped. On first native
    // startup it must settle exactly once, retaining the original message.
    await until(() => readJSON(sessionFile).outcome === "interrupted",
      "the golden conversation did not settle its interrupted turn");
    // The expired letter reports its failure into the sender's waiting queue,
    // without replacing the prompt already kept there.
    await until(() => savedQueue(home, "ses_golden")?.waiting.length === 2,
      "the expired letter did not report its failure to the saved queue");
    await proc.stop();
    // (Its files were taken in, and are gone.)
    assert.equal(existsSync(queueFile), false);
    const { waiting: [first, { message, ...notice }], ...afterQueue } = savedQueue(home, "ses_golden");
    assert.match(notice.id, /^msg_[A-Za-z0-9_-]+$/);
    assert.notEqual(notice.id, queueBefore.waiting[0].id);
    assert.ok(Number.isSafeInteger(notice.at) && notice.at >= sessionBefore.time.activity && notice.at <= Date.now());
    // Rewriting the beta queue carries the person's pause into the current owner field.
    const { userPaused, waiting: [kept], formatVersion, ...paused } = queueBefore;
    assert.deepEqual([userPaused, formatVersion], [true, 1]);
    assert.deepEqual(afterQueue, { ...paused, heldBy: "person" });
    assert.deepEqual([{ ...first, message: undefined }, notice], [{ ...kept, message: undefined }, {
      id: notice.id,
      text: "[Not delivered] Your message to that chat on another computer wasn't delivered. It couldn't get there in two days of trying.",
      from: "Your other computers", at: notice.at,
    }]);
    assert.ok(message.text.startsWith(notice.text), message.text);
    assert.deepEqual(readJSON(sessionFile), {
      ...sessionBefore, time: { ...sessionBefore.time, idle: sessionBefore.time.activity },
      outcome: "interrupted",
    });
    const link = readJSON(path.join(home, "run/link.json"));
    assert.equal(link.key, original.key);
    assert.deepEqual(link.computerHistory, original.computerHistory);
    assert.deepEqual(link.memberRemovals, original.memberRemovals);
    for (const key of ["releasedSetup", "releasedWork", "releasedDatabaseWork", "releasedScopedWork"]) {
      assert.deepEqual(link[key], original[key], key);
    }
    assert.deepEqual(savedItems(workQueue, "usr_you"), queueItems);
    assert.deepEqual(wakesOf(home, "ses_golden").wakes.map(({ name, note, summary }) => [name, note, summary]), [wake]);
    assert.deepEqual(chosen(home, "pins"), pins);
    for (const { family, result, entries } of families) {
      if (!result.startsWith("Preserved")) continue;
      for (const { file, bytes } of entries) assert.deepEqual(readFileSync(path.join(root, file)), bytes, family + " · " + file);
    }
    durable.forEach((file, i) => {
      if (file !== "box/projects.json") return assert.deepEqual(readFileSync(path.join(home, file)), bytes[i], file);
      // (Each project gets an ID as Kuvo starts, and has its other folders written, none here. The rest stays.)
      const before = JSON.parse(bytes[i]);
      before.projects = before.projects.map((project, at) => ({ folders: [], ...project, id: projects[at].id }));
      assert.deepEqual(readJSON(path.join(home, file)), before, file);
    });
    const transcript = new DatabaseSync(path.join(home, "agents/sessions/ses_golden/messages-v1.sqlite"), { readOnly: true });
    const insights = new DatabaseSync(path.join(home, "agents/usage/insights.sqlite"), { readOnly: true });
    const keptList = new DatabaseSync(path.join(vaultLists, listName), { readOnly: true });
    const keptRecords = new DatabaseSync(vaultRecords, { readOnly: true });
    try {
      assert.equal(keptList.prepare("PRAGMA user_version").get().user_version, 1);
      assert.equal(keptRecords.prepare("PRAGMA user_version").get().user_version, 1);
      const messages = transcript.prepare("SELECT body FROM message ORDER BY position").all().map(row => JSON.parse(row.body));
      assert.equal(messages.length, 2);
      assert.deepEqual(messages[0], originalMessage);
      assert.deepEqual([messages[0].id, messages[0].text], ["msg_golden", "Keep this conversation."]);
      assert.deepEqual(
        { type: messages[1].type, outcome: messages[1].outcome, reason: messages[1].reason, time: messages[1].time },
        { type: "idle", outcome: "interrupted", reason: "restart", time: { created: sessionBefore.time.activity } },
      );
      assert.notEqual(messages[1].id, messages[0].id);
      assert.equal(insights.prepare("PRAGMA user_version").get().user_version, 1);
      assert.equal(JSON.parse(insights.prepare("SELECT body FROM state WHERE key = 'fixture'").get().body).fixture, "golden");
    } finally {
      transcript.close();
      insights.close();
      keptList.close();
      keptRecords.close();
    }
  } finally {
    await proc?.stop();
    await relay.close();
    rmSync(root, { recursive: true, force: true });
  }
});

test("the setup survives a trial and a change on 0.7.2, and ignores its writes after confirmation", { timeout: 90000 }, async t => {
  const { computer, relay } = await bench(t);
  const lab = await computer("Lab");
  const file = path.join(lab.home, "run/link.json"), trial = path.join(lab.home, "run/test-storage-trial");
  rmSync(file);
  await withTag("v0.7.2", async ({ script }) => {
    const change = (name, phone = 7) => taggedCommand(script, lab.home, lab.env, ["setup"], JSON.stringify({
      name, relay: relay.url, phones: [{ key: fixed(phone).toString("base64url"), name: "Phone" }],
    }));
    async function open() {
      const run = lab.start(), ask = lab.connect(await run.ready());
      try { return (await ask("GET", "kuvo/setup")).json.setup; }
      finally { await run.stop(); }
    }
    change("First");
    const initial = readJSON(file);
    write(trial, "earlier");
    const id = await open();
    const full = readJSON(file);
    assert.equal(full.formatVersion, 1);
    assert.equal(full.key, initial.key);
    assert.ok(full.leadership["1"].d && full.shared.membershipAndAccess);
    rmSync(trial);
    change("While back");
    assert.equal(readJSON(file).name, "While back");
    assert.equal(await open(), id);
    const before = readSetup(file), small = readFileSync(file);
    assert.equal(before.name, "While back");
    assert.equal(JSON.parse(small).formatVersion, 2);
    change("Written after confirmation", 8);
    assert.ok(readJSON(file).phones.some(p => p.key === fixed(8).toString("base64url")));
    assert.equal(readJSON(file).name, "Written after confirmation");
    assert.equal(await open(), id);
    assert.deepEqual(readFileSync(file), small);
    assert.deepEqual(readSetup(file).phones, before.phones);
    assert.deepEqual(readSetup(file).shared.membershipAndAccess, before.shared.membershipAndAccess);
    assert.deepEqual(readSetup(file).setup, before.setup);
  });
});
