// Run on macOS. Use the release's Sparkle tools and test keys, with a folder standing in for GitHub.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { plan, staged } from "./release-lanes.mjs";
import { newerVersion } from "./release-version.mjs";

test("0.7.2 and beta.1 read Latest through the last beta and the stable release", t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-sparkle-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const keys = path.join(root, "keys"), site = path.join(root, "site");
  const address = "http://127.0.0.1:8795";
  const run = (script, ...args) => execFileSync("scripts/" + script, args, {
    cwd: fileURLToPath(new URL("../", import.meta.url)), encoding: "utf8", env, stdio: "pipe",
  });
  const env = { HOME: root, PATH: process.env.PATH, BUILD_HOME: root };
  run("release.sh", "test-keys", keys, address);
  env.SPARKLE_PRIVATE_KEY = fs.readFileSync(path.join(keys, "sparkle.seed"), "utf8");
  const key = fs.readFileSync(path.join(keys, "release.pem"));
  const testKeys = JSON.parse(fs.readFileSync(path.join(keys, "keys.json")));
  const feed = version => {
    const name = ["0.7.2", "0.8.0-beta.1"].includes(version) ? "KuvoCode.dmg" : "Kuvo.dmg";
    const dmg = path.join(root, name);
    fs.writeFileSync(dmg, version);
    return run("appcast.sh", version, dmg, address + "/download/v" + version + "/" + name);
  };
  const publish = version => {
    const stage = path.join(root, "test-releases", version), dir = path.join(stage, "release");
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(stage, "meta.json"), JSON.stringify({ test: true, testKeys }));
    const released = "2026-12-19T00:00:00Z";
    const bytes = Buffer.from(JSON.stringify({ version, kuvo: "box/1", released, switchAt: released }));
    const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), key);
    const record = JSON.stringify({ manifest: bytes.toString("base64"), signature: signature.toString("base64"), key: testKeys.release });
    const xml = feed(version);
    for (const { name } of plan(version, []).channel) {
      if (name === "boxes-current.json") continue;
      const data = name.startsWith("appcast") ? xml : name.startsWith("boxes") ? record : version;
      fs.writeFileSync(path.join(dir, name), data, { mode: name === "install.sh" || name.endsWith(".exe") ? 0o755 : 0o644 });
    }
    fs.writeFileSync(path.join(dir, staged(version).boxes), record);
    const list = fs.readdirSync(dir).filter(name => name !== "boxes.json").map(name => {
      const data = fs.readFileSync(path.join(dir, name));
      return crypto.createHash("sha256").update(data).digest("hex") + "  " + data.length + "  " + name + "\n";
    });
    fs.writeFileSync(path.join(dir, "files.txt"), list.join(""));
    run("release.sh", "site", version, "--test", keys, site);
    return xml;
  };

  const latest = path.join(site, "latest/download/appcast.xml");
  const channel = path.join(site, "download/beta/appcast.xml");
  const items = xml => xml.match(/<item>[\s\S]*?<\/item>/g);
  const read = file => fs.readFileSync(file, "utf8");
  const offer = (file, installed, betas) => {
    for (const item of items(read(file))) {
      if (item.includes("<sparkle:channel>beta</sparkle:channel>") && !betas) continue;
      const version = item.match(/<sparkle:shortVersionString>([^<]+)/)[1];
      assert.ok(item.includes("<sparkle:version>" + version.replace("-beta.", "b") + "</sparkle:version>"));
      assert.ok(item.includes("<sparkle:minimumSystemVersion>26.0</sparkle:minimumSystemVersion>"));
      if (newerVersion(version, installed)) return version;
    }
  };
  fs.mkdirSync(path.dirname(latest), { recursive: true });
  const stable = feed("0.7.2");
  fs.writeFileSync(latest, stable.replace("<item>", items(feed("0.8.0-beta.1"))[0] + "\n    <item>"));
  for (const beta of ["0.8.0-beta.100", "0.8.0-beta.101"]) {
    const xml = publish(beta);
    for (const installed of ["0.7.2", "0.8.0-beta.1"]) assert.equal(offer(latest, installed, true), beta);
    assert.equal(offer(latest, "0.7.2", false), undefined);
    assert.equal(offer(latest, "0.7.1", false), "0.7.2");
    assert.deepEqual(items(read(latest)), [...items(xml), ...items(stable)]);
    assert.equal(read(channel), xml);
  }
  const current = read(latest);
  const retry = () => run("release.sh", "site", "0.8.0-beta.100", "--test", keys, site);
  assert.throws(retry, /newest beta/);
  assert.equal(read(latest), current);
  const stone = publish("0.8.0");
  assert.throws(retry, /Latest must offer/);
  const url = new URL(stone.match(/<enclosure url="([^"]+)"/)[1]);
  assert.equal(url.pathname, "/download/v0.8.0/Kuvo.dmg");
  assert.equal(read(path.join(site, url.pathname)), "0.8.0");
  assert.equal(read(path.join(site, "download/v0.8.0/KuvoCode.dmg")), "0.8.0");
  for (const file of [latest, channel]) {
    assert.equal(read(file), stone);
    for (const installed of ["0.7.0", "0.7.1", "0.7.2", "0.8.0-beta.1", "0.8.0-beta.49", "0.8.0-beta.103"]) {
      for (const betas of [false, true]) assert.equal(offer(file, installed, betas), "0.8.0");
    }
  }
});
