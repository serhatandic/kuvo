// Three real residents, setup-wide integration metadata and machine-local legacy entries.
// The relay and engine are stand-ins; no provider credentials or external services.
import assert from "node:assert/strict";
import test from "node:test";
import path from "node:path";
import { boxBinary, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

test("an integration reaches every computer, away computers are offered again, and old URLs are spotted", {
  skip: boxBinary().typescript, timeout: 150000,
}, async t => {
  const { computer, leases } = await bench(t, { presenceEvents: true });
  const a = await computer("Studio"), b = await computer("Desk"), c = await computer("Lab");
  const app = { "x-kuvo-from": "app" };
  // The fixture homes must have settings owned by the resident, just as real installed boxes do.
  write(path.join(a.home, "box/opencode.json"), "{}");
  const primary = a.connect(await a.start().ready());
  const setup = (await primary("GET", "kuvo/setup")).json;
  const join = async box => {
    const invite = await primary("POST", "kuvo/computers/add/code", {}, app);
    assert.equal(invite.status, 201, invite.text);
    await until(() => leases.leaseFor(setup.setup), "Main never got a lease.");
    const joined = await box.join(invite.json.code);
    assert.equal(joined.code, 0, joined.log);
    const proc = box.start();
    return { proc, call: box.connect(await proc.ready()) };
  };
  write(path.join(b.home, "box/opencode.json"), JSON.stringify({ mcp: { servers: {
    "Old-Docs": { type: "remote", url: "https://docs.example.test/mcp", disabled: true },
  } } }));
  write(path.join(c.home, "box/opencode.json"), JSON.stringify({ mcp: { servers: {
    "Old-Other": { type: "remote", url: "https://another.example.test/mcp", disabled: true },
  } } }));
  const desk = await join(b), lab = await join(c);
  const base = "kuvo/marketplace/apps";
  const row = name => answer => answer.json?.computers?.find(c => c.name === name);
  await until(async () => {
    const r = await primary("GET", "kuvo/marketplace", undefined, app);
    return r.json?.computers?.length === 3 && r.json.computers.every(c => c.available);
  }, "Computers did not hear of each other.");
  const checked = await primary("POST", base + "/custom", { input: "https://docs.example.test/mcp", check: true }, app);
  assert.equal(checked.status, 200, checked.text);
  assert.equal(checked.json.duplicates?.length, 1, checked.text);
  assert.equal(checked.json.duplicates[0].title, "Old-Docs");
  assert.equal(checked.json.duplicates[0].computerName, "Desk");
  const duplicate = await primary("POST", base + "/custom", { title:"Docs", url:"https://docs.example.test/mcp", auth:"oauth" }, app);
  assert.equal(duplicate.status, 409, duplicate.text);
  const kept = await primary("POST", base + "/custom", {
    title:"Docs", url:"https://docs.example.test/mcp", auth:"oauth", duplicateAction:"use-existing", existing:checked.json.duplicates[0].id,
  }, app);
  assert.equal(kept.json.id, checked.json.duplicates[0].id);
  const added = await primary("POST", base + "/custom", {
    title:"Docs", url:"https://docs.example.test/mcp", auth:"oauth", duplicateAction:"replace", duplicates:checked.json.duplicates,
  }, app);
  assert.equal(added.status, 200, added.text);
  assert.deepEqual(added.json.problems, []);
  const connections = base + "/docs/connections";
  const result = await until(async () => {
    const r = await primary("GET", connections, undefined, app);
    return r.status === 200 && r.json.computers.every(c => c.state === "not-signed-in") && r;
  }, "The addition did not reach all three computers.", 30000);
  assert.equal(result.json.computers.length, 3);
  assert.equal(result.json.offered.length, 3);
  await lab.proc.stop();
  await until(async () => row("Lab")(await primary("GET", connections, undefined, app))?.state === "away", "Lab stayed available.", 90000);
  const away = await primary("GET", connections, undefined, app);
  assert.ok(!away.json.offered.includes(row("Lab")(away).key));
  const addedAway = await primary("POST", base + "/custom", {
    title:"Other", url:"https://another.example.test/mcp", auth:"open",
  }, app);
  assert.equal(addedAway.status, 200, addedAway.text);
  assert.ok(addedAway.json.uncheckedComputers.some(c => c.name === "Lab"));
  const back = c.start();
  await back.ready();
  await until(async () => {
    const r = await primary("GET", connections, undefined, app);
    return r.json?.offered?.includes(row("Lab")(r)?.key);
  }, "Lab wasn't offered again.", 30000);
  const returningDuplicate = await until(async () => {
    const r = await primary("GET", base + "/other/duplicates", undefined, app);
    return r.json?.duplicates?.find(d => d.title === "Old-Other") && r;
  }, "Returning Lab's old integration wasn't offered.", 30000);
  const replaced = await primary("POST", base + "/other/add", {
    duplicateAction:"replace", duplicates:returningDuplicate.json.duplicates,
  }, app);
  assert.equal(replaced.status, 200, replaced.text);
  assert.deepEqual(replaced.json.problems, []);
  const deskApps = await desk.call("GET", "kuvo/marketplace", undefined, app);
  assert.ok(!deskApps.json.areas[0].items.some(a => a.title === "Old-Docs"));
});
