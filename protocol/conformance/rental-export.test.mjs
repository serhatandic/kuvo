// A real buying computer, a private account answer and loopback storage.
// Test secrets exist only in memory. Assertions never include a manifest.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createCipheriv, createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { test } from "node:test";
import { gunzipSync, zstdCompressSync } from "node:zlib";
import { accountStandIn } from "./account-stand-in.mjs";
import { until } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { tar } from "./installed-app.mjs";

function frame(snapshot, key, part) {
  const iv = randomBytes(12);
  const cipher = createCipheriv("aes-256-gcm", key, iv);
  cipher.setAAD(Buffer.from("snapshot-frame:" + snapshot));
  const head = Buffer.alloc(11);
  head.write("ASCENC1");
  head.writeUInt32LE(part.length + 16, 7);
  return Buffer.concat([head, iv, cipher.update(part), cipher.final(), cipher.getAuthTag()]);
}

function contents(bytes, links = new Map()) {
  const files = new Map();
  for (let at = 0; at + 512 <= bytes.length;) {
    const head = bytes.subarray(at, at + 512);
    if (head.every(byte => !byte)) break;
    const name = head.toString("utf8", 0, 100).replace(/\0.*$/s, "");
    assert.ok(!files.has(name), "overwritten paths appear once");
    const size = parseInt(head.toString("ascii", 124, 136), 8);
    if (head[156] === 50) links.set(name, head.toString("utf8", 157, 257).replace(/\0.*$/s, ""));
    files.set(name, bytes.subarray(at + 512, at + 512 + size));
    at += 512 + Math.ceil(size / 512) * 512;
  }
  return files;
}

const home = "__system__/home/kuvo/";
const imageLinks = {
  ".local/bin/tool": "/home/kuvo/src/file.txt",
  "from-root": "/home/kuvo/base.txt",
  "home": "/home/kuvo",
  "service": "/usr/lib/service",
  "other-home": "/home/kuvo2/elsewhere",
  ".local/escape": "/home/kuvo/../other/private",
};
const long = "dir/" + "a".repeat(128);
const holes = Buffer.from([0, 0, 65, 66, 0, 0, 0, 67, 0, 0, 0]);
// The tar's byte count covers the map and the stored extents, not the logical file.
function member(name, data, type = "0", patch = () => {}) {
  const raw = gunzipSync(tar({ [name]: Buffer.from(data) })).subarray(0, -1024);
  raw.write(type, 156);
  patch(raw);
  raw.fill(32, 148, 156);
  const sum = raw.subarray(0, 512).reduce((a, b) => a + b, 0);
  raw.write(sum.toString(8).padStart(6, "0") + "\0 ", 148);
  return raw;
}
function pax(fields) {
  return member("PaxHeader", fields.map(field => {
    const n = Buffer.byteLength(field) + 2;
    let length = n;
    while (length !== n + String(length).length) length = n + String(length).length;
    return length + " " + field + "\n";
  }).join(""), "x");
}
function sparse(name, lines, data, size = holes.length) {
  const map = Buffer.alloc(512 * Math.ceil(Buffer.byteLength(lines) / 512));
  map.write(lines);
  return Buffer.concat([
    pax(["GNU.sparse.major=1", "GNU.sparse.minor=0", "GNU.sparse.name=" + home + name, "GNU.sparse.realsize=" + size]),
    member("GNUSparseFile.0/placeholder", Buffer.concat([map, Buffer.from(data)])),
  ]);
}
const badMaps = {
  overlap: "2\n2\n2\n3\n1\n", past: "1\n10\n3\n", extra: "1\n0\n2\n", short: "1\n0\n4\n",
  overflow: "1\n18446744073709551615\n3\n", count: "9999999999\n", unsorted: "2\n7\n2\n0\n1\n",
  unfinished: "2\n2\n3\n7\n",
};
const runs = Array.from({length:128}, (_, i) => `${2 * i + 1}\n1\n`);
function sparseMembers(generation) {
  if (generation === 3) return [
    sparse("replaced", "3\n2\n2\n7\n1\n11\n0\n", "ABC"),
    member(home + "earlier", "", "1" + home + "replaced"),
  ];
  if (generation !== 6) return [];
  return [
    sparse("replaced", "1\n1\n1\n", "X", 3),
    sparse("empty", "1\n65536\n0\n", "", 65536),
    sparse("many", runs.length + "\n" + runs.join(""), "X".repeat(runs.length), 256),
    sparse("wrong-size", "1\n0\n3\n", "ABC", 12),
    sparse(long, "2\n2\n2\n7\n1\n", "ABC"),
    pax(["GNU.sparse.size=11", "GNU.sparse.numblocks=2", "GNU.sparse.offset=2", "GNU.sparse.numbytes=2",
      "GNU.sparse.offset=7", "GNU.sparse.numbytes=1"]), member(home + "v00", "ABC"),
    pax(["GNU.sparse.size=11", "GNU.sparse.name=" + home + "v01", "GNU.sparse.numblocks=2",
      "GNU.sparse.map=2,2,7,1"]), member("GNUSparseFile.0/old", "ABC"),
    member(home + "legacy", "ABC", "S", h => {
      h.write("ustar  \0", 257);
      h.write("00000000002\0" + "00000000003\0" + "00000000013\0" + "00000000000\0", 386);
      h.write("00000000013\0", 483);
    }),
    member(home + "legacy-bad", "ABC", "S", h => {
      h.write("ustar  \0", 257);
      h.write("bad size", 483);
    }),
    ...Object.entries(badMaps).map(([name, lines]) => sparse(name, lines, "ABC")),
    pax(["path=" + home + "pax", "size=3"]), member("unused", "END", "0", h => h.write("00000000000\0", 124)),
    member("././@LongLink", home + "gnu\0", "L"),
    // A long-name placeholder may end in the middle of a UTF-8 code point.
    member("unused", "END", "0", h => { h.fill(65, 0, 99); h[99] = 0xc3; }),
  ];
}

test("the buying computer opens sealed snapshots into ordinary files and refuses damaged frames", { timeout: 90000 }, async t => {
  let setupId, manifest, storageBytes, inventory, expire, refreshed;
  let chunksRead = 0, manifests = 0, changeInventory = false;
  const faults = new Set();
  let overlap, waiting, stall;
  const storage = http.createServer((req,res) => {
    assert.ok(!req.headers.authorization);
    if (faults.delete(req.url)) {
      if (req.url === "/inventory") return res.writeHead(503).end();
      // Disconnect after the first frame was already written. Retrying
      // must replace just this chunk, including its partial plaintext.
      const part = storageBytes[Number(req.url.slice(1))];
      res.writeHead(200, { "content-length": part.length });
      return res.write(part.subarray(0,-1), () => res.destroy());
    }
    if (expire && !refreshed && req.url === "/1") { refreshed = true; return res.writeHead(403).end(); }
    if (req.url === "/inventory" && stall) return stall(res);
    if (req.url === "/inventory") return res.end(inventory);
    chunksRead++;
    if (overlap === false && ["/0", "/1"].includes(req.url)) {
      if (!waiting) {
        const timeout = setTimeout(() => { waiting = undefined; res.end(storageBytes[Number(req.url.slice(1))]); }, 1000);
        waiting = () => { clearTimeout(timeout); res.end(storageBytes[Number(req.url.slice(1))]); };
        return;
      }
      overlap = true;
      waiting();
    }
    res.end(storageBytes[Number(req.url.slice(1))]);
  });
  await new Promise(resolve => storage.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => storage.close(resolve)));
  const service = await accountStandIn(t, {
    view: () => ({ setupId, paid: false, revoke: false }),
    manifest: () => {
      manifests++;
      if (changeInventory && refreshed) return { ...manifest, inventory: { ...manifest.inventory, objectId: "b".repeat(64) } };
      return manifest;
    },
  });
  const { computer, leases } = await bench(t);
  const owner = await computer("Owner", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url }));
  const ask = owner.connect(await owner.start().ready());
  setupId = (await ask("GET", "kuvo/setup")).json.setup;
  const app = { "x-kuvo-from": "mac" };
  const start = await ask("POST", "kuvo/account/signin/start", { email: "export@example.invalid" }, app);
  assert.equal((await ask("POST", "kuvo/account/signin/verify", { challengeId: start.json.challengeId, code: "ABCD1234" }, app)).status, 200);
  const route = "kuvo/account/rentals/sbx_export/export";
  let large;
  const seed = (damage = "", sealed = true) => {
    const item = (i, size) => ({ kind: "file", mode: 384, size, uid: 1000, gid: 1000, mtime: 1, snapshotId: "snapshot-" + i });
    const files = {
      ".ascii/host-token": item(0,15),
      "__system__/etc/other": item(0,16),
      "__system__/home/kuvo/src/file.txt": item(damage === "source" ? 9 : 6, 10),
      "__system__/home/kuvo/base.txt": item(0, 7),
      "__system__/home/kuvo/current": damage === "kind" ? item(6, 7) : { ...item(6, 0), kind: "symlink" },
      "__system__/home/kuvo/new": { ...item(6, undefined), kind: "directory" },
    };
    if (large) files["__system__/home/kuvo/large.bin"] = item(2, large.length);
    if (damage === "wrong-link") files["__system__/home/kuvo/current"] = { ...item(6, 3), kind: "hardlink", target: "__system__/home/kuvo/b" };
    if (damage === "orphan") files["__system__/home/kuvo/current"] = item(6, 7);
    if (damage === "missing") files["__system__/home/kuvo/missing"] = item(1, 4);
    if (damage === "links") {
      for (const [name, target] of Object.entries(imageLinks)) {
        files[home + name] = { ...item(6, target.length), kind: "symlink", target };
      }
      files[home + "pipe"] = { ...item(6, 0), kind: "fifo" };
    }
    if (damage === "sparse") {
      files[home + "earlier"] = item(3, holes.length);
      for (const name of [long, "v00", "v01", "legacy", ...Object.keys(badMaps)]) files[home + name] = item(6, holes.length);
      for (const name of ["replaced", "gnu", "pax"]) files[home + name] = item(6, 3);
      files[home + "empty"] = item(6, 65536);
      files[home + "many"] = item(6, 256);
      files[home + "wrong-size"] = item(6, 11);
      files[home + "legacy-bad"] = item(6, 11);
    }
    if (damage === "odd") {
      files["__system__/home/kuvo/pipe"] = { ...item(6, 0), kind: "fifo" };
      files["__system__/home/kuvo/kept"] = item(3, 7);
      files["__system__/home/kuvo/earlier"] = item(3, 10);
      files["__system__/home/kuvo/outside"] = { ...item(6, 0), kind: "symlink" };
      files["__system__/home/kuvo/bad-size"] = item(6, 1);
    }
    inventory = zstdCompressSync(Buffer.from(JSON.stringify({files,
      generation: damage === "old-list" ? 5 : 6, snapshotId: damage === "wrong-id" ? "snapshot-4" : "snapshot-6"})));
    if (damage === "inventory") inventory = inventory.subarray(0,-1);
    const keys = Array.from({ length: 7 }, () => randomBytes(32));
    storageBytes = [];
    const entries = keys.map((key, i) => {
      const snapshotId = "snapshot-" + i;
      const files = {
        "__system__/home/kuvo/src/file.txt": Buffer.from("revision " + i),
        "__system__/etc/other": Buffer.from("outside the home"),
        ".ascii/host-token": Buffer.from("not a user file"),
      };
      if (!i) files["__system__/home/kuvo/base.txt"] = Buffer.from("keep me");
      if (i === 2 && large) files["__system__/home/kuvo/large.bin"] = large;
      if (i === 3) files["__system__/home/kuvo/gone.txt"] = Buffer.from("deleted");
      if (i === 4) files["__system__/home/kuvo/old/file.txt"] = Buffer.from("renamed");
      if (i === 6) {
        files["__system__/home/kuvo/current"] = Buffer.alloc(0);
        files["__system__/home/kuvo/new"] = Buffer.alloc(0);
      }
      let archive = gunzipSync(tar(files));
      if (i === 6) {
        // Set the file mode, symlink and newly created empty directory.
        const file = archive.subarray(0, 512), link = archive.subarray(-2048, -1536), dir = archive.subarray(-1536, -1024);
        file.write("0000600\0", 100);
        link.write(damage === "wrong-link" ? "1__system__/home/kuvo/c" : damage === "orphan" ? "1__system__/home/kuvo/gone.txt" : "2src/file.txt", 156);
        dir.write("5", 156);
        for (const header of [file, link, dir]) {
          header.fill(32, 148, 156);
          header.write([...header].reduce((a,b) => a+b, 0).toString(8).padStart(6,"0") + "\0 ", 148);
        }
      }
      const add = (name, value, link) => {
        const more = gunzipSync(tar({ ["__system__/home/kuvo/" + name]: Buffer.from(value) }));
        if (link) {
          more.write(link,156);
          more.fill(32,148,156);
          more.write([...more.subarray(0,512)].reduce((a,b)=>a+b,0).toString(8).padStart(6,"0")+"\0 ",148);
        }
        archive = Buffer.concat([archive.subarray(0,-1024),more]);
      };
      if (damage === "wrong-link" && i === 6) {
        add("b", "one");
        add("c", "two");
      }
      if (damage === "duplicate" && i === 6) add("src/file.txt","revision X");
      if (damage === "links" && i === 6) {
        for (const [name, target] of Object.entries(imageLinks)) add(name, "", "2" + target);
        add("pipe", "", "6");
      }
      if (damage === "duplicate-sparse" && i === 6) {
        archive = Buffer.concat([archive.subarray(0,-1024), sparse("src/file.txt", badMaps.overlap, "ABC", 10), Buffer.alloc(1024)]);
      }
      if (damage === "odd" && i === 3) {
        add("kept","","1__system__/home/kuvo/gone.txt");
        add("earlier","","1__system__/home/kuvo/src/file.txt");
      }
      if (damage === "odd" && i === 6) {
        add("pipe","","6");
        add("outside","","2../../etc/passwd");
        add("bad-size","content");
      }
      if (damage === "sparse") archive = Buffer.concat([archive.subarray(0,-1024), ...sparseMembers(i), Buffer.alloc(1024)]);
      if (damage === "cut-tar" && i === 5) archive = archive.subarray(0,-1024);
      const layer = zstdCompressSync(archive);
      const half = i === 2 && large ? layer.length - 64 : Math.floor(layer.length / 2);
      const chunks = [layer.subarray(0, half), layer.subarray(half)].map((part, j) => {
        let bytes = sealed ? Buffer.concat([
          frame(snapshotId, key, part.subarray(0, 10)), frame(snapshotId, key, part.subarray(10)),
        ]) : part;
        if (i === 6 && j === 1) {
          // Recompute the digest, so a digest check alone would accept the damage.
          if (damage === "tag") bytes[bytes.length - 1] ^= 1;
          if (damage === "short") bytes = bytes.subarray(0, -1);
          if (damage === "swap") bytes = frame("snapshot-0", key, part);
          if (damage === "key") bytes = frame(snapshotId, keys[0], part);
          if (damage === "length") bytes.writeUInt32LE(0xffffffff, 7);
          if (damage === "magic") bytes[0] ^= 1;
        }
        const offset = storageBytes.push(bytes) - 1;
        return { size: bytes.length, sha256: createHash("sha256").update(bytes).digest("hex"),
          url: "http://127.0.0.1:" + storage.address().port + "/" + offset };
      });
      return { sourceId: snapshotId, name: "generation-" + String(i).padStart(6,"0") + ".tar.zst", chunks,
        size: chunks.reduce((total,c) => total + c.size, 0),
        seal: sealed ? { snapshotId, key: key.toString("base64") } : undefined };
    });
    manifest = { format: "chunks-v2", layout: "tar-zstd", entries, expiresInSeconds: 3600,
      inventory: { snapshotId: "snapshot-6", objectId: "a".repeat(64), url: "http://127.0.0.1:" + storage.address().port + "/inventory" } };
  };
  seed();
  const full = await ask("GET", route + "/file", undefined, {...app, "x-kuvo-export-space":"100"});
  assert.equal(full.status, 503);
  assert.equal(chunksRead, 0, "space is checked against the final home before downloading chunks");
  for (const sealed of [true, false]) {
    seed("", sealed);
    expire = sealed;
    const reply = await ask("GET", route + "/file", undefined, app);
    assert.equal(reply.status, 200);
    if (sealed) assert.ok(refreshed);
    const files = contents(reply.bytes);
    assert.equal(files.get("base.txt")?.toString(), "keep me");
    assert.equal(files.get("src/file.txt")?.toString(), "revision 6");
    assert.equal(files.size, 4);
    assert.ok(files.has("new"));
    const read = spawnSync("tar", ["-xOf", "-", "src/file.txt"], { input: reply.bytes });
    assert.equal(read.status, 0);
    assert.equal(read.stdout.toString(), "revision 6");
    assert.equal(parseInt(reply.bytes.toString("ascii", 1024+100, 1024+108),8), 0o600);
    assert.equal(reply.bytes.toString("ascii", 2048+156, 2048+169), "2src/file.txt");
    assert.equal((await ask("POST", route + "/saved", { bytes: reply.bytes.length }, app)).json.state, "saved");
  }
  assert.equal(manifests, 4, "one refresh after a forbidden link");
  seed();
  expire = true;
  refreshed = false;
  changeInventory = true;
  assert.equal((await ask("GET", route + "/file", undefined, app)).status, 503, "a refresh cannot silently replace the inventory");
  changeInventory = false;
  expire = false;
  for (const part of ["/inventory", "/5"]) {
    seed();
    faults.add(part);
    const reply = await ask("GET", route + "/file", undefined, app);
    assert.equal(reply.status, 200, part);
    assert.ok(!faults.size);
    assert.equal(contents(reply.bytes).get("src/file.txt")?.toString(), "revision 6");
    assert.equal((await ask("POST", route + "/saved", { bytes: reply.bytes.length }, app)).json.state, "saved");
  }
  await t.test("a second computer exports sealed files independently and can cancel and retry", async () => {
    const laptop = await computer("Laptop", undefined, () => ({ KUVO_TEST_ACCOUNT_URL: service.url }));
    const invite = await ask("POST", "kuvo/computers/add/code", {}, app);
    await until(() => leases.leaseFor(setupId), "main lease");
    assert.equal((await laptop.join(invite.json.code)).code, 0);
    const remote = laptop.connect(await laptop.start().ready());
    for (const client of [ask, remote]) await until(async () => (await client("GET", "kuvo/computers")).json.computers
      .some(row => !row.here && row.reach === "connected" && row.features?.includes("account.plans")), "paired");
    seed();
    const noSpace = await remote("GET", route + "/file", undefined, {...app, "x-kuvo-export-space":"100"});
    assert.equal(noSpace.status, 503);
    assert.match(noSpace.json.message, /space/);
    let pending;
    stall = res => { pending = res; };
    const stopped = remote("GET", route + "/file", undefined, app);
    await until(() => !!pending, "the requester reached storage");
    stall = undefined;
    assert.equal((await remote("DELETE", route, undefined, app)).status, 204);
    pending.end(inventory);
    assert.notEqual((await stopped).status, 200);
    await Promise.all([ask, remote].map(async client => {
      const reply = await client("GET", route + "/file", undefined, app);
      assert.equal(reply.status, 200);
      assert.equal(contents(reply.bytes).get("base.txt")?.toString(), "keep me");
      assert.equal((await client("POST", route + "/saved", {bytes:reply.bytes.length}, app)).json.state, "saved");
    }));
    expire = true;
    refreshed = false;
    const renewed = await remote("GET", route + "/file", undefined, app);
    assert.equal(renewed.status, 200);
    assert.ok(refreshed);
    assert.equal(contents(renewed.bytes).get("src/file.txt")?.toString(), "revision 6");
    assert.equal((await remote("POST", route + "/saved", {bytes:renewed.bytes.length}, app)).json.state, "saved");
    expire = false;
    const before = manifests;
    // Even a computer that previously exported cannot request a manifest as a guest.
    const marker = path.join(laptop.home, "run", "rental-broker.json");
    fs.writeFileSync(marker, "{}", {flag:"wx"});
    try {
      assert.equal((await remote("GET", route + "/file", undefined, app)).status, 503);
      assert.equal(manifests, before);
    } finally {
      fs.unlinkSync(marker);
    }
    const key = (await remote("GET", "kuvo/setup")).json.you.key;
    assert.equal((await ask("DELETE", "kuvo/computers/" + key, {wipe:false}, app)).status, 200);
    await until(async () => !(await ask("GET","kuvo/computers")).json.computers.some(row => row.key === key), "removed");
    // Removal can close the listener, or the former peer can still be
    // waiting for an answer that will never come. Allow the 35 s mail deadline.
    const denied = await remote("GET", route + "/file", undefined, app, 40000).catch(error => {
      if (!["ECONNRESET","ECONNREFUSED"].includes(error.code)) throw error;
    });
    if (denied) assert.ok(denied.status >= 400);
    assert.equal(manifests, before);
  });
  // Above the provider's largest observed frame, with incompressible data.
  large = randomBytes(17 * 1024 * 1024);
  seed();
  const big = await ask("GET", route + "/file", undefined, app, 60000);
  assert.equal(big.status, 200);
  assert.ok(contents(big.bytes).get("large.bin")?.equals(large));
  assert.equal((await ask("POST", route + "/saved", { bytes: big.bytes.length }, app)).json.state, "saved");
  large = undefined;
  await t.test("overlapping chunk requests preserve byte order", async () => {
    seed();
    overlap = false;
    const reply = await ask("GET", route + "/file", undefined, app);
    assert.equal(reply.status, 200);
    assert.equal((await ask("POST", route + "/saved", {bytes:reply.bytes.length}, app)).json.state, "saved");
    assert.equal(overlap, true);
  });
  await t.test("sparse files, changed versions, long names and same-layer hard links", async () => {
    seed("sparse");
    const before = chunksRead;
    assert.equal((await ask("GET", route + "/file", undefined, {...app, "x-kuvo-export-space":"60000"})).status, 503);
    assert.equal(chunksRead, before);
    const reply = await ask("GET", route + "/file", undefined, app);
    assert.equal(reply.status, 200);
    const saved = await ask("POST", route + "/saved", {bytes:reply.bytes.length}, app);
    const files = contents(reply.bytes);
    for (const name of ["earlier", "v00", "v01"]) assert.deepEqual(files.get(name), holes, name);
    assert.deepEqual(spawnSync("tar", ["-xOf", "-", long], {input:reply.bytes}).stdout, holes);
    assert.deepEqual(files.get("legacy"), Buffer.from([0,0,65,66,67,0,0,0,0,0,0]));
    assert.deepEqual(files.get("replaced"), Buffer.from([0,88,0]));
    assert.ok(files.get("empty")?.equals(Buffer.alloc(65536)));
    assert.deepEqual(files.get("many"), Buffer.from("\0X".repeat(runs.length)));
    for (const name of ["gnu", "pax"]) assert.equal(files.get(name)?.toString(), "END");
    const report = files.get("Kuvo skipped files.txt").toString();
    const skipped = [...Object.keys(badMaps), "wrong-size", "legacy-bad"];
    for (const name of skipped) {
      assert.ok(!files.has(name));
      assert.ok(report.includes(JSON.stringify(name)));
    }
    assert.ok(saved.json.words.includes(skipped.length + " files skipped"));
  });
  for (const damage of ["duplicate","duplicate-sparse","old-list","wrong-id","cut-tar"]) await t.test(damage, async () => {
    seed(damage);
    const reply = await ask("GET", route + "/file", undefined, app);
    assert.equal(reply.status,503);
  });
  await t.test("image links stay in the exported home and outside links and pipes get a note without a warning", async () => {
    seed("links");
    const reply = await ask("GET", route + "/file", undefined, app);
    assert.equal(reply.status, 200);
    const saved = await ask("POST", route + "/saved", {bytes:reply.bytes.length}, app);
    const links = new Map();
    const files = contents(reply.bytes, links);
    assert.equal(links.get(".local/bin/tool"), "../../src/file.txt");
    assert.equal(links.get("from-root"), "base.txt");
    assert.equal(links.get("home"), ".");
    assert.equal(links.get("current"), "src/file.txt");
    assert.equal(links.size, 4);
    const report = files.get("Kuvo skipped files.txt").toString().trimEnd().split("\n");
    const leftOut = [".local/escape", "other-home", "pipe", "service"];
    assert.deepEqual(report.slice(1).map(line => JSON.parse(line)), leftOut);
    for (const name of leftOut) assert.ok(!files.has(name));
    assert.equal(saved.json.state, "saved");
    assert.match(saved.json.words, /^✓ Saved/);
    assert.equal(saved.json.short, "Exported");
    assert.doesNotMatch(saved.json.words, /skipped/);
  });
  for (const damage of ["odd","kind","orphan","wrong-link","missing"]) await t.test(damage, async () => {
    seed(damage);
    const reply = await ask("GET", route + "/file", undefined, app);
    assert.equal(reply.status,200);
    const files = contents(reply.bytes);
    assert.equal(files.get("src/file.txt")?.toString(),"revision 6");
    const report = files.get("Kuvo skipped files.txt")?.toString();
    if (damage === "odd") {
      assert.equal(files.get("kept")?.toString(),"deleted");
      assert.equal(files.get("earlier")?.toString(),"revision 3");
      assert.ok(!files.has("gone.txt"));
      for (const name of ["pipe","outside","bad-size"]) {
        assert.ok(!files.has(name));
        assert.ok(report?.includes(name));
      }
    } else if (damage === "missing") {
      assert.ok(report?.includes("missing"));
      assert.ok(!files.has("missing"));
    } else {
      assert.ok(!files.has("current"));
      assert.ok(report?.includes("current"));
    }
    const saved = await ask("POST", route + "/saved", {bytes:reply.bytes.length},app);
    assert.match(saved.json.words,/1 file skipped/);
    assert.doesNotMatch(saved.json.words,/verified/);
  });
  for (const damage of ["short", "length", "tag", "swap", "key", "magic", "source", "inventory"]) {
    seed(damage);
    assert.equal((await ask("POST", route, {}, app)).status, 503, damage);
    assert.deepEqual(fs.readdirSync(path.join(owner.home,"exports")), []);
    const broken = await ask("GET", route + "/file", undefined, app).catch(() => null);
    assert.ok(!broken || broken.status !== 200, damage);
    assert.notEqual((await ask("POST", route + "/saved", { bytes: 0 }, app)).json?.state, "saved");
  }
});
