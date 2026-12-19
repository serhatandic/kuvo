// The real Unix keeper and rescue program in a rental's service. A broken resident
// cannot bootstrap updates. The channel server stands in for the public release feed.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, launch, scratch, until, write } from "./adapter.mjs";
import { keypair } from "./install-media.mjs";
import { releases } from "./installed-app.mjs";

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
