// A Linux rental can finish loading its disk while a program runs. The
// process keeps the original file. New opens get the same bytes on a new inode.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

export function retireOpenFile(home, pid, file) {
  const original = fs.realpathSync(file);
  const retired = path.join(path.dirname(home), "ascii-lazy", "retired", path.basename(file));
  fs.mkdirSync(path.dirname(retired), { recursive: true });
  fs.renameSync(original, retired);
  fs.copyFileSync(retired, original, fs.constants.COPYFILE_EXCL);
  assert.notEqual(fs.statSync(original).ino, fs.statSync(retired).ino);
  const proc = `/proc/${pid}`;
  if (fs.readlinkSync(proc + "/exe") === retired) return;
  assert.ok(fs.readdirSync(proc + "/fd").some(fd => {
    try { return fs.readlinkSync(proc + "/fd/" + fd) === retired; }
    catch (error) { if (error.code !== "ENOENT") throw error; }
  }), `${pid} should still have ${retired} open`);
}
