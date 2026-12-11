// The update safety copy stays; the daily backup service is retired.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, readJSON, scratch, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

test("the before-Rust backup preserves work beside a Unix route socket", async t => {
  const binary = boxBinary();
  if (process.platform === "win32") return t.skip("Uses the Rust Unix switch backup.");
  const root = fs.realpathSync(scratch());
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const route = path.join(home, "run/route");
  const socket = path.join(route, "ssh");
  const kept = path.join(home, "backups/before-rust");
  const notes = "work saved before the switch";
  write(path.join(home, "folder-version.json"), '{"version":23}\n');
  write(path.join(home, "workspace/notes.txt"), notes);
  write(path.join(route, "receipt.json"), '{"saved":true}');
  const server = createServer();
  try {
    server.listen(socket);
    await once(server, "listening");
    const result = spawnSync(binary.file, ["preserve-before-rust"], {
      cwd: home, env: { ...env, KUVO_HOME: home }, encoding: "utf8", timeout: 15000,
    });
    assert.equal(result.status, 0, result.error?.message ?? result.stdout + result.stderr);
    assert.equal(fs.readFileSync(path.join(kept, "workspace/notes.txt"), "utf8"), notes);
    assert.deepEqual(readJSON(path.join(kept, "run/route/receipt.json")), { saved: true });
    assert.equal(fs.existsSync(path.join(kept, "run/route/ssh")), false);
    assert.equal(fs.lstatSync(socket).isSocket(), true);
  } finally {
    await new Promise(resolve => server.close(resolve));
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("a computer leaves its old backup files alone and does not offer daily backups", async t => {
  const { computer } = await bench(t);
  const box = await computer("Old backups");
  const kept = path.join(box.home, "backup", "old-point.fixture");
  const config = path.join(box.home, "backup", "configuration.json");
  write(kept, "synthetic old backup");
  write(config, '{"version":1,"enabled":true,"source":"old"}');
  const ask = box.connect(await box.start().ready());
  const info = await ask("GET", "kuvo/info");
  assert.equal(info.status, 200);
  for (const feature of ["box.backups", "box.backups.relay", "box.backups.status", "vault.backup"]) {
    assert.ok(!info.json.features.includes(feature), feature);
  }
  assert.ok(info.json.features.includes("vault.export"));
  const app = {"x-kuvo-from":"app"};
  for (const [method, route] of [
    ["GET","kuvo/box/backups/status"], ["GET","kuvo/box/backups"], ["POST","kuvo/box/backups/now"],
    ["POST","kuvo/box/backups/restore"], ["POST","kuvo/box/backups/erase"],
    ["POST","kuvo/box/backups/vault"], ["POST","kuvo/box/backups/vault/import"],
    ["POST","kuvo/vault/backup"], ["POST","kuvo/vault/backup/open"],
    ["POST","kuvo/vault/backup/restore"], ["POST","kuvo/vault/backup/forget"],
  ]) {
    const answer = await ask(method, route, method === "POST" ? {} : undefined, app);
    assert.equal(answer.status, 404, route + ": " + answer.text);
  }
  assert.equal(fs.readFileSync(kept,"utf8"),"synthetic old backup");
  assert.equal(fs.readFileSync(config,"utf8"),'{"version":1,"enabled":true,"source":"old"}');
});
