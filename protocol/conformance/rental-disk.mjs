// A Linux rental can finish loading its disk while a program runs. The
// process keeps the original file. New opens get the same bytes on a new inode.
import assert from "node:assert/strict";
import { once } from "node:events";
import fs from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import { request, write } from "./adapter.mjs";
import { encode } from "./install-media.mjs";

export function retireOpenFile(home, pid, file) {
  const original = fs.realpathSync(file);
  const retired = path.join(path.dirname(home), "ascii-lazy", "retired", path.basename(file));
  fs.mkdirSync(path.dirname(retired), { recursive: true });
  fs.renameSync(original, retired);
  fs.copyFileSync(retired, original, fs.constants.COPYFILE_EXCL);
  assert.notEqual(fs.statSync(original).ino, fs.statSync(retired).ino);
  const proc = `/proc/${pid}`;
  if (fs.readlinkSync(proc + "/exe") === retired) return retired;
  assert.ok(fs.readdirSync(proc + "/fd").some(fd => {
    try { return fs.readlinkSync(proc + "/fd/" + fd) === retired; }
    catch (error) { if (error.code !== "ENOENT") throw error; }
  }), `${pid} should still have ${retired} open`);
  return retired;
}

export async function sandboxService(t, here) {
  const local = here.start();
  const { setup, you } = (await request(await local.ready(), "GET", "kuvo/setup")).json;
  await local.stop();
  assert.ok(setup && you.key);
  const broker = createServer((req, res) => {
    req.resume();
    res.end(JSON.stringify({ paid: true, mayWork: true, demandRevision: 1, serverAt: 1, paidUntil: 3600001 }));
  });
  broker.listen(0, "127.0.0.1");
  await once(broker, "listening");
  t.after(() => { broker.close(); broker.closeAllConnections(); });
  write(path.join(here.home, "run/rental-broker.json"), encode({
    rental: "sbx_test", computer: you.key, setup, enrolled: true,
    broker: Buffer.alloc(32, 7).toString("base64url"), nonce: 0, revision: 0, demand_revision: 0,
  }));
  return { KUVO_RENTAL_ID: "sbx_test", KUVO_RENTAL_BROKER: `http://127.0.0.1:${broker.address().port}` };
}
