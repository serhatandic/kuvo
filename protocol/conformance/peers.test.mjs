// Restart with a kept peer session and no connection to its owner.
import assert from "node:assert/strict";
import { test } from "node:test";
import os from "node:os";
import path from "node:path";
import { queueReady, readJSON, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedAwaySession, seedPeerSetup } from "./peer-fixture.mjs";

test("an away computer's last session keeps its owner and offers no actions", { timeout: 20000 }, async t => {
  const { computer, relay } = await bench(t);
  const near = await computer("Studio");
  const { peer, seen } = seedAwaySession(near.home, relay.url);
  const request = near.connect(await near.start().ready());
  const found = await request("GET", "kuvo/sessions/ses_far/location");
  assert.equal(found.status, 200, found.text);
  assert.deepEqual(found.json, { on: { ...peer, away: true, lastSeen: seen, actions: [] } });
  const waiting = await queueReady(request, "kuvo/setup/waiting/counts", "The waiting counts aren’t ready yet.");
  assert.equal(waiting.json.dock, 0);
  assert.deepEqual(waiting.json.pendingComputers, []);
});

test("two enrolled computers find each other through the relay", { timeout: 30000 }, async t => {
  const { computer, relay } = await bench(t);
  const studio = await computer("Studio");
  const lab = await computer("Lab");
  const { main, member } = seedPeerSetup(studio.home, relay.url);
  seedPeerSetup(lab.home, relay.url, 2);
  const [near, far] = await Promise.all([studio.start().ready(), lab.start().ready()]);
  await Promise.all([
    [studio.connect(near), main, member],
    [lab.connect(far), member, main],
  ].map(async ([request, own, peer]) => {
    const computers = await until(async () => {
      const answer = await request("GET", "kuvo/computers");
      assert.equal(answer.status, 200, answer.text);
      return answer.json.computers.find(row => row.key === peer.key)?.reach === "connected" && answer.json.computers;
    }, `${own.name} did not hear from ${peer.name}`, 20000);
    // Both the local row and its published copy must carry a usable SSH destination.
    const name = os.hostname();
    if (/^[A-Za-z0-9][A-Za-z0-9.-]{0,99}$/.test(name) && name !== "localhost" && !computers[0].wsl) {
      for (const row of computers) assert.ok(row.ssh?.includes(name), JSON.stringify(row));
    }
    assert.deepEqual(computers.map(({ name, key, reach, address, working }) => ({ name, key, reach, address, working })), [
      { name: own.name, key: own.key, reach: "connected", address: own.address, working: 0 },
      { name: peer.name, key: peer.key, reach: "connected", address: peer.address, working: 0 },
    ]);
    // (How each is reached isn't said: every app request goes through the relay, #5067.)
    assert.ok(computers.every(row => !("via" in row)));
  }));
});

test("Computers remembers SSH destinations and WSL distro", { timeout: 30000 }, async t => {
  const { computer, relay } = await bench(t);
  const studio = await computer("Studio");
  const { member, spare, save } = seedPeerSetup(studio.home, relay.url, 1, 3, undefined, {}, membership => {
    membership.boxes[1].id = "old-lab";
    membership.boxes[2].id = "spare";
  });
  save("machines.json", [{ destination: "lab-alias", wslDistro: "Ubuntu-24.04" }]);
  save("phone-link.json", { machines: { "lab-alias": { key: member.key, address: member.address } } });
  const heard = Date.now();
  save("run/peer-agents.json", {
    [member.key]: { at: heard, heard, list: [], computer: { addresses: ["172.25.1.2"], wsl: { version: 2, distro: "Ubuntu", host: "lab-win" } } },
    [spare.key]: { at: heard, heard, list: [], computer: { addresses: ["100.64.1.2", "spare.local", "192.168.1.2"] } },
  });
  const ask = studio.connect(await studio.start().ready());
  const listed = await ask("GET", "kuvo/computers");
  assert.equal(listed.status, 200, listed.text);
  const { id, ssh, sshDistro, wsl } = listed.json.computers.find(row => row.key === member.key);
  assert.deepEqual({ ssh, sshDistro, wsl }, {
    ssh: ["lab-alias", "lab-win"], sshDistro: "Ubuntu-24.04",
    wsl: { version: 2, distro: "Ubuntu", host: "lab-win" },
  });
  const other = listed.json.computers.find(row => row.key === spare.key);
  assert.equal(id, "lab-alias");
  assert.equal(other.id, "spare");
  assert.deepEqual(other.ssh, ["100.64.1.2", "spare.local", "192.168.1.2"]);
  assert.equal(other.sshDistro, undefined);
});

test("Computers keeps a legacy SSH-managed member's id", { timeout: 30000 }, async t => {
  const { computer, relay } = await bench(t);
  const near = await computer("Studio");
  const { main, member, spare, save } = seedPeerSetup(near.home, relay.url, 1, 3);
  const { key, secret, name } = readJSON(path.join(near.home, "run/link.json"));
  // A computer still enrolled by a released Mac, which named its machines by SSH id.
  save("run/link.json", {
    formatVersion: 1, key, secret, name, phones: [], relay: relay.url, mac: spare.key,
    legacy: { [spare.key]: { at: Date.now(), peers: [main, { ...member, id: "lab-alias" }], moved: [] } },
  });
  const ask = near.connect(await near.start().ready());
  const listed = await ask("GET", "kuvo/computers");
  assert.equal(listed.status, 200, listed.text);
  assert.equal(listed.json.computers.find(row => row.key === member.key)?.id, "lab-alias");
});
