// Library and Artifacts conformance:
// The box answers the routes, bytes, diffs, streams, and format refusals.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";
import { boxBinary, boxCommand, isolatedEnv, openLine, request, scratch, until } from "./adapter.mjs";
import { seedArtifacts, seedNewerArtifacts } from "./artifacts-db.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

const sha256 = data => createHash("sha256").update(data).digest("hex");
const artId = filePath => "art_" + sha256(filePath).slice(0, 24);
const libId = filePath => "lib_" + sha256(filePath).slice(0, 24);

test("an unused artifact store and empty background inventory do not write files", { timeout: 30000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Unused artifacts");
  const ask = box.connect(await box.start().ready());
  const artifactRoot = path.join(box.home, "artifacts");
  assert.equal(existsSync(artifactRoot), false);
  assert.equal(existsSync(path.join(box.home, "run/work/background.json")), false);
  const library = await ask("GET", "kuvo/library");
  assert.equal(library.status, 200, library.text);
  assert.equal(existsSync(artifactRoot), false, "a Library with no artifacts needs no artifact record");
  const artifacts = await ask("GET", "kuvo/artifacts/storage");
  assert.equal(artifacts.status, 200, artifacts.text);
  assert.ok(existsSync(path.join(artifactRoot, "key")));
});

function seedLibrary(home, items) {
  mkdirSync(path.join(home, "library"), { recursive: true });
  const lines = items.map(i => JSON.stringify({ ...i, formatVersion: 1 })).join("\n") + "\n";
  writeFileSync(path.join(home, "library", "log.jsonl"), lines);
  writeFileSync(path.join(home, "library", "backfill.json"), JSON.stringify({ done: 1 }));
}

test("a followed solo Library notices an outside file disappear", { timeout: 40000 }, async t => {
  const { computer } = await bench(t);
  const box = await computer("Followed solo Library");
  const file = path.join(realpathSync(box.home), "outside.pdf");
  writeFileSync(file, "%PDF-1.4 outside");
  seedLibrary(box.home, [{ id: libId(file), path: file, name: "outside.pdf", kind: "document", type: "application/pdf",
    how: "shown", session: "ses_outside", at: "2026-10-26T10:05:00.000Z" }]);
  const record = await box.start().ready();
  const watch = Buffer.from(JSON.stringify({ library: "kuvo/setup/library/events" })).toString("base64url");
  const line = await openLine(record, "?watch=" + watch, "kuvo/line", { "x-kuvo-from": "app" }, 35000);
  t.after(() => line.close());
  const frames = line.frames();
  const waitFor = async there => {
    for (;;) {
      const { value, done } = await frames.next();
      assert.ok(!done, "Library follow stopped early");
      if (value?.t === "library" && value.d?.items?.some(row => row.id === libId(file) && row.there === there)) return;
    }
  };
  await waitFor(true);
  rmSync(file);
  await waitFor(false);
});

test("artifacts routes: scopes, versions, bytes, prose/code diffs, pin, restore and storage", async t => {
  const { computer } = await bench(t);
  const box = await computer("Artifacts");
  const project = path.join(realpathSync(box.home), "project");
  const bots = path.join(realpathSync(box.home), "bots");
  mkdirSync(project, { recursive: true });
  mkdirSync(path.join(bots, "bot_ada", "workspace"), { recursive: true });
  writeFileSync(path.join(bots, "bot_ada", "bot.json"), JSON.stringify({ name: "Ada", look: { color: "mint", shape: "gem", face: "calm" } }));

  const doc = path.join(project, "notes.md");
  const v1Text = "The user likes tea in the morning.\n";
  const v2Text = "The user likes coffee in the morning.\n";
  writeFileSync(doc, v2Text);
  const h1 = sha256(v1Text);
  const h2 = sha256(v2Text);
  const id = artId(doc);

  const header = {
    id, path: doc, name: "notes.md", kind: "document", type: "text/markdown",
    where: { bots: ["bot_ada"], project, sessions: ["ses_code"], groups: [] },
    pinned: null, gone: null, updated: "2026-10-26T10:01:00.000Z",
  };
  const v1 = {
    n: 1, at: "2026-10-26T10:00:00.000Z", by: { kind: "agent", session: "ses_code", bot: "bot_ada", agent: "engine" },
    turn: { session: "ses_code", message: "m1" }, via: ["write"], status: "added", edits: 1,
    lines: { added: 1, removed: 0 }, size: Buffer.byteLength(v1Text), hash: "sha256:" + h1, kept: true,
  };
  const v2 = {
    n: 2, at: "2026-10-26T10:01:00.000Z", by: { kind: "agent", session: "ses_code", bot: "bot_ada", agent: "engine" },
    turn: { session: "ses_code", message: "m2" }, via: ["edit"], status: "modified", edits: 1,
    lines: { added: 1, removed: 1 }, size: Buffer.byteLength(v2Text), hash: "sha256:" + h2, kept: true,
  };

  // Also seed a PNG binary artifact
  const pic = path.join(project, "shot.png");
  const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0x00, 0xc3, 0x28]);
  writeFileSync(pic, png);
  const hp = sha256(png);
  const picId = artId(pic);
  const picHeader = {
    id: picId, path: pic, name: "shot.png", kind: "image", type: "image/png",
    where: { bots: [], project, sessions: ["ses_code"], groups: [] },
    pinned: null, gone: null, updated: "2026-10-26T10:02:00.000Z",
  };
  const vp = {
    n: 1, at: "2026-10-26T10:02:00.000Z", by: { kind: "agent", session: "ses_code", agent: "engine" },
    turn: { session: "ses_code", message: "m3" }, via: ["generate_image"], status: "added", edits: 1,
    size: png.length, hash: "sha256:" + hp, kept: true,
  };

  seedArtifacts(
    box.home,
    [{ a: header, v: v1 }, { a: header, v: v2 }, { a: picHeader, v: vp }],
    [[h1, Buffer.from(v1Text)], [h2, Buffer.from(v2Text)], [hp, png]],
  );

  const ask = box.connect(await box.start().ready());

  await t.test("scope validation and list ordering", async () => {
    assert.equal((await ask("GET", "kuvo/artifacts")).status, 400);
    assert.equal((await ask("GET", "kuvo/artifacts?bot=bot_ada&group=grp_team")).status, 400);
    assert.equal((await ask("GET", "kuvo/artifacts?bot=bot_ada&kind=poem")).status, 400);
    assert.equal((await ask("POST", "kuvo/artifacts?bot=bot_ada", {})).status, 405);
    assert.equal((await ask("GET", "kuvo/artifacts/art_000000000000000000000000")).status, 404);

    const listed = await ask("GET", "kuvo/artifacts?session=ses_code");
    assert.equal(listed.status, 200, listed.text);
    assert.deepEqual(listed.json.artifacts.map(a => a.name), ["shot.png", "notes.md"]);
    assert.equal(listed.json.next, null);
    assert.equal(listed.json.artifacts[1].restorable, true);
    const image = listed.json.artifacts[0].latest;
    assert.deepEqual([image.size, image.sizeWords], [png.length, "12 bytes"]);
    const merged = await ask("GET", "kuvo/setup/outputs?session=ses_code");
    assert.equal(merged.status, 200, merged.text);
    const output = merged.json.artifacts.find(row => row.name === "shot.png").latest;
    assert.deepEqual([output.size, output.sizeWords], [png.length, "12 bytes"]);
  });

  await t.test("detail, version bytes, prose changes and image pair changes", async () => {
    const detail = await ask("GET", `kuvo/artifacts/${id}`);
    assert.equal(detail.status, 200);
    assert.equal(detail.json.versions.length, 2);

    const b1 = await ask("GET", `kuvo/artifacts/${id}/versions/1`);
    assert.equal(b1.status, 200);
    assert.equal(b1.text, v1Text);

    const bp = await ask("GET", `kuvo/artifacts/${picId}/versions/1`);
    assert.equal(bp.status, 200);
    assert.equal(bp.type, "image/png");
    assert.deepEqual(bp.bytes, png);

    const diff = await ask("GET", `kuvo/artifacts/${id}/versions/2/changes`);
    assert.equal(diff.status, 200);
    assert.equal(diff.json.style, "words");
    assert.equal(diff.json.from, 1);
    assert.equal(diff.json.to, 2);
    assert.deepEqual(diff.json.lines[0].runs, [
      { t: " ", text: "The user likes " },
      { t: "-", text: "tea" },
      { t: "+", text: "coffee" },
      { t: " ", text: " in the morning." },
    ]);

    const pair = await ask("GET", `kuvo/artifacts/${picId}/versions/1/changes`);
    assert.equal(pair.status, 200);
    assert.deepEqual(pair.json, { style: "pair", from: null, to: 1 });
  });

  await t.test("timeline, pin, restore and storage", async () => {
    const tl = await ask("GET", "kuvo/artifacts/timeline?session=ses_code");
    assert.equal(tl.status, 200);
    assert.deepEqual(tl.json.entries.map(e => [e.artifact.name, e.version.n]), [
      ["shot.png", 1], ["notes.md", 2], ["notes.md", 1],
    ]);

    const pinned = await ask("POST", `kuvo/artifacts/${id}/pin`, { pinned: true, note: "Keep" });
    assert.equal(pinned.status, 200);
    assert.equal(pinned.json.pinned.by, "you");
    assert.equal(pinned.json.pinned.note, "Keep");

    const reordered = await ask("GET", "kuvo/artifacts?session=ses_code");
    assert.deepEqual(reordered.json.artifacts.map(a => a.name), ["notes.md", "shot.png"]);
    await ask("POST", `kuvo/artifacts/${id}/pin`, { pinned: false });

    const restored = await ask("POST", `kuvo/artifacts/${id}/restore`, { version: 1 });
    assert.equal(restored.status, 200, restored.text);
    assert.equal(readFileSync(doc, "utf8"), v1Text);

    const storage = await ask("GET", "kuvo/artifacts/storage");
    assert.equal(storage.status, 200);
    assert.ok(storage.json.older > 0);

    const cleared = await ask("POST", "kuvo/artifacts/storage/clear", {});
    assert.equal(cleared.status, 200);
    assert.ok(cleared.json.cleared >= 1);
    assert.equal(cleared.json.older, 0);
  });

  await t.test("setup outputs lists session artifacts", async () => {
    assert.equal((await ask("GET", "kuvo/setup/outputs")).status, 400);
    const out = await ask("GET", "kuvo/setup/outputs?session=ses_code");
    assert.equal(out.status, 200, out.text);
    assert.deepEqual(out.json.artifacts.map(a => a.name).sort(), ["notes.md", "shot.png"]);
    assert.deepEqual(out.json.pendingComputers, []);
  });
});

test("library routes: list, filter, hide, gone fallback, backfill and format refusal", async t => {
  const { computer } = await bench(t);
  const box = await computer("Library");
  const project = path.join(realpathSync(box.home), "project");
  const bots = path.join(realpathSync(box.home), "bots");
  mkdirSync(project, { recursive: true });
  mkdirSync(path.join(bots, "bot_ada", "workspace"), { recursive: true });
  writeFileSync(path.join(bots, "bot_ada", "bot.json"), JSON.stringify({ name: "Ada", look: { color: "mint", shape: "gem", face: "calm" } }));

  const pdf = path.join(project, "brief.pdf");
  const img = path.join(project, "hero.png");
  const goneImg = path.join(project, "deleted.png");
  const pngBytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);
  writeFileSync(pdf, "%PDF-1.4 brief");
  writeFileSync(img, pngBytes);
  const goneHex = sha256(pngBytes);

  // Seed artifact copy for goneImg so Library serves it even after file deletion
  seedArtifacts(
    box.home,
    [{
      a: {
        id: artId(goneImg), path: goneImg, name: "deleted.png", kind: "image", type: "image/png",
        where: { bots: ["bot_ada"], project, sessions: ["ses_1"], groups: [] },
        pinned: null, gone: null, updated: "2026-10-26T10:00:00.000Z",
      },
      v: {
        n: 1, at: "2026-10-26T10:00:00.000Z", by: { kind: "agent", bot: "bot_ada" },
        via: ["generate_image"], status: "added", edits: 1, size: pngBytes.length,
        hash: "sha256:" + goneHex, kept: true,
      },
    }],
    [[goneHex, pngBytes]],
  );

  seedLibrary(box.home, [
    { id: libId(img), path: img, name: "hero.png", kind: "image", type: "image/png", how: "generated", bot: "bot_ada", session: "ses_1", at: "2026-10-26T10:05:00.000Z" },
    { id: libId(pdf), path: pdf, name: "brief.pdf", kind: "document", type: "application/pdf", how: "shown", session: "ses_2", at: "2026-10-26T10:04:00.000Z" },
    { id: libId(goneImg), path: goneImg, name: "deleted.png", kind: "image", type: "image/png", how: "generated", bot: "bot_ada", session: "ses_1", at: "2026-10-26T10:03:00.000Z" },
  ]);

  const ask = box.connect(await box.start().ready());

  const all = await ask("GET", "kuvo/library");
  assert.equal(all.status, 200, all.text);
  assert.deepEqual(all.json.items.map(i => i.name), ["hero.png", "brief.pdf", "deleted.png"]);
  assert.equal(all.json.sources.you, true);
  assert.equal(all.json.sources.bots[0].name, "Ada");

  assert.deepEqual((await ask("GET", "kuvo/library?source=bot_ada")).json.items.map(i => i.name), ["hero.png", "deleted.png"]);
  assert.deepEqual((await ask("GET", "kuvo/library?source=you")).json.items.map(i => i.name), ["brief.pdf"]);
  assert.deepEqual((await ask("GET", "kuvo/library?kind=document")).json.items.map(i => i.name), ["brief.pdf"]);
  assert.deepEqual((await ask("GET", "kuvo/library?q=ada")).json.items.map(i => i.name), ["hero.png", "deleted.png"]);
  const badKind = await ask("GET", "kuvo/library?kind=video");
  assert.equal(badKind.status, 200);
  assert.deepEqual(badKind.json.items, []);
  assert.equal(badKind.json.computers[0].state, "failed");
  assert.equal((await ask("GET", "kuvo/setup/library/events?kind=video")).status, 400);

  // Gone image opens from artifact copy
  const goneFile = await ask("GET", `kuvo/library/${libId(goneImg)}/file`);
  assert.equal(goneFile.status, 200);
  assert.deepEqual(goneFile.bytes, pngBytes);

  // Hide and restore
  const hidden = await ask("POST", `kuvo/library/${libId(pdf)}/hide`, { hidden: true });
  assert.equal(hidden.status, 200);
  assert.equal(typeof hidden.json.hidden, "number");
  assert.deepEqual((await ask("GET", "kuvo/library")).json.items.map(i => i.name), ["hero.png", "deleted.png"]);
  assert.deepEqual((await ask("GET", "kuvo/library?hidden=1")).json.items.map(i => i.name), ["brief.pdf"]);
  const unhidden = await ask("POST", `kuvo/library/${libId(pdf)}/hide`, { hidden: false });
  assert.equal(unhidden.status, 200);
  assert.equal(unhidden.json.hidden, undefined);
});

test("a deleted file whose last copy went stays in its list and says why", async t => {
  const { computer } = await bench(t);
  const box = await computer("CopyWent");
  const file = path.join(box.home, "went.txt"), id = artId(file), at = "2026-10-26T10:00:00.000Z";
  const version = (n, rest) => ({ n, at, by: { kind: "agent", session: "ses_1" }, via: ["write"], edits: 1, size: 5, ...rest });
  const a = {
    id, path: file, name: "went.txt", kind: "document", type: "text/plain",
    where: { bots: [], sessions: ["ses_1"], groups: [] }, pinned: null, gone: at, updated: at,
  };
  seedArtifacts(box.home, [
    { a, v: version(1, { status: "added", hash: "sha256:" + sha256("words"), kept: false, reason: "cleared" }) },
    { a, v: version(2, { status: "deleted", hash: null, size: 0, kept: false }) },
  ]);
  const ask = box.connect(await box.start().ready());
  const listed = await ask("GET", "kuvo/setup/outputs?session=ses_1");
  assert.deepEqual(listed.json.artifacts.map(each => each.name), ["went.txt"], listed.text);
  for (const n of [1, 2]) {
    const opened = await ask("GET", `kuvo/artifacts/${id}/versions/${n}`);
    assert.equal(opened.status, 410);
    assert.equal(opened.json.message, "This file was deleted. Kuvo keeps a deleted file’s last copy for 30 days, then clears it.");
  }
});

test("artifacts from a newer Kuvo are refused with 409 and stay as they are", async t => {
  const { computer } = await bench(t);
  const box = await computer("FutureFormat");
  const newer = seedNewerArtifacts(box.home);
  const ask = box.connect(await box.start().ready());
  const reply = await ask("GET", "kuvo/artifacts?bot=bot_ada");
  assert.equal(reply.status, 409, reply.text);
  assert.equal(reply.json.code, "unsupportedFormatVersion");
  assert.deepEqual(readFileSync(path.join(box.home, "artifacts/artifacts.db")), newer);
});

test("library backfill runs once from saved sessions", async t => {
  const { computer } = await bench(t);
  const box = await computer("Backfill");
  const project = path.join(realpathSync(box.home), "project");
  const saved = path.join(box.home, "agents", "sessions", "ses_old");
  mkdirSync(project, { recursive: true });
  mkdirSync(saved, { recursive: true });
  const deck = path.join(project, "deck.pdf");
  writeFileSync(deck, "%PDF-1.4");
  writeFileSync(path.join(saved, "session.json"), JSON.stringify({
    id: "ses_old", title: "Old", location: { directory: project }, time: { created: 1, updated: 2 },
  }));
  writeFileSync(path.join(saved, "messages.json"), JSON.stringify([{
    id: "msg_a", type: "assistant", time: { created: 2000, completed: 3000 },
    content: [{ type: "tool", id: "t1", name: "kuvo-browser_show_file", state: { status: "completed", input: { path: "deck.pdf" } } }],
  }]));
  const ask = box.connect(await box.start().ready());
  const listed = await ask("GET", "kuvo/library");
  assert.equal(listed.status, 200, listed.text);
  assert.deepEqual(listed.json.items.map(i => [i.name, i.how, i.session]), [["deck.pdf", "shown", "ses_old"]]);
});

test("library backfill reads the current transcript database, not its old JSON copy", async t => {
  const { computer } = await bench(t);
  const box = await computer("Backfill SQLite");
  const project = path.join(realpathSync(box.home), "project");
  const saved = path.join(box.home, "agents", "sessions", "ses_sqlite");
  mkdirSync(project, { recursive: true });
  mkdirSync(saved, { recursive: true });
  writeFileSync(path.join(project, "deck.pdf"), "%PDF-1.4");
  writeFileSync(path.join(saved, "session.json"), JSON.stringify({
    id: "ses_sqlite", title: "Current", location: { directory: project }, time: { created: 1, updated: 2 },
  }));
  writeFileSync(path.join(saved, "messages.json"), "[]");
  const row = JSON.stringify({
    id: "msg_a", type: "assistant", time: { created: 2000, completed: 3000 },
    content: [{ type: "tool", id: "t1", name: "kuvo-browser_show_file", state: { status: "completed", input: { path: "deck.pdf" }, content: [] } }],
  });
  const db = new DatabaseSync(path.join(saved, "messages-v1.sqlite"));
  try {
    db.exec("CREATE TABLE message(position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL, insight TEXT, artifacts TEXT)");
    db.prepare("INSERT INTO message(position,id,body,artifacts) VALUES(?,?,?,?)").run(0, "msg_a", row, row);
  } finally {
    db.close();
  }
  const ask = box.connect(await box.start().ready());
  const listed = await ask("GET", "kuvo/library");
  assert.equal(listed.status, 200, listed.text);
  assert.deepEqual(listed.json.items.map(i => [i.name, i.how, i.session]), [["deck.pdf", "shown", "ses_sqlite"]]);
});

test("artifact version binary bytes come back whole over route command", async t => {
  const bench_ = await bench(t);
  const box = await bench_.computer("RoutedArtifacts");
  const project = path.join(realpathSync(box.home), "project");
  mkdirSync(project, { recursive: true });
  const pic = path.join(project, "img.png");
  const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0x00, 0xc3, 0x28]);
  writeFileSync(pic, png);
  const hp = sha256(png);
  const id = artId(pic);
  seedArtifacts(
    box.home,
    [{
      a: {
        id, path: pic, name: "img.png", kind: "image", type: "image/png",
        where: { bots: [], project, sessions: ["ses_1"], groups: [] },
        pinned: null, gone: null, updated: "2026-10-26T10:00:00.000Z",
      },
      v: {
        n: 1, at: "2026-10-26T10:00:00.000Z", by: { kind: "agent" },
        via: ["write"], status: "added", edits: 1, size: png.length, hash: "sha256:" + hp, kept: true,
      },
    }],
    [[hp, png]],
  );
  await box.start().ready();
  const binary = boxBinary();
  const env = { ...isolatedEnv(path.dirname(box.home)), KUVO_SANDBOX: "off" };
  const command = boxCommand(binary, box.home, env, bench_.relay, ["route"], {}, "pipe");
  let out = "";
  command.child.stdout?.on("data", chunk => { out += chunk; });
  command.child.stdin.end(JSON.stringify({ method: "GET", path: `kuvo/artifacts/${id}/versions/1` }));
  const { code } = await command.exited;
  assert.equal(code, 0, command.log());
  const answer = JSON.parse(out.trim().split("\n").at(-1));
  assert.equal(answer.status, 200);
  assert.equal(answer.type, "image/png");
  assert.deepEqual(Buffer.from(answer.bodyBase64, "base64"), png);
});

test("library thumbnails, followed event lines, and future library format refusal", async t => {
  const { computer } = await bench(t);
  const box = await computer("StreamsAndThumbs");
  const project = path.join(realpathSync(box.home), "project");
  mkdirSync(project, { recursive: true });
  const img = path.join(project, "pixel.png");
  const bin = path.join(project, "archive.bin");
  // Minimal valid 1x1 PNG
  const png = Buffer.from(
    "89504e470d0a1a0a0000000d4948445200000001000000010802000000907753de0000000c49444154789c63f8cfc000000301010018dd8db00000000049454e44ae426082",
    "hex",
  );
  writeFileSync(img, png);
  writeFileSync(bin, Buffer.from([0, 1, 2, 3, 4]));
  const imgHex = sha256(png);
  seedArtifacts(
    box.home,
    [{
      a: {
        id: artId(img), path: img, name: "pixel.png", kind: "image", type: "image/png",
        where: { bots: ["bot_ada"], project, sessions: ["ses_s1"], groups: [] },
        pinned: null, gone: null, updated: "2026-10-26T10:00:00.000Z",
      },
      v: {
        n: 1, at: "2026-10-26T10:00:00.000Z", by: { kind: "agent", bot: "bot_ada" },
        via: ["generate_image"], status: "added", edits: 1, size: png.length, hash: "sha256:" + imgHex, kept: true,
      },
    }],
    [[imgHex, png]],
  );
  seedLibrary(box.home, [
    { id: libId(img), path: img, name: "pixel.png", kind: "image", type: "image/png", how: "generated", bot: "bot_ada", session: "ses_s1", at: "2026-10-26T10:05:00.000Z" },
    { id: libId(bin), path: bin, name: "archive.bin", kind: "other", type: "application/octet-stream", how: "attached", session: "ses_s1", at: "2026-10-26T10:04:00.000Z" },
  ]);

  const ask = box.connect(await box.start().ready());

  // Thumbnail for PNG returns PNG bytes; non-thumbnailable returns 404
  const thumb = await ask("GET", `kuvo/library/${libId(img)}/thumbnail`);
  assert.equal(thumb.status, 200);
  assert.equal(thumb.bytes.subarray(0, 8).toString("hex"), "89504e470d0a1a0a");
  assert.equal((await ask("GET", `kuvo/library/${libId(bin)}/thumbnail`)).status, 404);

  // Merged setup library and setup outputs over kuvo/line?once=1
  const watch = Buffer.from(JSON.stringify({
    lib: "kuvo/setup/library/events",
    outputs: "kuvo/setup/outputs/events?session=ses_s1",
  })).toString("base64url");
  const line = await ask("GET", `kuvo/line?once=1&watch=${watch}`);
  assert.equal(line.status, 200, line.text);
  const frames = line.text.trim().split("\n").map(s => JSON.parse(s));
  const libFrame = frames.find(f => f.t === "lib");
  const outFrame = frames.find(f => f.t === "outputs");
  assert.ok(libFrame, `missing lib frame in ${line.text}`);
  assert.deepEqual(libFrame.d.items.map(i => i.name), ["pixel.png", "archive.bin"]);
  assert.ok(outFrame, `missing outputs frame in ${line.text}`);
  assert.deepEqual(outFrame.d.artifacts.map(a => a.name), ["pixel.png"]);
});

test("future library log formatVersion is refused without modifying the log", async t => {
  const { computer } = await bench(t);
  const box = await computer("FutureLibFormat");
  const logFile = path.join(box.home, "library", "log.jsonl");
  mkdirSync(path.dirname(logFile), { recursive: true });
  const futureLine = '{"formatVersion":2}\n';
  writeFileSync(logFile, futureLine);
  writeFileSync(path.join(box.home, "library", "backfill.json"), JSON.stringify({ done: 1 }));
  const ask = box.connect(await box.start().ready());
  const list = await ask("GET", "kuvo/library");
  assert.equal(list.status, 200);
  assert.equal(list.json.computers[0].state, "failed");
  assert.equal(readFileSync(logFile, "utf8"), futureLine);
});

test("merged Library and Outputs views include away peers' kept copies and pending computers", { timeout: 30000 }, async t => {
  const { computer, relay } = await bench(t);
  const near = await computer("Studio");
  const livePeer = await computer("Spare");
  const { main, member, spare, save } = seedPeerSetup(near.home, relay.url, 1, 3);
  seedPeerSetup(livePeer.home, relay.url, 3, 3);
  const seen = 1_700_000_000_000;
  const now = Date.now();

  // Local library item for bot_ada
  const project = path.join(realpathSync(near.home), "project");
  mkdirSync(project, { recursive: true });
  const localBrief = path.join(project, "brief.pdf");
  writeFileSync(localBrief, "%PDF-1.4 local");
  seedLibrary(near.home, [
    { id: libId(localBrief), path: localBrief, name: "brief.pdf", kind: "document", type: "application/pdf", how: "shown", bot: "bot_ada", session: "ses_near", at: new Date(now - 3.75 * 3600000).toISOString() },
  ]);

  // Lab (member) is away with kept library-v1.json, outputs-v1.json, and lists-v1.json (delegated session);
  // Spare is connected on the relay with its mail held so its first copy hasn't arrived yet -> pendingComputers.
  const catalog = { agents: [], offered: { known: { engine: false, agents: false }, models: [] } };
  save("run/peer-agents.json", {
    [member.key]: { at: seen, heard: seen, list: [], kind: member.kind, features: ["library", "line.merged-library", "artifacts", "line.merged-outputs"] },
  });
  save("run/peer-reach.json", { [member.key]: seen });
  save("run/peer-reach-checked.json", { [member.key]: Date.now() });
  save(`run/peers/${member.key}/lists-v1.json`, {
    at: seen, seen,
    sessions: [{ id: "ses_far", facts: { kind: "chat", directory: "/scratch", title: "Delegated", created: 10, updated: 20, parent: "ses_near" }, actions: ["open", "manage"] }],
    projects: [], queues: [], waiting: [], catalog,
  });
  save(`run/peers/${member.key}/library-v1.json`, {
    at: seen, seen,
    items: [{
      id: "lib_" + "a".repeat(24), name: "brief.pdf", kind: "document", type: "application/pdf",
      how: "shown", path: "/far/brief.pdf", bot: "bot_ada", session: "ses_far",
      at: (now - 3.5 * 3600000) / 1000, there: true, thumbnail: false,
    }],
    sources: { bots: [{ id: "bot_ada", name: "Ada" }], you: false },
    botNames: { bot_ada: "Ada" },
  });
  save(`run/peers/${member.key}/outputs-v1.json`, {
    at: seen, seen,
    artifacts: [{
      id: "art_" + "b".repeat(24), path: "/far/delegated.txt", name: "delegated.txt", kind: "document",
      type: "text/plain", gone: null, updated: Date.parse("2026-10-26T10:06:00.000Z") / 1000, pinned: false,
      latest: { n: 1, hash: "sha256:" + "c".repeat(64) }, sessions: ["ses_far"],
    }],
  });

  const from = Buffer.from(spare.address, "base64url");
  const to = Buffer.from(main.address, "base64url");
  const release = relay.intercept(from, to, () => true);
  t.after(release);
  await livePeer.start().ready();
  await until(() => relay.has(from), "Spare did not connect to the relay");

  const ask = near.connect(await near.start().ready());
  const watch = Buffer.from(JSON.stringify({
    lib: "kuvo/setup/library/events?source=bot_ada&kind=document&q=brief",
    outputs: "kuvo/setup/outputs/events?session=ses_near",
  })).toString("base64url");
  const line = await ask("GET", `kuvo/line?once=1&watch=${watch}`);
  assert.equal(line.status, 200, line.text);
  const frames = line.text.trim().split("\n").map(s => JSON.parse(s));

  const libFrame = frames.find(f => f.t === "lib");
  assert.ok(libFrame, `missing lib frame in ${line.text}`);
  assert.deepEqual(
    libFrame.d.items.map(i => ({ name: i.name, there: i.there, computer: i.computer.name })),
    [
      { name: "brief.pdf", there: false, computer: member.name },
      { name: "brief.pdf", there: true, computer: main.name },
    ],
  );
  // The reading box words the old peer's raw timestamp. Its unknown size is
  // not fabricated; the local file has both its count and its words.
  const [far, local] = libFrame.d.items;
  assert.deepEqual([far.at, far.atWords, far.atShort], [(now - 3.5 * 3600000) / 1000, "3h ago", "3h"]);
  assert.equal(far.size, undefined);
  assert.equal(far.sizeWords, undefined);
  assert.deepEqual([local.atWords, local.size, local.sizeWords], ["3h ago", 14, "14 bytes"]);
  const labComp = libFrame.d.computers.find(c => c.key === member.key);
  assert.equal(labComp.state, "away");
  assert.equal(typeof labComp.seen, "number");
  assert.ok(
    libFrame.d.pendingComputers.some(c => c.id === spare.key && c.name === spare.name),
    `expected ${spare.name} in pendingComputers: ${JSON.stringify(libFrame.d.pendingComputers)}`,
  );

  const outFrame = frames.find(f => f.t === "outputs");
  assert.ok(outFrame, `missing outputs frame in ${line.text}`);
  // Another computer's outputs are asked of it, never copied (#5206): Lab, away, lists none,
  // and is named, since the conversation it delegated to is on it.
  assert.deepEqual(outFrame.d.artifacts, []);
  assert.equal(outFrame.d.total, undefined, "an away computer makes the exact total unknown");
  assert.equal(outFrame.d.imageTotal, undefined);
  const lab = outFrame.d.computers.find(c => c.id === member.key);
  assert.deepEqual(lab, { id: member.key, name: member.name, state: "away", message: `${member.name} didn’t answer, so its outputs aren’t included.` });
});

test("an output change doesn't republish an unchanged Library to another computer", {timeout:30000}, async t => {
  const {computer,relay}=await bench(t);
  const sender=await computer("Studio"), receiver=await computer("Lab");
  const {main,member}=seedPeerSetup(sender.home,relay.url,1,2);
  seedPeerSetup(receiver.home,relay.url,2,2);
  const file=path.join(realpathSync(sender.home),"notes.txt");
  writeFileSync(file,"notes");
  const hash=sha256("notes"), id=artId(file), at="2026-10-26T10:00:00.000Z";
  const loose=path.join(realpathSync(sender.home),"loose.txt");
  writeFileSync(loose,"untracked");
  seedLibrary(sender.home,[{id:libId(file),path:file,name:"notes.txt",kind:"document",type:"text/plain",how:"shown",session:"ses_notes",at},
    {id:libId(loose),path:loose,name:"loose.txt",kind:"document",type:"text/plain",how:"shown",session:"ses_notes",at}]);
  seedArtifacts(sender.home,[{a:{id,path:file,name:"notes.txt",kind:"document",type:"text/plain",where:{bots:[],sessions:["ses_notes"],groups:[]},pinned:null,gone:null,updated:at},v:{n:1,at,by:{kind:"agent",session:"ses_notes"},via:["write"],status:"added",edits:1,size:5,hash:"sha256:"+hash,kept:true}}],[[hash,Buffer.from("notes")]]);
  const askReceiver=receiver.connect(await receiver.start().ready());
  const ask=sender.connect(await sender.start().ready());
  await until(()=>relay.has(Buffer.from(main.address,"base64url")) && relay.has(Buffer.from(member.address,"base64url")),"Both computers never connected.");
  const copy=name=>{
    try {return JSON.parse(readFileSync(path.join(receiver.home,"run/peers",main.key,name),"utf8"));} catch {return null;}
  };
  // (The outputs are asked for as they're shown, never copied, #5206.)
  const outputs=async()=>(await askReceiver("GET","kuvo/setup/outputs?session=ses_notes")).json?.artifacts;
  await until(async()=>copy("library-v1.json")?.items?.length===2 && (await outputs())?.length===1,"The initial Library and the sender's outputs never arrived.");
  assert.equal(copy("outputs-v1.json"),null,"The outputs were copied.");
  const seen=copy("library-v1.json").seen;
  const pinned=await ask("POST",`kuvo/artifacts/${id}/pin`,{pinned:true});
  assert.equal(pinned.status,200,pinned.text);
  await until(async()=>(await outputs())?.[0]?.pinned===true,"The pinned output never showed on the other computer.");
  assert.equal(copy("library-v1.json").seen,seen,"An unchanged Library was sent again.");
  rmSync(loose);
  await until(()=>copy("library-v1.json")?.items?.find(item=>item.id===libId(loose))?.there===false,"The disappeared file was never reflected in the peer Library.");
});

test("Marketplace migrations remove old owned MCP projections, not independent servers", {timeout:30000}, async t => {
  const {computer}=await bench(t);
  const box=await computer("MarketplaceWatch");
  const config=path.join(box.home,"box/kuvo-settings-v1.json");
  const old=path.join(box.home,"box/marketplace/mcp-projection-v1.json");
  const native=path.join(box.home,"config/opencode/opencode.json");
  const removed={type:"remote",url:"https://docs.example.com/mcp",oauth:false,codemode:false,headers:{"X-Doc-Key":"{file:fixture.txt}"}};
  // Use a normalized local server: startup's existing integration upgrade
  // adds codemode:false to command servers written before that field existed.
  const edited={type:"local",command:["fixture-tool"],codemode:false};
  const servers={"marketplace-docs-mcp":removed,"marketplace-edited":edited};
  for (const file of [config,native]) {
    mkdirSync(path.dirname(file),{recursive:true});
    const entries = file===native ? {...servers,"marketplace-docs-mcp":{...removed,headers:{"X-Doc-Key":`{file:${path.join(box.home,"box","fixture.txt")}}`}}} : servers;
    writeFileSync(file,JSON.stringify({mcp:{servers:entries}}));
  }
  mkdirSync(path.dirname(old),{recursive:true});
  writeFileSync(old,JSON.stringify({before:{"marketplace-docs-mcp":removed,"marketplace-edited":removed}}));
  const ready=await box.start().ready();
  const added=await request(ready,"POST","kuvo/marketplace/apps/custom",{title:"Docs MCP",url:"https://docs.example.com/mcp",auth:"open"},{"x-kuvo-from":"app"});
  assert.equal(added.status,200,added.text);
  for (const file of [config,native]) {
    const current=JSON.parse(readFileSync(file,"utf8"));
    assert.deepEqual(current.mcp.servers,{"marketplace-edited":edited});
  }
  const index=JSON.parse(readFileSync(path.join(box.home,"box/marketplace/mcp-tools-v1.json"),"utf8"));
  assert.match(index["marketplace-docs-mcp"].url,/^http:\/\/127\.0\.0\.1:\d+\/marketplace\/mcp\/docs-mcp$/);
});

test("marketplace and programs list what the computer holds; the old MCP catalogue routes are retired", async t => {
  const { computer } = await bench(t);
  const box = await computer("MarketBox");
  mkdirSync(path.join(box.home, "box"), { recursive: true });
  mkdirSync(path.join(box.home, "bin"), { recursive: true });
  // A server added before Marketplace took over remains a local server.
  const saved = { mcp: { servers: { context7: { type: "remote", url: "https://c7.example/mcp", codemode: false } } } };
  writeFileSync(path.join(box.home, "box/kuvo-settings-v1.json"), JSON.stringify(saved));
  writeFileSync(path.join(box.home, "bin", "mcp-catalog.json"), JSON.stringify({
    servers: [
      { id: "context7", title: "Context7", summary: "Docs", access: "open", settings: { type: "remote", url: "https://c7.example/mcp" } },
      { id: "linear", title: "Linear", summary: "Issues", access: "signIn", settings: { type: "remote", url: "https://linear.example/mcp" } },
      { id: "later", title: "Future", summary: "Unknown access", access: "pairing" },
    ],
  }));

  const ready = await box.start().ready();
  const ask = box.connect(ready);
  const appAsk = (method, route, body) => request(ready, method, route, body, { "x-kuvo-from": "app" });

  await t.test("kuvo/programs reports missing, relative/variable unknown, and bad empty name", async () => {
    assert.equal((await ask("GET", "kuvo/programs?name=")).status, 400);
    const missing = await ask("GET", "kuvo/programs?name=kuvo-definitely-missing-bin-xyz");
    assert.equal(missing.status, 200);
    assert.equal(missing.json.path, null);
    assert.equal(missing.json.unknown, undefined);
    const unk = await ask("GET", "kuvo/programs?name=.%2Fserver");
    assert.equal(unk.status, 200);
    assert.deepEqual(unk.json, { name: "./server", path: null, unknown: true });
  });

  await t.test("the old catalogue cannot list or add servers, even with its carried file", async () => {
    assert.equal((await ask("GET", "kuvo/mcp/catalog")).status, 404);
    assert.equal((await ask("POST", "kuvo/mcp/catalog/linear", {})).status, 404);
    const info = await ask("GET", "kuvo/info");
    assert.equal(info.status, 200, info.text);
    assert.ok(!info.json.features.includes("mcp.catalog"));
    const config = await ask("GET", "kuvo/config");
    assert.equal(config.status, 200, config.text);
    assert.deepEqual(config.json.mcp.servers, saved.mcp.servers);
  });

  await t.test("kuvo/marketplace serves bundled catalog, PNG logo, custom app projection, and skill lifecycle", async () => {
    const listed = await appAsk("GET", "kuvo/marketplace");
    assert.equal(listed.status, 200);
    const [apps, agents, skills] = listed.json.areas;
    const catalog = JSON.parse(readFileSync(new URL("../../catalog/index.json", import.meta.url), "utf8"));
    const offered = catalog.apps.filter(a => a.auth !== "broker");
    const offeredAgents = catalog.agents.filter(a => a.apps.every(id => offered.some(app => app.id === id)));
    // The Rust Marketplace also lists local MCP servers, including the existing context7 server.
    const localCount = 1;
    assert.deepEqual([apps.count, agents.count, skills.count], [
      offered.length + localCount, offeredAgents.length, catalog.skills.length,
    ]);
    assert.deepEqual(
      apps.items.filter(a => a.origin === "catalog").map(a => a.id).sort(),
      offered.map(a => a.id).sort(),
    );
    assert.deepEqual(apps.items.filter(a => a.kind === "local").map(a => a.server), ["context7"]);
    assert.ok(apps.items.some(a => a.id === "github" && a.logo === "kuvo/marketplace/apps/github/logo"));
    assert.ok(!apps.items.some(a => a.id === "slack"));

    const logo = await appAsk("GET", "kuvo/marketplace/apps/github/logo");
    assert.equal(logo.status, 200);
    assert.equal(logo.bytes.subarray(0, 8).toString("hex"), "89504e470d0a1a0a");

    // An open app is discovered by Kuvo’s own tool server, not an agent’s settings.
    const cust = await appAsk("POST", "kuvo/marketplace/apps/custom", {
      title: "Docs MCP", url: "https://docs.example.com/mcp", auth: "open",
    });
    assert.equal(cust.status, 200);
    assert.equal(cust.json.id, "docs-mcp");
    const config = path.join(box.home, "box/kuvo-settings-v1.json");
    const cfg1 = JSON.parse(readFileSync(config, "utf8"));
    const index = path.join(box.home,"box/marketplace/mcp-tools-v1.json");
    assert.equal(cfg1.mcp?.servers?.["marketplace-docs-mcp"], undefined);
    assert.match(JSON.parse(readFileSync(index, "utf8"))["marketplace-docs-mcp"].url,/^http:\/\/127\.0\.0\.1:\d+\/marketplace\/mcp\/docs-mcp$/);
    assert.equal((await appAsk("DELETE", "kuvo/marketplace/apps/docs-mcp")).status, 200);
    const cfg2 = JSON.parse(readFileSync(config, "utf8"));
    assert.equal(cfg2.mcp?.servers?.["marketplace-docs-mcp"], undefined);
    assert.deepEqual(JSON.parse(readFileSync(index, "utf8")), {});

    // Create -> toggle enabled -> edit -> delete -> restore skill
    assert.equal((await appAsk("POST", "kuvo/marketplace/skills/create", {
      name: "release-notes", description: "Write release notes", instructions: "Summarize commits.",
    })).status, 200);
    assert.equal((await appAsk("POST", "kuvo/marketplace/skills/release-notes/enabled", { on: false })).status, 200);
    const det = await appAsk("GET", "kuvo/marketplace/skills/release-notes");
    assert.equal(det.status, 200);
    assert.equal((await appAsk("PATCH", "kuvo/marketplace/skills/release-notes", {
      was: det.json.revision, description: "Write crisp release notes", instructions: "Group by area.",
    })).status, 200);
    const det2 = await appAsk("GET", "kuvo/marketplace/skills/release-notes");
    assert.equal((await appAsk("DELETE", "kuvo/marketplace/skills/release-notes", { was: det2.json.revision })).status, 200);
    const afterDel = await appAsk("GET", "kuvo/marketplace");
    const delItem = afterDel.json.areas[2].here.deleted.items.find(i => i.title === "Release notes");
    assert.ok(delItem, "deleted skill appears in Recently Deleted");
    assert.equal((await appAsk("POST", "kuvo/marketplace/skills/restore", { id: delItem.id })).status, 200);
    assert.equal((await appAsk("GET", "kuvo/marketplace/skills/release-notes")).json.installed, true);

    // Other Places add & remove
    assert.equal((await appAsk("POST", "kuvo/marketplace/skills/places", { place: "/tmp/extra-skills" })).status, 200);
    const withPlace = await appAsk("GET", "kuvo/marketplace");
    assert.deepEqual(withPlace.json.areas[2].here.places.items.map(i => i.title), ["/tmp/extra-skills"]);
    assert.equal((await appAsk("DELETE", "kuvo/marketplace/skills/places", { index: 0 })).status, 200);
  });
});

test("Marketplace lists only Kuvo skills, and explicitly adding an agent's skill leaves its original untouched", async t => {
  const { computer } = await bench(t);
  const box = await computer("SkillImport");
  mkdirSync(path.join(box.home, "box"), { recursive: true });
  writeFileSync(path.join(box.home, "box", "kuvo-settings-v1.json"), "{}");
  const account = box.env.HOME ?? box.env.USERPROFILE;
  const name = "external-test";
  const source = path.join(account, ".claude", "skills", "synced", name);
  mkdirSync(source, {recursive:true});
  const text = "---\nname: external-test\ndescription: Test skill\n---\nInstructions.\n";
  writeFileSync(path.join(source, "SKILL.md"), text);
  writeFileSync(path.join(source, "guide.txt"), "Keep these bytes.");
  const ready = await box.start().ready();
  const ask = (method, route, body) => request(ready, method, route, body, { "x-kuvo-from":"app" });
  const skill = "kuvo/marketplace/skills/" + name;
  const list = await ask("GET", "kuvo/marketplace");
  assert.equal(list.status, 200, list.text);
  assert.ok(!list.json.areas[2].items.some(item => item.id === name), "the synced skill must not be listed");
  const info = await ask("GET","kuvo/info");
  assert.ok(info.json.features.includes("marketplace.skills.add-to-kuvo"));
  assert.equal((await ask("GET", skill)).status, 404);
  assert.equal((await ask("DELETE", skill)).status, 404);
  const copied = await ask("POST", "kuvo/marketplace/skills/add-to-kuvo", {folder:source});
  assert.equal(copied.status, 200, copied.text);
  assert.equal(copied.json.id, name);
  assert.deepEqual(copied.json.problems, []);
  const target = path.join(box.home, "config", "opencode", "skills", name);
  assert.equal(readFileSync(path.join(target, "SKILL.md"), "utf8"), text);
  assert.equal(readFileSync(path.join(target, "guide.txt"), "utf8"), "Keep these bytes.");
  assert.equal((await ask("POST", "kuvo/marketplace/skills/add-to-kuvo", {folder:source})).status, 409);
  const detail = await ask("GET", skill);
  assert.equal(detail.status, 200, detail.text);
  assert.equal((await ask("DELETE", skill, {was:detail.json.revision})).status, 200);
  assert.equal(existsSync(target), false);
  assert.equal(readFileSync(path.join(source, "SKILL.md"), "utf8"), text);
  assert.equal(readFileSync(path.join(source, "guide.txt"), "utf8"), "Keep these bytes.");
});

test("Marketplace refuses to change skills through a linked store parent", async t => {
  const {computer}=await bench(t);
  const box=await computer("SkillStoreAlias");
  const account=box.env.HOME ?? box.env.USERPROFILE;
  const source=path.join(account,".claude","skills","alias-test");
  mkdirSync(source,{recursive:true});
  const text="---\nname: alias-test\ndescription: Keep it\n---\nInstructions.\n";
  writeFileSync(path.join(source,"SKILL.md"),text);
  mkdirSync(path.join(box.home,"config"),{recursive:true});
  symlinkSync(path.join(account,".claude"),path.join(box.home,"config","opencode"),"junction");
  mkdirSync(path.join(box.home,"box"),{recursive:true});
  writeFileSync(path.join(box.home,"box","kuvo-settings-v1.json"),"{}");
  const ready=await box.start().ready();
  const ask=(method,route,body)=>request(ready,method,route,body,{"x-kuvo-from":"app"});
  const listed=await ask("GET","kuvo/marketplace");
  assert.equal(listed.status,200,listed.text);
  assert.ok(!listed.json.areas[2].items.some(item=>item.id==="alias-test"));
  assert.equal((await ask("DELETE","kuvo/marketplace/skills/alias-test")).status,404);
  assert.notEqual((await ask("DELETE","kuvo/skills/alias-test")).status,200);
  assert.notEqual((await ask("PUT","kuvo/skills/alias-test",{text:"Changed",was:text})).status,200);
  assert.notEqual((await ask("POST","kuvo/marketplace/skills/add-to-kuvo",{folder:source})).status,200);
  assert.equal(readFileSync(path.join(source,"SKILL.md"),"utf8"),text);
});

test("Add to Kuvo reads from the current added-agent account layout", async t => {
  const {computer}=await bench(t);
  const box=await computer("ManagedSkillImport");
  const account=path.join(box.home,"agents","codex","accounts","work");
  const folder=path.join(account,"skills","managed-test");
  mkdirSync(folder,{recursive:true});
  const text="---\nname: managed-test\ndescription: Keep it\n---\nInstructions.\n";
  writeFileSync(path.join(folder,"SKILL.md"),text);
  writeFileSync(path.join(box.home,"agents","accounts.json"),JSON.stringify([{formatVersion:1},{kind:"codex",id:"work"}]));
  mkdirSync(path.join(box.home,"box"),{recursive:true});
  writeFileSync(path.join(box.home,"box","kuvo-settings-v1.json"),"{}");
  const ready=await box.start().ready();
  const ask=(method,route,body)=>request(ready,method,route,body,{"x-kuvo-from":"app"});
  assert.ok(!(await ask("GET","kuvo/marketplace")).json.areas[2].items.some(s=>s.id==="managed-test"));
  const result=await ask("POST","kuvo/marketplace/skills/add-to-kuvo",{folder});
  assert.equal(result.status,200,result.text);
  assert.equal(readFileSync(path.join(box.home,"config","opencode","skills","managed-test","SKILL.md"),"utf8"),text);
  assert.equal(readFileSync(path.join(folder,"SKILL.md"),"utf8"),text);
});

test("Marketplace neither lists nor changes another tool’s project skills", async t => {
  const { computer } = await bench(t);
  const box = await computer("ProjectSkill");
  const account = box.env.HOME ?? box.env.USERPROFILE;
  const project = path.join(account,"project");
  const folder = path.join(project,".opencode","skills","project-test");
  mkdirSync(folder,{recursive:true});
  const text = "---\nname: project-test\ndescription: Test skill\n---\nInstructions.\n";
  writeFileSync(path.join(folder,"SKILL.md"),text);
  mkdirSync(path.join(box.home,"box"),{recursive:true});
  writeFileSync(path.join(box.home,"box","kuvo-settings-v1.json"),"{}");
  writeFileSync(path.join(box.home,"box","projects.json"),JSON.stringify({version:1,projects:[{directory:project,folders:[]}]}));
  const ready = await box.start().ready();
  const ask = (method, route, body) => request(ready,method,route,body,{"x-kuvo-from":"app"});
  const card = (await ask("GET","kuvo/marketplace")).json.areas[2].items.find(s=>s.id==="project-test");
  assert.equal(card,undefined);
  const route = "kuvo/marketplace/skills/project-test";
  const detail = await ask("GET",route);
  assert.equal(detail.status,404,detail.text);
  assert.equal((await ask("DELETE",route)).status,404);
  assert.equal((await ask("POST",route+"/enabled",{on:false})).status,404);
  assert.equal(readFileSync(path.join(folder,"SKILL.md"),"utf8"),text);
  const imported=await ask("POST","kuvo/marketplace/skills/add-to-kuvo",{folder});
  assert.equal(imported.status,200,imported.text);
  assert.equal(readFileSync(path.join(folder,"SKILL.md"),"utf8"),text);
  assert.equal(readFileSync(path.join(box.home,"config/opencode/skills/project-test/SKILL.md"),"utf8"),text);
});

test("Marketplace's Restore never brings a skill back beside another tool's skill of its name", async t => {
  const { computer } = await bench(t);
  const box = await computer("SkillRestore");
  mkdirSync(path.join(box.home, "box"), { recursive: true });
  writeFileSync(path.join(box.home, "box/kuvo-settings-v1.json"), "{}\n");
  // A folder skill put in Recently Deleted, and another tool's skill of the same name.
  const entry = `notes-${Math.floor(Date.now() / 1000)}`;
  const away = path.join(box.home, "trash", "skills", entry);
  mkdirSync(away, { recursive: true });
  writeFileSync(path.join(away, "SKILL.md"), "---\nname: notes\ndescription: Take notes\n---\nWrite it down.\n");
  const account = box.env.HOME ?? box.env.USERPROFILE;
  const other = path.join(account, ".claude", "skills", "notes");
  mkdirSync(other, { recursive: true });
  writeFileSync(path.join(other, "SKILL.md"), "---\nname: notes\ndescription: Another tool's\n---\nIts own words.\n");
  // (OpenCode isn't running: the other is found in its folder, as the agents find it.)
  const ready = await box.start().ready();
  const restored = await request(ready, "POST", "kuvo/marketplace/skills/restore", { id: entry }, { "x-kuvo-from": "app" });
  assert.equal(restored.status, 409, restored.text);
  assert.equal(restored.json.message, "There’s a skill called notes in ~/.claude/skills, so this one can’t be restored under that name.");
  assert.ok(existsSync(path.join(away, "SKILL.md")), "It stays in Recently Deleted, to restore later.");
});

test("Marketplace never edits a folder skill that came from GitHub", async t => {
  const { computer } = await bench(t);
  const box = await computer("SkillEdit");
  mkdirSync(path.join(box.home, "box"), { recursive: true });
  writeFileSync(path.join(box.home, "box/kuvo-settings-v1.json"), "{}\n");
  const folder = path.join(box.home, "config", "opencode", "skills", "notes");
  mkdirSync(folder, { recursive: true });
  const text = "---\nname: notes\ndescription: Take notes\n---\nWrite it down.\n";
  writeFileSync(path.join(folder, "SKILL.md"), text);
  writeFileSync(path.join(folder, ".kuvo-source.json"), JSON.stringify({ repository: "someone/skills", path: "notes", commit: "0123456789abcdef0123456789abcdef01234567", ref: "main" }));
  const ready = await box.start().ready();
  const app = { "x-kuvo-from": "app" };
  const read = await request(ready, "GET", "kuvo/marketplace/skills/notes", undefined, app);
  assert.equal(read.status, 200, read.text);
  const edited = await request(ready, "PATCH", "kuvo/marketplace/skills/notes", { was: read.json.revision, description: "Other", instructions: "Other words." }, app);
  assert.equal(edited.status, 409, edited.text);
  // (Read above, it's in the shared library now, with its source.)
  assert.equal(edited.json.message, "Edit a copy of this skill or install an updated version.");
  assert.equal(readFileSync(path.join(folder, "SKILL.md"), "utf8"), text);
});

test("Remove from Library hides an item on the computer that keeps it", { timeout: 60000 }, async t => {
  const { computer, relay } = await bench(t);
  const studio = await computer("Studio"), lab = await computer("Lab");
  const { main } = seedPeerSetup(studio.home, relay.url, 1, 2);
  seedPeerSetup(lab.home, relay.url, 2, 2);
  const file = path.join(realpathSync(studio.home), "notes.txt");
  writeFileSync(file, "notes");
  const id = libId(file);
  seedLibrary(studio.home, [{ id, path: file, name: "notes.txt", kind: "document",
    type: "text/plain", how: "shown", session: "ses_notes", at: "2026-10-26T10:00:00.000Z" }]);
  const owner = studio.connect(await studio.start().ready());
  const record = await lab.start().ready();
  const client = lab.connect(record);
  await until(async () => {
    const list = await client("GET", "kuvo/library");
    return list.json?.items?.some(item => item.id === id && item.computer?.name === "Studio");
  }, "Lab never saw Studio's Library item.", 35000);
  const watch = Buffer.from(JSON.stringify({ library: "kuvo/setup/library/events" })).toString("base64url");
  const line = await openLine(record, "?watch=" + watch, "kuvo/line", { "x-kuvo-from": "app" }, 40000);
  t.after(() => line.close());
  const frames = line.frames();
  const shown = async present => {
    for (;;) {
      const { done, value } = await frames.next();
      assert.equal(done, false, "The Library line ended.");
      if (value?.t === "library" && value.d?.items?.some(item => item.id === id) === present) return;
    }
  };
  await shown(true);
  const removed = await client("POST", `kuvo/library/${id}/hide?computer=${main.key}`, { hidden: true }, { "x-kuvo-from": "mac" });
  assert.equal(removed.status, 200, removed.text);
  assert.equal(typeof removed.json.hidden, "number");
  const items = await owner("GET", "kuvo/library");
  assert.equal(items.status, 200, items.text);
  assert.ok(!items.json.items.some(item => item.id === id), "The item is still in Studio's Library");
  await until(async () => !(await client("GET", "kuvo/library")).json?.items?.some(item => item.id === id),
    "The removed item stayed in Lab's Library.");
  await shown(false);
  assert.equal(readFileSync(file, "utf8"), "notes");
});

test("an unreadable Library index never reclaims confirmed image copies", {timeout: 30000}, async t => {
  const {computer} = await bench(t);
  const box = await computer("Broken Library index");
  const library = path.join(box.home,"library");
  const images = path.join(library,"images");
  const bytes = Buffer.from("previously kept image");
  const kept = path.join(images, sha256(bytes)+".png");
  mkdirSync(images,{recursive:true});
  writeFileSync(kept,bytes);
  mkdirSync(path.join(library,"log.jsonl"));
  const ask = box.connect(await box.start().ready());
  // A direct item read distinguishes an unavailable local store from a missing item.
  const reply = await ask("GET","kuvo/library/"+libId(path.join(box.home,"original.png")));
  assert.equal(reply.status,503,"an unreadable index is not an empty Library");
  assert.deepEqual(readFileSync(kept),bytes);
});

// serve.json and a relay hello can both arrive before the resident serves peer reads. These
// scenarios exercise paging, not startup: wait for both residents to see the other computer.
async function waitForConnectedOutputPeers(ask, theirs, main, member) {
  for (const [here, peer] of [[ask, member], [theirs, main]]) {
    await until(async () => {
      const listed = await here("GET", "kuvo/computers");
      assert.equal(listed.status, 200, listed.text);
      return listed.json.computers.some(row => row.key === peer.key && row.reach === "connected");
    }, `${peer.name} was never listed as connected.`);
  }
}

// The outputs answer still pages all kinds by default. Asking for images must find them even
// behind a full page of newer documents, and merge the answer of the computer that made them.
test("recent pictures are not buried by newer documents on either computer", {timeout:60000}, async t => {
  const {computer, relay} = await bench(t);
  const a = await computer("PicturesA"), b = await computer("PicturesB");
  const {main, member} = seedPeerSetup(a.home, relay.url, 1, 2);
  seedPeerSetup(b.home, relay.url, 2, 2);
  const seed = (box, indexes, kind) => indexes.map(i => {
    const name = kind === "image" ? `picture-${i}.png` : `document-${i}.md`;
    const file = path.join(realpathSync(box.home), name);
    const at = new Date(Date.UTC(2026, 10, 20, 0, 0, i)).toISOString();
    return {a:{id:artId(file),path:file,name,kind,type:kind === "image" ? "image/png" : "text/markdown",
      where:{bots:[],sessions:["ses_pictures"],groups:[]},pinned:null,gone:null,updated:at},
      v:{n:1,at,by:{kind:"agent",session:"ses_pictures"},via:["write"],status:"added",edits:1,size:5,hash:null,kept:false}};
  });
  seedArtifacts(a.home, [...seed(a,[0,2,4],"image"), ...seed(a,Array.from({length:300},(_,i)=>i+10),"document")]);
  const remotePictures = seed(b,[1,3],"image");
  remotePictures[0].a.kind = "download";
  seedArtifacts(b.home, [...remotePictures, ...seed(b,Array.from({length:300},(_,i)=>i+310),"document")]);
  const ask = a.connect(await a.start().ready());
  const theirs = b.connect(await b.start().ready());
  await waitForConnectedOutputPeers(ask, theirs, main, member);
  const route = "kuvo/setup/outputs?session=ses_pictures";
  const mixed = await until(async () => {
    const res = await ask("GET", route);
    return res.json?.artifacts?.some(row => row.name === "document-609.md") && res.json;
  }, "The other computer's documents never arrived.");
  assert.equal(mixed.artifacts.length, 200);
  assert.equal(mixed.total,605);
  assert.equal(mixed.imageTotal,5);
  assert.ok(mixed.next);
  assert.ok(mixed.artifacts.every(row=>row.kind==="document"));
  assert.deepEqual((await ask("GET", route+"&limit=2")).json, mixed, "no kind retains the usual 200-row page");
  const pinned = await ask("POST", `kuvo/artifacts/${artId(path.join(realpathSync(a.home),"picture-0.png"))}/pin`, {pinned:true});
  assert.equal(pinned.status,200,pinned.text);
  const pics = await ask("GET", route+"&kind=picture");
  assert.equal(pics.status,200,pics.text);
  assert.deepEqual(pics.json.artifacts.map(row=>row.name), [4,3,2,1,0].map(i=>`picture-${i}.png`));
  assert.equal(pics.json.next,null);
  assert.equal(pics.json.total,5);
  assert.equal(pics.json.imageTotal,5);
  const watch = Buffer.from(JSON.stringify({pictures:"kuvo/setup/outputs/events?session=ses_pictures&kind=picture"})).toString("base64url");
  const line = await ask("GET", `kuvo/line?once=1&watch=${watch}`);
  assert.equal(line.status,200,line.text);
  const followed = line.text.trim().split("\n").map(s=>JSON.parse(s)).find(f=>f.t==="pictures").d;
  assert.deepEqual(followed.artifacts, pics.json.artifacts);
  assert.equal(followed.total,5);
  assert.equal(followed.imageTotal,5);
  const limited = await ask("GET", route+"&kind=picture&limit=2");
  assert.deepEqual(limited.json.artifacts.map(row=>row.name), ["picture-4.png","picture-3.png"]);
  const next = await ask("GET", route+"&kind=picture&limit=2&before="+encodeURIComponent(limited.json.next));
  assert.deepEqual(next.json.artifacts.map(row=>row.name), ["picture-2.png","picture-1.png"]);
});

// Use the previous Rust executable for the older computer, not a mock of its output route.
test("recent pictures include matching rows from an older computer's page", {
  timeout:60000, skip:!process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN
}, async t => {
  const {computer, relay} = await bench(t);
  const a = await computer("PicturesNew");
  const b = await computer("PicturesOld", boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN));
  const {main, member} = seedPeerSetup(a.home, relay.url, 1, 2);
  seedPeerSetup(b.home, relay.url, 2, 2);
  const seed = (box, name, kind, second) => {
    const file = path.join(realpathSync(box.home), name);
    const at = new Date(Date.UTC(2026,10,20,0,0,second)).toISOString();
    return {a:{id:artId(file),path:file,name,kind,type:kind==="image"?"image/png":"text/markdown",
      where:{bots:[],sessions:["ses_pictures"],groups:[]},pinned:null,gone:null,updated:at},
      v:{n:1,at,by:{kind:"agent",session:"ses_pictures"},via:["write"],status:"added",edits:1,size:5,hash:null,kept:false}};
  };
  seedArtifacts(a.home,[seed(a,"new.png","image",1)]);
  seedArtifacts(b.home,[seed(b,"old.png","image",2),
    ...Array.from({length:250},(_,i)=>seed(b,`notes-${i}.md`,"document",i+3))]);
  const ask = a.connect(await a.start().ready());
  const old = b.connect(await b.start().ready());
  if ((await old("GET","kuvo/info")).json.features.includes("outputs.kind")) return t.skip("The previous executable already supports the kind filter.");
  await waitForConnectedOutputPeers(ask, old, main, member);
  const route = "kuvo/setup/outputs?session=ses_pictures";
  await until(async () => (await ask("GET",route)).json?.artifacts?.some(row=>row.name==="notes-249.md"),"The older page never arrived.");
  const pics = await ask("GET",route+"&kind=picture");
  assert.equal(pics.status,200,pics.text);
  assert.deepEqual(pics.json.artifacts.map(row=>row.name),["old.png","new.png"]);
  assert.equal(pics.json.next,null);
  assert.equal(pics.json.total,2);
  assert.equal(pics.json.imageTotal,2);
});

test("conversation outputs count and page past hundreds of pasted pictures", {timeout:60000}, async t => {
  const {computer} = await bench(t,{agents:true});
  const box = await computer("Long outputs");
  box.agents.seed("ses_long",{directory:box.home});
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aXioAAAAASUVORK5CYII=","base64");
  const folder = path.join(box.home, "attachments", "ses_long");
  for (let i=0; i<305; i++) {
    const dir = path.join(folder, "paste-"+i);
    mkdirSync(dir, {recursive:true});
    writeFileSync(path.join(dir,"picture.png"), Buffer.concat([png,Buffer.from(String(i))]));
  }
  const file = path.join(realpathSync(box.home),"agent.png");
  const at = "2026-11-20T00:00:00.000Z";
  seedArtifacts(box.home,[{a:{id:artId(file),path:file,name:"agent.png",kind:"image",type:"image/png",
    where:{bots:[],sessions:["ses_long"],groups:[]},pinned:null,gone:null,updated:at},
    v:{n:1,at,by:{kind:"agent",session:"ses_long"},via:["write"],status:"added",edits:1,size:5,hash:null,kept:false}}]);
  const record = await box.start().ready();
  const ask = box.connect(record);
  const route = "kuvo/setup/outputs?session=ses_long&kind=picture";
  const seen = new Set();
  let next;
  do {
    const reply = await ask("GET",route+(next?"&before="+encodeURIComponent(next):""));
    assert.equal(reply.status,200,reply.text);
    assert.equal(reply.json.total,306);
    assert.equal(reply.json.imageTotal,306);
    for (const row of reply.json.artifacts) {
      assert.ok(!seen.has(row.id));
      seen.add(row.id);
    }
    next = reply.json.next;
  } while(next);
  assert.equal(seen.size,306);
  const original = path.join(folder,"paste-0","picture.png");
  const bytes = await ask("GET", "kuvo/artifacts/"+artId(original)+"/versions/1");
  assert.equal(bytes.status,200);
  assert.deepEqual(bytes.bytes,readFileSync(original));
  const watch = Buffer.from(JSON.stringify({pictures:route.replace("outputs?", "outputs/events?")})).toString("base64url");
  const line = await openLine(record,"?watch="+watch,"kuvo/line",{"x-kuvo-from":"app"},35000);
  t.after(()=>line.close());
  const frames = line.frames();
  const waitFor = async total => {
    for (;;) {
      const {value,done} = await frames.next();
      assert.ok(!done,"Outputs follow stopped early");
      if (value?.t==="pictures" && value.d?.imageTotal===total) {
        assert.equal(value.d.total,total);
        return value.d;
      }
    }
  };
  await waitFor(306);
  // A nested attachment appears while the view is open, without a tool write.
  const added = path.join(folder,"paste-new","new.png");
  mkdirSync(path.dirname(added),{recursive:true});
  writeFileSync(added,png);
  const refreshed = await waitFor(307);
  assert.ok(refreshed.artifacts.some(row=>row.path===added));
});
