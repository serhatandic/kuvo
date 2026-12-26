// Computers with the Vault's list beside the setup document (`vaultList`), for the vault-list scenarios.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { bench as anyBench } from "./bench.mjs";
import { relayAddress, until } from "./adapter.mjs";
import { loadWire } from "./paired.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";
import { readSetup } from "./setup-store.mjs";

export const app = { "x-kuvo-from": "app" };
export const VAULT = "kuvo/vault";
export const LONG = 240_000;
/** How long a main leads on what the relay said last: a minute there, here as short as a computer still renews in time. */
export const LEASE = 24_000;
/** As it is there: for what counts messages at rest, which come with every renewal. */
export const MINUTE = 60_000;
export const bench = (t, lease = LEASE) => anyBench(t, { lease });
export const secret = name => `vault-list-fixture-${name}-only-for-this-test`;
export const linkFile = each => path.join(each.computer.home, "run/link.json");
export const shared = each => readSetup(linkFile(each)).shared;
export const values = each => fs.readdirSync(path.join(each.computer.home, "box/vault/values")).filter(name => /^v_[a-z0-9]{10}$/.test(name));

/** Whether an import isn't settled yet. */
export const waiting = each => { try { return fs.readdirSync(path.join(each.computer.home, "box/vault/copy-batches-v1")).length > 0; } catch { return false; } };

/** Every file this computer has, and what its box said, never with a password as it's typed. */
export function noPassword(each) {
  const files = fs.readdirSync(each.computer.home, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile());
  assert.ok(files.length > 10);
  for (const entry of files) {
    let bytes;
    try { bytes = fs.readFileSync(path.join(entry.parentPath, entry.name)); } catch { continue; } // (Gone meanwhile.)
    assert.ok(!bytes.includes("vault-list-fixture"), `a password in ${entry.name}`);
  }
  assert.ok(!each.process.log().includes("vault-list-fixture"), "a password in the log");
}

export async function starts(computer, env) {
  const process = computer.start(undefined, env);
  const ask = computer.connect(await process.ready());
  return { computer, process, ask, key: (await ask("GET", "kuvo/setup")).json.you.key };
}

/** Computers already joined, the first of them the main. */
export async function joined(fixture, count = 2) {
  const computers = [];
  let row;
  for (let n = 1; n <= count; n++) {
    const computer = await fixture.computer(["Studio", "Lab", "Spare", "Attic"][n - 1]);
    const seeded = seedPeerSetup(computer.home, fixture.relay.url, n, count);
    row ??= seeded;
    computers.push(computer);
  }
  const { setup } = readSetup(path.join(computers[0].home, "run/link.json"));
  const { rows } = row;
  fixture.leases.seed({ id: setup.id, primary: row.main.key, sign: row.main.sign }, Object.fromEntries(rows.map(each => [each.key, each.sign])), 1);
  const all = await Promise.all(computers.map(computer => starts(computer)));
  await hear(all);
  return all;
}

export async function hear(all) {
  for (const each of all) for (const other of all) if (each !== other) {
    await until(async () => (await each.ask("GET", "kuvo/computers")).json?.computers?.some(row =>
      row.key === other.key && row.reach === "connected" && row.features?.includes("vault.list")), "they didn't hear each other", 60_000);
  }
}

export async function listed(each) {
  const answer = await each.ask("GET", VAULT, undefined, app, 60_000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.items;
}
export async function paused(each) {
  const { items, state } = (await each.ask("GET", VAULT, undefined, app, 60_000)).json;
  return items.filter(item => state.pausedItems?.[item.id]).map(item => item.name).sort();
}
export const names = async each => (await listed(each)).filter(item => item.availableHere).map(item => item.name).sort();
export const same = async (each, name) => {
  const item = (await listed(each)).find(item => item.name === name);
  const answer = item && await each.ask("POST", `${VAULT}/items/${item.id}/same`, { values: { password: secret(name) } }, app);
  return answer?.json?.same === true;
};
export async function add(each, name) {
  const answer = await each.ask("POST", `${VAULT}/items`, { kind: "login", name, sites: ["example.test"], values: { password: secret(name) } }, app, 60_000);
  assert.equal(answer.status, 200, answer.text);
  return answer.json.item;
}
/** Brings over a password manager's export: whether it was answered, and with what. */
export async function brings(each, all) {
  const file = path.join(each.computer.home, "..", "export.json");
  fs.writeFileSync(file, JSON.stringify({ encrypted: false, items: all.map((name, id) => ({
    id: String(id), type: 1, name, login: { uris: [{ uri: `https://${name.toLowerCase().replaceAll(" ", "-")}.example.test/login` }], username: "sam@example.test", password: secret(name) },
  })) }));
  let read;
  await until(async () => (read = await each.ask("POST", `${VAULT}/import/read`, { path: file }, app, 60_000)).status !== 503, () => read.text, 60_000, 300);
  assert.equal(read.status, 200, read.text);
  return each.ask("POST", `${VAULT}/import/add`, { token: read.json.token, ids: read.json.items.map(item => item.id) }, app, 120_000);
}
export const named = (what, count) => Array.from({ length: count }, (_, n) => `${what} ${String(n).padStart(3, "0")}`);
export async function has(each, wanted, message, wait = 60_000) {
  let now = [];
  await until(async () => {
    // (Its rows may still be on their way: said so.)
    const answer = await each.ask("GET", VAULT, undefined, app, 60_000);
    if (answer.status === 503 && /still getting/.test(answer.json.message)) return false;
    now = await names(each);
    return wanted.every(name => now.includes(name)) && now.length === wanted.length;
  }, () => `${message}: ${now.length} of ${wanted.length}, without ${wanted.filter(name => !now.includes(name)).slice(0, 5)}, with ${now.filter(name => !wanted.includes(name)).slice(0, 5)}`, wait, 500);
}

/** Drops the list's rows on their way from one computer to another, until released. */
export const withoutRows = (fixture, from, to) => without(fixture, from, to, /"kind":"list(Ahead|Rows)"/);

/** The same for any of the Vault's mail that's like this. `lets`: it's only counted. `silent`: what
 *  the computer says of itself waits too. `like` can be changed. */
export async function without(fixture, from, to, like, { lets = false, silent = false } = {}) {
  const wire = await loadWire(from.computer.home, from.computer.env);
  const link = each => readSetup(linkFile(each));
  const address = each => relayAddress(Buffer.from(link(each).secret, "base64url"));
  const key = Buffer.from(link(to).key, "base64url"), sender = wire.publicOf(Buffer.from(link(from).key, "base64url"));
  const dropped = { count: 0, like }, held = [];
  const release = fixture.relay.intercept(address(from), address(to), packet => {
    const frame = wire.readFrame(packet.payload);
    if (frame?.kind !== wire.Frame.mail) return false;
    const { vaultCopies: mail, agents, agentsDelta } = JSON.parse(wire.openOneWay(frame.body, key, sender).payload);
    if (silent && (agents || agentsDelta)) return held.push(packet) > 0;
    if (!mail || !dropped.like?.test(Buffer.from(mail.data, "base64url").toString())) return false;
    dropped.count++;
    return !lets;
  });
  dropped.release = () => { release(); for (const packet of held) fixture.relay.replay(packet); };
  return dropped;
}

/** The role of a computer and the setup's leadership, as it knows them. */
export const standing = async each => {
  const setup = (await each.ask("GET", "kuvo/setup")).json;
  return { role: setup.you.role, epoch: setup.setup?.epoch ?? setup.epoch };
};
export async function takesOver(fixture, each) {
  fixture.leases.advance(400_000);
  await until(async () => (await standing(each)).role === "primary", "it never took over", 120_000, 1000);
}
export const rights = async each => (await each.ask("GET", `${VAULT}/grants`, undefined, app)).json.grants
  .map(({ item, who, how }) => JSON.stringify([item, who, how])).sort();

export const pending = each => { try { return fs.readdirSync(path.join(each.computer.home, "box/vault/copy-intents-v1")); } catch { return []; } };

/** What these sent so far. */
export function counted(fixture, all) {
  const addresses = all.map(each => relayAddress(Buffer.from(readSetup(linkFile(each)).secret, "base64url")));
  return () => addresses.map(address => fixture.relay.carried(address))
    .reduce((sum, each) => ({ messages: sum.messages + each.frames, bytes: sum.bytes + each.bytes }), { messages: 0, bytes: 0 });
}

// What a backup of the whole computer gives back: its folder as it was.
export function backup(each) {
  const at = `${each.computer.home}-backup`;
  fs.cpSync(each.computer.home, at, { recursive: true, preserveTimestamps: true });
  return () => {
    fs.rmSync(each.computer.home, { recursive: true, force: true });
    fs.renameSync(at, each.computer.home);
  };
}
