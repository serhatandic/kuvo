// Packs one system's app for updates: what an installed app on Windows or Linux becomes its new version
// from (docs/architecture/updates-unstoppable.md, "The installed app").
//   node scripts/app-pack.mjs <target> <version> <folder> <out> [<commit>]
// <folder> is a version's as scripts/build-desktop-pc.sh puts it together: the app, the launcher it
// carries, and on Linux its picture and box-release/kuvo-install. The computer's own Kuvo release isn't
// in it: a computer has that already, and puts it in the version itself. Writes
// <out>/app-<version>-<target>.tar.gz (the same bytes for the same files), which
// `sign-box.mjs --apps` then names in the signed manifest; and beside it the commit it was built from, as
// those of one release are from one. Kuvo takes a pack of these files and no others.
import fs from "node:fs";
import path from "node:path";
import { gzipSync } from "node:zlib";

process.umask(0o022);
const linux = { kuvo: 0o755, launcher: 0o755, "kuvo.png": 0o644, "kuvo-install": 0o755 };
const windows = { "kuvo.exe": 0o755, "launcher.exe": 0o755 };
const targets = {
  "x86_64-unknown-linux-musl": linux, "aarch64-unknown-linux-musl": linux,
  "x86_64-pc-windows-gnullvm": windows, "aarch64-pc-windows-gnullvm": windows,
};
const [target, version, folder, out, commit, ...more] = process.argv.slice(2);
if (!targets[target] || !/^\d+\.\d+\.\d+(?:-beta\.\d+)?$/.test(version ?? "") || !folder || !out || more.length || commit && !/^[0-9a-f]{40}$/.test(commit)) {
  console.error(`Usage: node scripts/app-pack.mjs <${Object.keys(targets).join("|")}> <version> <folder> <out> [<commit>]`);
  process.exit(2);
}
const blocks = [];
for (const [name, mode] of Object.entries(targets[target])) {
  const beside = path.join(folder, name);
  const bytes = fs.readFileSync(fs.existsSync(beside) ? beside : path.join(folder, "box-release", name));
  if (!bytes.length) throw new Error(`${name} is empty.`);
  const header = Buffer.alloc(512);
  header.write(name, 0);
  header.write(`${mode.toString(8).padStart(7, "0")}\0${"0".repeat(7)}\0${"0".repeat(7)}\0${bytes.length.toString(8).padStart(11, "0")}\0${"0".repeat(11)}\0        0`, 100);
  header.write("ustar\x0000", 257);
  header.write(`${header.reduce((sum, byte) => sum + byte, 0).toString(8).padStart(6, "0")}\0 `, 148);
  blocks.push(header, bytes, Buffer.alloc((512 - bytes.length % 512) % 512));
}
const file = path.join(out, `app-${version}-${target}.tar.gz`);
fs.mkdirSync(out, { recursive: true });
fs.writeFileSync(`${file}.new`, gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]), { level: 9 }));
fs.writeFileSync(`${file}.built-from`, commit ? `${commit}\n` : "");
fs.renameSync(`${file}.new`, file);
console.log(file);
