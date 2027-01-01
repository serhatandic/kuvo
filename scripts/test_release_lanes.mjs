// The publication rule of the two feeds (scripts/release-lanes.mjs, docs/releases.md "Two feeds"):
// what each release puts where, and that no tag is called whole, nor published, short of a file or
// with a frozen feed that isn't 0.8.0's pinned one.
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { faults, section } from "./release-notes.mjs";
import { spawnSync } from "node:child_process";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { lane, plan, requires, STOPS, staged, stagedCopies, incomplete, isPinned } from "./release-lanes.mjs";
import { expected, stopsThere } from "./release-check.mjs";
import { newerVersion } from "./release-version.mjs";

const repo = fileURLToPath(new URL("../", import.meta.url));
const sha = data => crypto.createHash("sha256").update(data).digest("hex");
const names = entries => entries.map(entry => entry.name);
const folder = t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kuvo-lanes-test-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  return root;
};
const lanes = (args, { input = "", gateway } = {}) => spawnSync(process.execPath, ["scripts/release-lanes.mjs", ...args],
  { cwd: repo, input, encoding: "utf8", env: { PATH: process.env.PATH, ...(gateway ? { RELEASE_GATEWAY: gateway } : {}) } });

test("each release is before 0.8.0, 0.8.0 itself, or after it, and is staged under its lane's names", () => {
  assert.equal(lane("0.7.2-beta.4"), "before");
  assert.equal(lane("0.8.0-beta.66"), "before");
  assert.equal(lane("0.8.0"), "stone");
  assert.equal(lane("0.8.1-beta.1"), "after");
  assert.equal(lane("0.9.0"), "after");
  assert.throws(() => lane("0.8.1-rc.1"));
  assert.deepEqual(staged("0.8.0-beta.66"), { appcast: "appcast.xml", boxes: "boxes.json" });
  assert.deepEqual(staged("0.8.1"), { appcast: "appcast-current.xml", boxes: "boxes-release.json" });
  assert.deepEqual(stagedCopies("0.8.0"), [["KuvoCode.dmg", "Kuvo.dmg"], ["appcast-current.xml", "appcast.xml"], ["boxes-release.json", "boxes.json"]]);
  // (What the build checks it staged: after 0.8.0, never the frozen names, which are 0.8.0's.)
  const after = expected("0.8.1", "0.8.0-beta.49");
  assert.equal(after.length, 22);
  assert.equal(plan("0.8.1", after.filter(name => name !== "files.txt")).own.length, 25);
  assert.ok(!after.includes("box-0.8.1.tar.gz") && !after.includes("box-0.8.0-beta.49.tar.gz"));
  assert.ok(after.includes("box-0.8.1-aarch64-apple-darwin.tar.gz"));
  for (const obsolete of ["box-0.8.1.tar.gz", "box-0.8.0-beta.49.tar.gz"]) {
    assert.throws(() => plan("0.8.1", [obsolete]), /obsolete/);
  }
  assert.ok(after.includes("appcast-current.xml") && after.includes("boxes-release.json"));
  assert.ok(!after.includes("appcast.xml") && !after.includes("boxes.json"));
  assert.ok(expected("0.8.0").includes("boxes-release.json") && expected("0.8.0").includes("appcast.xml"));
});

test("0.7.2, beta.49 and beta.103 find the disk images offered by their Mac feeds", t => {
  const root = folder(t);
  const version = "0.8.0";
  const release = plan(version, expected(version).filter(name => !["files.txt", "boxes.json"].includes(name)));
  const staged = new Map([["Kuvo.dmg", "the stapled image"]]);
  // Let the real appcast writer use a stand-in for Sparkle’s Mac signing tool.
  const scripts = path.join(root, "scripts");
  fs.mkdirSync(scripts);
  for (const file of ["appcast.sh", "build-version.sh"]) {
    fs.copyFileSync(path.join(repo, "scripts", file), path.join(scripts, file));
  }
  const sparkle = path.join(root, "sparkle");
  fs.mkdirSync(sparkle);
  fs.writeFileSync(path.join(scripts, "sparkle.sh"), '#!/bin/sh\necho "$HOME/sparkle"\n', { mode: 0o755 });
  fs.mkdirSync(path.join(sparkle, "bin"));
  fs.writeFileSync(path.join(sparkle, "bin/sign_update"), `#!/bin/sh
echo 'sparkle:edSignature="fixture" length="17"'
`, { mode: 0o755 });
  const addr = "https://example.test/releases";
  const appcast = (url, offered, bytes) => {
    const image = path.join(root, path.basename(url));
    fs.writeFileSync(image, bytes);
    const feed = spawnSync("scripts/appcast.sh", [offered, image, url],
      { cwd: root, encoding: "utf8", env: { HOME: root, PATH: process.env.PATH } });
    assert.equal(feed.status, 0, feed.stderr);
    return feed.stdout;
  };
  staged.set("appcast.xml", appcast(addr + "/download/v0.8.0/Kuvo.dmg", version, staged.get("Kuvo.dmg")));
  for (const [copy, source] of stagedCopies(version)) staged.set(copy, staged.get(source));
  const site = new Map();
  for (const [prefix, files] of [["latest/download", release.own], ["download/v0.8.0", release.own], ["download/beta", release.channel]]) {
    for (const { name, from } of files) site.set(addr + "/" + prefix + "/" + name, staged.get(from.staged));
    assert.equal(site.get(addr + "/" + prefix + "/KuvoCode.dmg"), "the stapled image", prefix);
  }
  // The private appcast stays on a beta and offers it to everyone. The one-time handover
  // changes boxes.json alone. A Mac on the public beta then reads the beta tag.
  const privateImage = "https://private.example.test/Kuvo-0.8.0-beta.60.dmg";
  const privateFeed = appcast(privateImage, "0.8.0-beta.60", "the private image").replace(/^.*<sparkle:(channel|fullReleaseNotesLink)>.*$/gm, "");
  site.set(privateImage, "the private image");
  for (const [installed, xml] of [
    ["0.7.2", site.get(addr + "/latest/download/appcast.xml")],
    ["0.8.0-beta.49", privateFeed],
    ["0.8.0-beta.103", site.get(addr + "/download/beta/appcast.xml")],
  ]) {
    assert.match(xml, /<title>Kuvo<\/title>/);
    assert.ok(newerVersion(xml.match(/<sparkle:shortVersionString>([^<]+)/)[1], installed));
    assert.ok(!xml.includes("<sparkle:channel>"));
    const url = xml.match(/<enclosure url="([^"]+)/)[1];
    assert.equal(site.get(url), xml === privateFeed ? "the private image" : "the stapled image", installed);
  }
});

test("a release requires the last stop before it", () => {
  for (const version of ["0.7.2", "0.8.0-beta.66", "0.8.0"]) assert.equal(requires(version), undefined);
  assert.equal(requires("0.8.1-beta.1"), "0.8.0");
  const stops = ["0.8.0", "0.9.0", "1.2.0"];
  for (const [version, stop] of [["0.8.7", "0.8.0"], ["0.9.0-beta.2", "0.8.0"], ["0.9.0", "0.8.0"], ["0.9.1", "0.9.0"], ["1.2.0", "0.9.0"], ["2.0.0", "1.2.0"]]) {
    assert.equal(requires(version, stops), stop, version);
  }
  for (const wrong of [[], ["0.9.0"], ["0.8.0", "0.9.0-beta.1"], ["0.8.0", "1.2.0", "0.9.0"], ["0.8.0", "0.8.0"]]) assert.throws(() => requires("2.0.0", wrong));
  assert.throws(() => requires("0.9"));
  // A repaired stop requires what the one it repairs did: where that one failed it's never taken.
  const all = [...stops, "1.2.1", "1.2.2"], repairs = { "1.2.1": "1.2.0", "1.2.2": "1.2.1" };
  for (const [version, stop] of [["1.2.0", "0.9.0"], ["1.2.1-beta.1", "0.9.0"], ["1.2.1", "0.9.0"], ["1.2.2", "0.9.0"], ["1.2.3", "1.2.2"]]) {
    assert.equal(requires(version, all, repairs), stop, version);
  }
  assert.equal(requires("1.2.1", stops, { "1.2.1": "1.2.0" }), "0.9.0", "before it's a stop itself");
  for (const wrong of [{ "0.8.1": "0.8.0" }, { "1.3.0": "1.1.0" }, { "0.9.0": "1.2.0" }, { "1.3.0-beta.1": "1.2.0" }]) assert.throws(() => requires("2.0.0", all, wrong));
  assert.equal(STOPS[0], "0.8.0");
});

test("every stop on the way to a release is there before it's published", async () => {
  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const key = publicKey.export({ type: "spki", format: "der" }).subarray(-32).toString("base64");
  const record = (version, requires) => {
    const manifest = Buffer.from(JSON.stringify({ kuvo: "box/2", version, requires }));
    const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), manifest]), privateKey);
    return JSON.stringify({ key, manifest: manifest.toString("base64"), signature: signature.toString("base64") });
  };
  const files = {};
  const { createServer } = await import("node:http");
  const server = createServer((request, response) => {
    const file = files[request.url];
    response.statusCode = file ? 200 : 404;
    response.end(file);
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  const there = (version, stops) => stopsThere(`http://127.0.0.1:${server.address().port}`, version, [key], stops);
  const stops = ["0.8.0", "0.9.0", "1.2.0"];
  try {
    assert.ok(await there("0.9.0", stops), "0.8.0 has its pins");
    files["/download/v1.2.0/boxes-release.json"] = record("1.2.0", "0.9.0");
    files["/download/v0.9.0/boxes-release.json"] = record("0.9.0", "0.8.0");
    assert.ok(await there("2.0.0", stops));
    files["/download/v0.9.0/boxes-release.json"] = record("0.9.1", "0.8.0");
    assert.ok(!await there("2.0.0", stops), "another release");
    files["/download/v0.9.0/boxes-release.json"] = record("0.9.0", "0.8.0").replace(/"signature":"..../, '"signature":"AAAA');
    assert.ok(!await there("2.0.0", stops), "not signed");
    delete files["/download/v0.9.0/boxes-release.json"];
    assert.ok(!await there("2.0.0", stops), "not there");
  } finally {
    server.close();
  }
});

test("a beta before 0.8.0 publishes as betas always have; no stable release comes before 0.8.0", () => {
  const beta = plan("0.8.0-beta.66", ["Kuvo.dmg", "KuvoCode.dmg", "appcast.xml"]);
  assert.deepEqual(names(beta.channel), ["Kuvo.dmg", "KuvoCode.dmg", "KuvoSetup-x64.exe", "KuvoSetup-arm64.exe", "appcast.xml", "boxes.json", "install.ps1", "install.sh"]);
  assert.deepEqual(beta.channel.find(entry => entry.name === "boxes.json").from, { scheduled: "boxes.json" });
  assert.deepEqual(names(beta.own), ["Kuvo.dmg", "KuvoCode.dmg", "appcast.xml", "files.txt", "boxes.json"]);
  // A computer repairing this beta needs its own signed record even after the channel moves on.
  assert.deepEqual(beta.own.find(entry => entry.name === "boxes.json"), beta.channel.find(entry => entry.name === "boxes.json"));
  assert.equal(beta.latest, false);
  assert.throws(() => plan("0.7.9", []), /only betas/);
});

test("0.8.0 puts the same feed under both names, on its own tag too, as it becomes Latest", () => {
  const stone = plan("0.8.0", ["appcast.xml", "appcast-current.xml", "boxes-release.json"]);
  assert.deepEqual(names(stone.channel), ["Kuvo.dmg", "KuvoCode.dmg", "KuvoSetup-x64.exe", "KuvoSetup-arm64.exe", "appcast.xml", "boxes.json",
    "appcast-current.xml", "boxes-current.json", "install.ps1", "install.sh"]);
  const from = name => stone.channel.find(entry => entry.name === name).from;
  assert.deepEqual(from("boxes.json"), from("boxes-current.json"));
  assert.deepEqual(from("appcast-current.xml"), { staged: "appcast.xml" });
  assert.deepEqual(names(stone.own), ["appcast.xml", "appcast-current.xml", "boxes-release.json", "files.txt", "boxes.json", "boxes-current.json"]);
  assert.equal(stone.latest, true);
});

test("after 0.8.0, every release carries 0.8.0's frozen feeds and only its live ones are its own", () => {
  const listed = ["Kuvo.dmg", "KuvoCode.dmg", "appcast-current.xml", "boxes-release.json"];
  const beta = plan("0.8.1-beta.1", listed);
  assert.deepEqual(names(beta.channel), ["Kuvo.dmg", "KuvoCode.dmg", "KuvoSetup-x64.exe", "KuvoSetup-arm64.exe", "appcast.xml", "boxes.json",
    "appcast-current.xml", "boxes-current.json", "install.ps1", "install.sh"]);
  for (const name of ["appcast.xml", "boxes.json"]) assert.deepEqual(beta.channel.find(entry => entry.name === name).from, { gateway: name });
  assert.deepEqual(beta.channel.find(entry => entry.name === "boxes-current.json").from, { scheduled: "boxes-release.json" });
  assert.deepEqual(names(beta.own), [...listed, "files.txt"]);
  // (A stable one becomes Latest: latest/download/appcast.xml and boxes.json stay 0.8.0's through it.)
  const stable = plan("0.8.1", listed);
  assert.deepEqual(names(stable.own), [...listed, "files.txt", "appcast.xml", "boxes.json", "boxes-current.json"]);
  for (const name of ["appcast.xml", "boxes.json"]) assert.deepEqual(stable.own.find(entry => entry.name === name).from, { gateway: name });
  assert.equal(stable.latest, true);
});

test("a tag isn't whole without each file, its bytes, and 0.8.0's pinned feeds", () => {
  const files = plan("0.8.1-beta.1", ["Kuvo.dmg", "KuvoCode.dmg"]).channel;
  const frozen = { "appcast.xml": "a".repeat(64), "boxes.json": "b".repeat(64) };
  const pins = { "appcast.xml": { sha256: frozen["appcast.xml"], size: 10 }, "boxes.json": { sha256: frozen["boxes.json"], size: 10 } };
  const want = Object.fromEntries(names(files).map(name => [name, { sha256: frozen[name] ?? sha(name), size: 10 }]));
  const have = Object.fromEntries(Object.entries(want).map(([name, file]) => [name, { ...file, state: "uploaded" }]));
  assert.deepEqual(incomplete(files, have, want, pins), []);
  const { "install.sh": _, ...short } = have;
  assert.deepEqual(incomplete(files, short, want, pins), ["No install.sh."]);
  assert.deepEqual(incomplete(files, { ...have, "boxes-current.json": { ...have["boxes-current.json"], sha256: "c".repeat(64) } }, want, pins),
    ["boxes-current.json isn't the file it should be."]);
  // (A frozen feed that's another one: the computers before 0.8.0 would be offered what it names.)
  const otherWant = { ...want, "boxes.json": { sha256: "d".repeat(64), size: 10 } };
  const otherHave = { ...have, "boxes.json": { sha256: "d".repeat(64), size: 10, state: "uploaded" } };
  assert.deepEqual(incomplete(files, otherHave, otherWant, pins), ["boxes.json isn't 0.8.0's pinned one.", "boxes.json on the tag isn't 0.8.0's pinned one."]);
  // (Before 0.8.0 is published and pinned, nothing after it is.)
  assert.equal(incomplete(files, have, want, undefined).length, 2);
  // Failing closed: a planned file not here to compare, one whose SHA-256 GitHub didn't give, another
  // size, an upload not finished; and a frozen file on the tag that isn't pinned, though none is here.
  const { "Kuvo.dmg": __, ...missing } = want;
  assert.deepEqual(incomplete(files, have, missing, pins), ["Kuvo.dmg isn't here to compare with."]);
  assert.deepEqual(incomplete(files, { ...have, "install.sh": { ...have["install.sh"], sha256: "-" } }, want, pins), ["install.sh's SHA-256 isn't known."]);
  assert.deepEqual(incomplete(files, { ...have, "install.sh": { ...have["install.sh"], size: 11 } }, want, pins), ["install.sh isn't the file it should be."]);
  assert.deepEqual(incomplete(files, { ...have, "install.sh": { ...have["install.sh"], state: "starter" } }, want, pins), ["install.sh isn't uploaded whole (starter)."]);
  const { "boxes.json": ___, ...noFrozen } = want;
  assert.deepEqual(incomplete(files, { ...have, "boxes.json": { sha256: "e".repeat(64), size: 10, state: "uploaded" } }, noFrozen, pins),
    ["boxes.json on the tag isn't 0.8.0's pinned one.", "boxes.json isn't here to compare with."]);
  assert.ok(isPinned(Buffer.from("0123456789"), "appcast.xml", { "appcast.xml": { sha256: sha("0123456789"), size: 10 } }));
  assert.ok(!isPinned(Buffer.from("0123456789"), "appcast.xml", { "appcast.xml": { sha256: sha("0123456789"), size: 11 } }));
  assert.ok(!isPinned(Buffer.from("x"), "boxes.json", undefined));
});

test("publishing reads the tag's list as gh gives it, and refuses a tag short of a file or with another frozen feed", t => {
  const root = folder(t);
  const out = path.join(root, "out");
  fs.mkdirSync(out);
  const planned = plan("0.8.1-beta.1", []);
  fs.writeFileSync(path.join(root, "plan.json"), JSON.stringify(planned));
  for (const name of names(planned.channel)) fs.writeFileSync(path.join(out, name), `${name} of 0.8.1-beta.1`);
  // 0.8.0's feeds, pinned as `pins` writes them once 0.8.0 is published.
  const pinned = lanes(["pins", path.join(out, "appcast.xml"), path.join(out, "boxes.json")]);
  assert.equal(pinned.status, 0, pinned.stderr);
  const gateway = path.join(root, "release-gateway.json");
  fs.writeFileSync(gateway, pinned.stdout);
  assert.equal(lanes(["pinned", path.join(out, "boxes.json"), "boxes.json"], { gateway }).status, 0);
  assert.equal(lanes(["pinned", path.join(out, "install.sh"), "boxes.json"], { gateway }).status, 1);
  const listing = (except, change = line => line) => names(planned.channel).filter(name => name !== except)
    .map((name, i) => change(`${name} ${fs.statSync(path.join(out, name)).size} ${sha(fs.readFileSync(path.join(out, name)))} ${100 + i} uploaded`)).join("\n");
  const whole = (input, pins = gateway) => lanes(["whole", path.join(root, "plan.json"), "channel", out], { input, gateway: pins });
  assert.equal(whole(listing()).status, 0, whole(listing()).stderr);
  const stale = lanes(["whole", path.join(root, "plan.json"), "own", out],
    { input: `box-0.8.0-beta.49.tar.gz 1 ${sha("x")} 112 uploaded\n`, gateway });
  assert.match(stale.stderr, /obsolete/);
  const short = whole(listing("install.sh"));
  assert.equal(short.status, 1);
  assert.match(short.stderr, /No install\.sh\./);
  // (Failing closed: a SHA-256 GitHub didn't give, an upload GitHub hasn't finished, another size.)
  assert.match(whole(listing(undefined, line => line.startsWith("install.sh ") ? line.replace(/ [0-9a-f]{64} /, " - ") : line)).stderr, /install\.sh's SHA-256 isn't known/);
  assert.match(whole(listing(undefined, line => line.replace(/ uploaded$/, " starter"))).stderr, /isn't uploaded whole \(starter\)/);
  assert.match(whole(listing(undefined, line => line.startsWith("install.sh ") ? line.replace(/^install\.sh \d+/, "install.sh 1") : line)).stderr, /install\.sh isn't the file it should be/);
  // (A planned file that isn't here to compare with.)
  fs.renameSync(path.join(out, "Kuvo.dmg"), path.join(root, "Kuvo.dmg"));
  assert.match(whole(listing("Kuvo.dmg")).stderr, /Kuvo\.dmg isn't here to compare with/);
  fs.renameSync(path.join(root, "Kuvo.dmg"), path.join(out, "Kuvo.dmg"));
  // (The frozen feed there is another: the pins say which 0.8.0's is.)
  fs.writeFileSync(path.join(out, "boxes.json"), "another release's feed");
  const other = whole(listing());
  assert.equal(other.status, 1);
  assert.match(other.stderr, /boxes\.json isn't 0\.8\.0's pinned one/);
  // (No pins yet: a test release's file that isn't there, as the checkout's has none.)
  const unpinned = whole(listing(), path.join(root, "none.json"));
  assert.equal(unpinned.status, 1);
  assert.match(unpinned.stderr, /isn't pinned yet/);
  const checkout = JSON.parse(fs.readFileSync(path.join(repo, "scripts/release-gateway.json"), "utf8"));
  assert.equal(checkout.version, "0.8.0");
});
// (That a release after 0.8.0 is signed box/2, requiring 0.8.0: scripts/test_rust_packs.mjs.)

test("a public commit may have different history only when its tree matches the build and its tag agrees", t => {
  const dir = folder(t);
  const build = spawnSync("git", ["rev-parse", "HEAD"], { cwd: repo, encoding: "utf8" }).stdout.trim();
  const tree = spawnSync("git", ["rev-parse", "HEAD^{tree}"], { cwd: repo, encoding: "utf8" }).stdout.trim();
  const target = "c".repeat(40), other = "a".repeat(40);
  const version = "0.8.0-beta.100";
  const gh = path.join(dir, "gh");
  fs.writeFileSync(gh, `#!/bin/sh
case "$1 $2" in
  "api repos/example/kuvo/commits/${target}"|"api repos/example/kuvo/commits/main") echo "$COMMIT" ;;
  "api repos/example/kuvo/git/matching-refs/tags/v${version}") echo "$TAGS" ;;
  *) exit 2 ;;
esac
`, { mode: 0o755 });
  const check = (source, tag, sha = target, requested = target) => spawnSync(process.execPath,
    ["scripts/release-target.mjs", "example/kuvo", version, build, requested], { cwd: repo, encoding: "utf8",
      env: { PATH: process.env.PATH, GH: gh, COMMIT: JSON.stringify({sha, commit: {tree: {sha: source}}}),
        TAGS: JSON.stringify(tag ? [{ref: `refs/tags/v${version}`, object: {sha: tag}}] : []) } });
  assert.equal(check(tree, undefined, target, "--auto").stdout.trim(), target);
  assert.notEqual(check(other, undefined, target, "--auto").status, 0);
  assert.notEqual(check(tree, other, target, "--auto").status, 0);
  assert.equal(check(tree).status, 0);
  assert.equal(check(tree, target).status, 0);
  assert.notEqual(check(other).status, 0);
  assert.notEqual(check(tree, other).status, 0);
  assert.notEqual(check(tree, target, other).status, 0);
});

test("release notes install the exact release from its own tag", () => {
  const version = "0.8.0-beta.100";
  const result = lanes(["notes", version]);
  assert.match(result.stdout, /download Kuvo\.dmg/);
  assert.ok(result.stdout.includes(`curl -fsSL https://github.com/serhatandic/kuvo/releases/download/v${version}/install.sh | sh\``));
  assert.ok(result.stdout.includes(`\`irm https://github.com/serhatandic/kuvo/releases/download/v${version}/install.ps1 | iex\``));
});

test("a release on GitHub says what's new in the changelog's words, a beta in those of the version it leads to", () => {
  const words = section("0.8.0");
  assert.ok(words.includes("### New"));
  for (const version of ["0.8.0-beta.100", "0.8.0"]) assert.ok(lanes(["notes", version]).stdout.includes(words), version);
  const missing = lanes(["notes", "7.7.7"]);
  assert.equal(missing.status, 1);
  assert.match(missing.stderr, /doesn't say what's new in 7\.7\.7/);
});

test("what's new must be there and short before a release is built", () => {
  const faultsOf = body => faults("0.9.0-beta.2", `# Changelog\n\n## 0.9.0 - 2027-02-09\n\n${body}\n\n## 0.8.0\n\nOld.\n`);
  assert.deepEqual(faults("0.8.0"), []);
  assert.deepEqual(faultsOf("Nothing you’d notice."), []);
  assert.deepEqual(faultsOf("### New\n\n- **Files.** Drop one in.\n\n### Also\n\n- Faster."), []);
  assert.match(faultsOf("")[0], /doesn't say/);
  assert.match(faultsOf("### New\n\n" + "- **Files.** Drop one in.\n".repeat(6))[0], /6 lines, 5 at most/);
  assert.match(faultsOf(`### New\n\n- **Files.** ${"long ".repeat(40)}`)[0], /160 at most/);
  assert.match(faultsOf("### New\n\n- No title.")[0], /title/);
  assert.match(faultsOf("### Moved\n\n- Usage is gone")[0], /where it went/);
  assert.match(faultsOf("### Highlights\n")[0], /isn't a heading/);
  assert.match(faultsOf("### Also\n\n- Faster.\n\n### New\n\n- **Files.** One.")[0], /out of order/);
  assert.match(faults("0.9.1", "## 0.9.0\n\nOld.\n")[0], /0\.9\.1/);
});

test("production commands stop at the frozen version before reaching release inputs", t => {
  const home = folder(t);
  for (const step of ["ship", "build", "sign", "publish"]) {
    const result = spawnSync("scripts/release.sh", [step, "0.8.0"], { cwd: repo, encoding: "utf8", env: { HOME: home, PATH: process.env.PATH } });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /0\.8\.0 is frozen/);
  }
  assert.deepEqual(fs.readdirSync(home), []);
});

test("a retry refuses an unsigned copy of the scheduled manifest", t => {
  const root = folder(t), version = "0.8.0-beta.100", keys = path.join(root, "test");
  const stage = path.join(root, "test-releases", version);
  const site = path.join(root, "site");
  fs.mkdirSync(keys);
  fs.writeFileSync(path.join(keys, "test-keys"), "");
  fs.writeFileSync(path.join(keys, "address"), "http://127.0.0.1:8795");
  for (const folder of ["release", "published"]) fs.mkdirSync(path.join(stage, folder), { recursive: true });
  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const key = publicKey.export({ format: "jwk" }).x;
  fs.writeFileSync(path.join(keys, "release.pem"), privateKey.export({ format: "pem", type: "pkcs8" }), { mode: 0o600 });
  fs.writeFileSync(path.join(stage, "meta.json"), JSON.stringify({ test: true, testKeys: { release: key } }));
  const list = names(plan(version, []).channel).filter(name => name !== "boxes.json");
  for (const name of list) fs.writeFileSync(path.join(stage, "release", name), name,
    { mode: name === "install.sh" || name.endsWith(".exe") ? 0o755 : 0o644 });
  fs.writeFileSync(path.join(stage, "release/files.txt"), list.map(name => `${sha(name)}  ${name.length}  ${name}\n`).join(""));
  const released = "2026-12-19T00:00:00Z";
  const bytes = Buffer.from(JSON.stringify({ kuvo: "box/1", version, released, switchAt: released }));
  const retry = signature => {
    const envelope = JSON.stringify({ manifest: bytes.toString("base64"), key, signature });
    for (const folder of ["release", "published"]) fs.writeFileSync(path.join(stage, folder, "boxes.json"), envelope);
    return spawnSync("scripts/release.sh", ["site", version, "--test", keys, site],
      { cwd: repo, encoding: "utf8", env: { PATH: process.env.PATH, HOME: root, BUILD_HOME: root } });
  };
  const feed = path.join(site, "download/beta/boxes.json");
  const refused = retry("");
  assert.equal(refused.status, 1, refused.stderr);
  assert.match(refused.stderr, /The manifest is not signed by the release key\./);
  assert.ok(!fs.existsSync(feed));

  // The same scheduled copy, signed, must be reused byte for byte.
  const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), privateKey);
  const accepted = retry(signature.toString("base64"));
  assert.equal(accepted.status, 0, accepted.stderr);
  assert.deepEqual(fs.readFileSync(feed), fs.readFileSync(path.join(stage, "release/boxes.json")));
});

test("the publication plan refuses a list cut short at a line boundary", t => {
  const dir = folder(t), file = path.join(dir, "files.txt");
  const names = ["appcast.xml", "install.sh"];
  for (const name of [...names, "boxes.json"]) fs.writeFileSync(path.join(dir, name), name);
  const planFor = entries => {
    fs.writeFileSync(file, entries.map(name => `${sha(name)}  ${name.length}  ${name}\n`).join(""));
    return lanes(["plan", "0.8.0-beta.100", file]);
  };
  assert.equal(planFor(names).status, 0);
  assert.notEqual(planFor(names.slice(0, 1)).status, 0);
  assert.notEqual(planFor([names[0], names[0]]).status, 0);
});

test("only a verified copy of the staged release can be reused for publication", t => {
  const root = folder(t);
  const { publicKey, privateKey } = crypto.generateKeyPairSync("ed25519");
  const key = publicKey.export({ format: "jwk" }).x;
  fs.writeFileSync(path.join(root, "meta.json"), JSON.stringify({ test: true, testKeys: { release: key } }));
  const envelope = (version, released, switchAt = version === "0.8.0" ? released : undefined) => {
    const kuvo = version === "0.8.0" ? "box/1" : "box/2";
    const bytes = Buffer.from(JSON.stringify({ kuvo, version, released, switchAt }));
    const signature = crypto.sign(null, Buffer.concat([Buffer.from("kuvo-box v1\n"), bytes]), privateKey);
    return { key, manifest: bytes.toString("base64"), signature: signature.toString("base64") };
  };
  const staged = envelope("0.8.0", "2026-12-19T00:00:00Z");
  const live = envelope("0.8.0", "2026-12-20T00:00:00Z");
  const candidate = path.join(root, "live");
  const original = path.join(root, "staged");
  fs.writeFileSync(original, JSON.stringify(staged));
  const reusable = value => {
    fs.writeFileSync(candidate, JSON.stringify(value));
    return spawnSync(process.execPath, ["scripts/release-check.mjs", "scheduled", candidate, original, root], { cwd: repo }).status;
  };
  assert.equal(reusable(live), 0);
  assert.equal(reusable({ ...live, signature: staged.signature }), 1);
  assert.equal(reusable(envelope("0.8.1", "2026-12-20T00:00:00Z")), 1);
  assert.equal(reusable(envelope("0.8.0", "2026-12-20T00:00:00Z", "2026-12-19T00:00:00Z")), 1);
  fs.writeFileSync(original, JSON.stringify({ ...staged, signature: live.signature }));
  assert.equal(reusable(live), 1);
  const next = envelope("0.8.1", "2026-12-31T00:00:00Z");
  fs.writeFileSync(original, JSON.stringify(next));
  const published = "2027-01-01T12:00:00Z";
  assert.equal(reusable(envelope("0.8.1", published)), 0);
  assert.equal(reusable(envelope("0.8.1", "bad")), 1);
  for (const time of [published, "2099-01-01T00:00:00Z", null]) {
    assert.equal(reusable(envelope("0.8.1", published, time)), 1);
  }
  fs.writeFileSync(original, JSON.stringify(envelope("0.8.1", published, published)));
  assert.equal(reusable(next), 1);
});

const downloads = ["Kuvo.dmg", "KuvoCode.dmg", "KuvoSetup-x64.exe", "KuvoSetup-arm64.exe",
  "install.sh", "install.ps1", "Kuvo-linux-x86_64.tar.gz", "Kuvo-linux-aarch64.tar.gz"];

const downloadList = downloads.map(file => `${sha(file)}  ${file.length}  ${file}\n`).join("");

test("publication waits for Latest to serve the actual downloads and both feeds", t => {
  const home = folder(t), version = "0.8.1";
  fs.writeFileSync(path.join(home, "plan.json"), JSON.stringify(plan(version, expected(version).filter(name => name !== "files.txt"))));
  const result = spawnSync("bash", ["-c", `
    source scripts/release.sh status 0.8.1 >/dev/null
    PLAN="$HOME/plan.json"
    public_addresses
  `], { cwd: repo, encoding: "utf8", env: { HOME: home, PATH: process.env.PATH } });
  assert.equal(result.status, 0, result.stderr);
  for (const name of [...downloads, "boxes.json", "appcast.xml", "boxes-current.json", "appcast-current.xml"]) {
    assert.ok(result.stdout.includes(`/kuvo/releases/latest/download/${name} `), name);
  }
});

test("the standalone gateway checks every frozen address and the installers for older computers", t => {
  const home = folder(t);
  // Optionally replay the whole archived release through the real keys. No request leaves the process.
  const archive = process.env.KUVO_TEST_RELEASE_ARCHIVE;
  const mock = path.join(home, "downloads.mjs");
  fs.writeFileSync(mock, `
    import fs from "node:fs";
    import path from "node:path";
    const changed = JSON.parse(process.env.CHANGED);
    globalThis.fetch = async url => {
      const name = path.basename(url);
      const bytes = process.env.ARCHIVE ? fs.readFileSync(path.join(process.env.ARCHIVE, name))
        : Buffer.from(name === "files.txt" ? ${JSON.stringify(downloadList)} : name);
      if (changed.some(address => url.endsWith(address))) bytes[0] ^= 1;
      return { ok: true, arrayBuffer: async () => bytes };
    };
  `);
  const check = changed => spawnSync(process.execPath, ["--import", mock, "scripts/release-check.mjs", "gateway"],
    { cwd: repo, encoding: "utf8", env: { HOME: home, PATH: process.env.PATH, ARCHIVE: archive, CHANGED: JSON.stringify(changed) } });
  const original = check([]);
  if (archive) {
    assert.equal(original.status, 0, original.stderr);
    const changedList = check(["/download/v0.8.0/files.txt"]);
    assert.equal(changedList.status, 1);
    assert.ok(changedList.stderr.includes("/download/v0.8.0/files.txt"));
  }
  const frozen = [
    ...["download/v0.8.0", "download/beta", "latest/download"].flatMap(at => ["boxes.json", "appcast.xml"].map(name => `/kuvo/releases/${at}/${name}`)),
    "/kuvo-code/releases/latest/download/appcast.xml",
  ];
  const installers = downloads.map(name => "/download/v0.8.0/" + name);
  for (const url of installers) assert.ok(!original.stderr.includes(url), url);
  for (const changed of [frozen, installers]) {
    const result = check(changed);
    assert.equal(result.status, 1);
    assert.deepEqual(changed.filter(url => !result.stderr.includes(url)), []);
  }
});

test("a stable release checks the live Mac feed and every download by content at Latest", async t => {
  const { createServer } = await import("node:http");
  const { spawn } = await import("node:child_process");
  const { once } = await import("node:events");
  const latest = "/latest/download/appcast-current.xml";
  const requests = new Set();
  const server = createServer((request, response) => {
    requests.add(request.url);
    const name = path.basename(request.url);
    if (name === "files.txt") return response.end(downloadList);
    if (downloads.includes(name)) return response.end(request.url.startsWith("/latest/") ? name.toUpperCase() : name);
    response.end(request.url === latest ? "another feed" : "");
  });
  server.listen(0, "127.0.0.1");
  t.after(() => server.close());
  await once(server, "listening");
  const base = "http://127.0.0.1:" + server.address().port;
  const check = spawn(process.execPath, ["scripts/release-check.mjs", "served", base, "0.8.1"], { cwd: repo });
  let errors = "";
  check.stderr.on("data", bytes => { errors += bytes; });
  const [code] = await once(check, "close");
  assert.equal(code, 1);
  for (const feed of ["appcast.xml", "boxes.json"]) {
    for (const prefix of ["download/v0.8.0", "download/beta", "latest/download"]) {
      assert.ok(errors.includes(`${base}/${prefix}/${feed}`));
    }
  }
  assert.ok(requests.has(latest));
  assert.ok(errors.includes(base + latest));
  for (const name of downloads) {
    assert.ok(requests.has("/latest/download/" + name), name);
    assert.ok(errors.includes(base + "/latest/download/" + name), name);
    assert.ok(!errors.includes(base + "/download/v0.8.1/" + name + " isn't what files.txt says"), name);
  }
});
