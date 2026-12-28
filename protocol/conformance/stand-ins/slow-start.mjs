// Written into stand-ins as well as used by the HTTP one. Work on disk, or sit completely still.
export function slowStart(file, { readFileSync, writeFileSync }) {
  const ms = Number(readFileSync(file, "utf8"));
  // A hung agent can ignore a polite shutdown. Install this before telling
  // the test it can press Stop.
  if (!ms) process.on("SIGTERM", () => {});
  writeFileSync(file + ".pid", String(process.pid));
  return new Promise(done => {
    if (!ms) { setTimeout(() => process.exit(1), 240000); return; }
    const work = setInterval(() => writeFileSync(file + ".work", Buffer.alloc(16384)), 200);
    setTimeout(() => { clearInterval(work); done(); }, ms);
  });
}

// A program held up loading from disk cannot read stdin, write a heartbeat or
// even start its event loop. Only the first launch pays for loading the file.
export function coldStart(file, { existsSync, readFileSync, writeFileSync }) {
  if (!existsSync(file) || existsSync(file + ".ready")) return;
  const ms = Number(readFileSync(file, "utf8"));
  writeFileSync(file + ".pid", String(process.pid));
  // The resident may start this program before its own listener is ready.
  // Measure only the time this process spends loading, on its monotonic clock.
  const began = performance.now();
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms || 240000);
  writeFileSync(file + ".ready", JSON.stringify({pid: process.pid, elapsed: performance.now() - began}));
}
