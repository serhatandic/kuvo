// The real Unix keeper and rescue program in a rental's service. A broken resident
// cannot bootstrap updates. The channel server stands in for the public release feed.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, launch, readJSON, scratch, until, write } from "./adapter.mjs";
import { keypair } from "./install-media.mjs";
import { retireOpenFile } from "./rental-disk.mjs";
import { computer, releases } from "./installed-app.mjs";

test("a rental's shell keeper runs rescue with a broken resident and no cron", async t => {
  if (process.platform === "win32") return t.skip("Unix service launcher");
  const root = scratch();
  const env = { ...isolatedEnv(root), KUVO_TEST_KEEP_ROUND: "1" };
  const home = path.join(env.HOME, ".kuvo-code");
  const feed = await releases(t);
  const bin = "versions/0.8.0-beta.67-123456789abc/bin";
  const start = path.join(home, "bin/kuvo-start");
  write(path.join(home, bin, "../box.json"), '{"launch":"rust"}');
  write(path.join(home, bin, "kuvo-box"), "broken");
  fs.symlinkSync(bin, path.join(home, "bin"));
  write(start, fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url)));
  fs.mkdirSync(path.join(home, "rescue"));
  fs.copyFileSync(boxBinary().file, path.join(home, "rescue/kuvo-box"));
  // systemd runs install before keep on every boot, including a cold wake.
  const launcher = path.join(root, "run");
  const source = fs.readFileSync(new URL("../../account/boat-template/run", import.meta.url), "utf8");
  write(launcher, source.replace("/var/lib/kuvo-rental/rental.env", '"$HOME/rental.env"'));
  write(path.join(env.HOME, "rental.env"), "KUVO_RENTAL_ID=sbx_test\n");
  write(path.join(home, "folder-version.json"), '{"version":23}');
  write(path.join(home, "run/rental-broker.json"), '{"enrolled":true}');
  const run = verb => launch("/bin/sh", [launcher, verb], {
    ...env, KUVO_HOME: home, KUVO_TEST_RELEASES: feed.url, KUVO_TEST_RELEASE_KEY: keypair().key,
  }, home);
  let keeper;
  try {
    const pending = path.join(home, "run/rental-boot-key");
    write(pending, "unfinished");
    assert.notEqual((await run("install").exited).code, 0, "an unfinished join still needs the installer");
    fs.unlinkSync(pending);
    const install = run("install");
    assert.equal((await install.exited).code, 0, install.log());
    keeper = run("keep");
    await until(() => feed.asked.length, () => "rescue should check the signed feed\n" + keeper.log());
    assert.equal(feed.asked[0].url, "/download/beta/boxes.json");
  } finally {
    write(path.join(home, "run/off"), "");
    await keeper?.stop();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
  }
});

test("restarting a rental preserves its broker but drops its spent claim", async t => {
  if (process.platform === "win32") return t.skip("Unix service launcher");
  const root = scratch();
  const env = isolatedEnv(root);
  const home = path.join(env.HOME, ".kuvo-code");
  const start = path.join(home, "bin/kuvo-start");
  write(path.join(home, "box.json"), '{"launch":"rust"}');
  write(start, fs.readFileSync(new URL("../../box/resources/keeper/kuvo-start", import.meta.url)));
  write(path.join(home, "run/rental-broker.json"), '{"enrolled":true}');
  // Capture what the real launcher gave the keeper instead of starting a detached service.
  write(path.join(root, "setsid"), '#!/bin/sh\nenv > "$HOME/keeper-env"\nexit 1\n', { mode: 0o755 });
  const child = launch("/bin/sh", [start, "box"], {
    ...env, PATH: root + ":" + env.PATH, KUVO_RENTAL_ID: "sbx_test",
    KUVO_RENTAL_BROKER: "https://broker.test/", KUVO_RENTAL_CLAIM: "spent",
    KUVO_RENTAL_CGROUP_CONFINED: "1", KUVO_SETTINGS: "private",
  }, home);
  assert.equal((await child.exited).code, 1, child.log());
  const values = fs.readFileSync(path.join(env.HOME, "keeper-env"), "utf8").split("\n");
  assert.deepEqual(values.filter(line => line.startsWith("KUVO_")).sort(), [
    "KUVO_RENTAL_BROKER=https://broker.test/", "KUVO_RENTAL_CGROUP_CONFINED=1", "KUVO_RENTAL_ID=sbx_test",
  ]);
});

// The service runs keep rescue beside keep updates. The clock advances only
// after the first updater is suspended, so it cannot renew during takeover.
const beta107 = process.env.KUVO_CONFORMANCE_BETA107_BOX_BIN;
for (const [moved, expired, earlier, after] of [
  ["lock", false], ["program", true], ["both", true], ["lock", false, true],
  ["both", true, true], ["program during updater replacement", true],
  ["both", true, true, "renames"], ["both", true, true, "removes"],
]) {
  const change = after ? `${moved} and ${after} the lock` : moved;
  test(`rescue ${expired ? "replaces a hung" : "leaves a live"} ${earlier ? "previous " : ""}updater after the disk moves ${change}`, { timeout: 45000 }, async t => {
    if (process.platform !== "linux") return t.skip("Linux open files and process identities");
    if (earlier && !beta107) return t.skip("Supply the beta.107 Linux debug box in KUVO_CONFORMANCE_BETA107_BOX_BIN.");
    const root = fs.realpathSync(scratch());
    const home = path.join(root, ".kuvo-code"), run = path.join(home, "run");
    const program = path.join(home, "rescue/kuvo-box");
    const lock = path.join(run, ".keeper-updater.lock");
    const owner = path.join(run, "keeper-updater-owner");
    const lease = () => readJSON(lock + ".owner.json");
    const feed = await releases(t);
    const env = { ...isolatedEnv(root), KUVO_HOME: home, KUVO_RENTAL_ID: "sbx_test",
      KUVO_TEST_LEASE_CLOCK: "1", KUVO_TEST_RELEASES: feed.url, KUVO_TEST_RELEASE_KEY: keypair().key };
    write(path.join(home, "bin/box-version"), "0.8.0\n");
    write(path.join(home, "folder-version.json"), '{"version":23}');
    write(path.join(run, "rental-broker.json"), '{"enrolled":true}');
    fs.mkdirSync(path.dirname(program));
    const current = process.env.KUVO_CONFORMANCE_KEEPER_BIN || boxBinary().file;
    const swapping = moved === "program during updater replacement";
    fs.copyFileSync(earlier ? boxBinary(beta107).file : swapping ? boxBinary().file : current, program);
    const first = launch(program, ["keep", "updates"], env, home);
    let rescue;
    try {
      const identity = await until(() => fs.existsSync(owner) && readJSON(owner), () => first.log());
      assert.equal(identity.pid, first.child.pid);
      assert.deepEqual(lease().identity, identity);
      if (expired) {
        first.child.kill("SIGSTOP");
        await until(() => /^State:\s+T/m.test(fs.readFileSync(`/proc/${identity.pid}/status`, "utf8")), "updater did not stop");
        write(path.join(run, "test-keeper-lease-clock.json"), "61000");
      }
      if (moved !== "lock") retireOpenFile(home, identity.pid, program);
      if (moved === "lock" || moved === "both") {
        const retired = retireOpenFile(home, identity.pid, lock);
        if (after === "renames") fs.renameSync(retired, path.join(path.dirname(retired), "inode-71"));
        if (after === "removes") fs.unlinkSync(retired);
      }
      if (swapping) {
        // Rescue has saved the known-good bytes and published its replacement,
        // but has yet to let go of the updater lease.
        fs.renameSync(program, program + "-last-good");
        fs.copyFileSync(current, program);
      }
      rescue = launch(earlier ? current : program, ["keep", "rescue"], env, home);
      await until(() => rescue.child.exitCode !== null || readJSON(owner).pid !== identity.pid,
        () => first.log() + rescue.log(), 25000);
      if (expired) {
        assert.equal(readJSON(owner).pid, rescue.child.pid, rescue.log());
        assert.equal(lease().identity.pid, rescue.child.pid);
        assert.equal(first.child.signalCode, "SIGKILL", "must end the old writer before taking ownership");
      } else {
        assert.deepEqual(readJSON(owner), identity);
        assert.deepEqual(lease().identity, identity);
        assert.equal(rescue.child.exitCode, 0, rescue.log());
      }
    } finally {
      await rescue?.stop();
      await first.stop();
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    }
  });
}

const linux = process.platform !== "linux" && "Linux rental disk";
const rental = {
  rental: true, rescues: true, first: "rescue",
  env: { KUVO_TEST_KEEPER_CLOCK: "1",
    KUVO_TEST_UPDATER_PROVES: "3000", KUVO_TEST_UPDATER_LAST_CHANCE: "3000" },
};

test("a running updater can install and roll back once its retired program is gone",
  { skip: linux, timeout: 300000 }, async t => {
    const pc = await computer(t, rental);
    const pid = pc.first.child.pid;
    const program = path.join(pc.home, "rescue/kuvo-box");
    const state = () => {
      try { return readJSON(path.join(pc.home, "rescue/keeper.json")); }
      catch { return {}; }
    };
    // Retirement happens well after boot. Let the updater finish checking
    // the initial rescue copy before replacing the file under that check.
    await until(() => state().version === "0.8.0", pc.log, 30000);
    assert.equal(pc.updater(), pid);
    fs.unlinkSync(retireOpenFile(pc.home, pid, program));
    assert.match(fs.readlinkSync(`/proc/${pid}/exe`), / \(deleted\)$/);
    pc.offer("0.8.1", { updater: "crashes" });
    pc.look();
    await pc.on("0.8.1");
    // The new updater fails its trial. The same running process must be
    // able to reacquire ownership and install another signed release.
    await until(() => state().refused?.length && pc.updater() === pid, () => pc.first.log() + pc.log(), 60000);
    pc.offer("0.8.2", { updater: "works" });
    pc.look();
    await pc.on("0.8.2");
    await until(() => pc.first.child.exitCode === 0 && pc.updater() && pc.updater() !== pid, pc.log, 30000);
  });

test("an updater handover ends even when neither side can reach the feed",
  { skip: linux, timeout: 240000 }, async t => {
    const pc = await computer(t, rental);
    const first = pc.first.child.pid;
    pc.offer("0.8.1", { updater: "works", switchAt: new Date(Date.now() + 3600000).toISOString() });
    pc.look();
    await until(() => fs.existsSync(path.join(pc.run, "fleet-ready.json")), pc.log, 90000);
    assert.equal(readJSON(path.join(pc.run, "keeper-verified")).pid, first);
    pc.feed.faults.set("/boxes.json", { status: 503 });
    write(path.join(pc.run, "test-keeper-clock.json"), "3700000");
    const second = await until(() => {
      try {
        const owner = readJSON(path.join(pc.run, "keeper-updater-owner")).pid;
        return owner !== first && owner;
      } catch { return false; }
    }, pc.log, 60000);
    assert.equal(readJSON(path.join(pc.run, "keeper-verified")).pid, first);
    await until(() => pc.updater() === first && !fs.existsSync(`/proc/${second}`),
      () => "both updaters still waiting for the feed\n" + pc.log(), 25000);
    assert.deepEqual(readJSON(path.join(pc.home, "rescue/keeper.json")).refused ?? [], []);
    pc.feed.faults.clear();
    pc.offer("0.8.2", { updater: "works" });
    pc.look();
    await pc.on("0.8.2");
  });

test("an idle rental on beta.107 can take the new keeper and update again",
  { skip: linux, timeout: 300000 }, async t => {
    if (!beta107) return t.skip("Supply the beta.107 Linux debug box in KUVO_CONFORMANCE_BETA107_BOX_BIN.");
    const pc = await computer(t, { ...rental, binary: boxBinary(beta107) });
    const pid = pc.first.child.pid;
    pc.offer("0.8.1", { updater: "works" });
    pc.look();
    await pc.on("0.8.1");
    await until(() => pc.first.child.exitCode === 0 && pc.updater() && pc.updater() !== pid, pc.log, 60000);
    pc.offer("0.8.2", { updater: "works" });
    pc.look();
    await pc.on("0.8.2");
  });
