#!/usr/bin/env node
// Writes box/resources/catalogs/opencode-providers.json: who can be signed in to through OpenCode, for a
// computer that hasn't installed it yet. Asks an OpenCode itself, in an empty home and offline:
//   node scripts/refresh-opencode-providers.mjs ~/.opencode/bin/opencode
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

const program = process.argv[2];
if (!program) {
  console.error("Usage: node scripts/refresh-opencode-providers.mjs OPENCODE");
  process.exit(2);
}
const home = fs.mkdtempSync(path.join(os.tmpdir(), "opencode-providers-"));
const env = {
  PATH: process.env.PATH, HOME: home, USERPROFILE: home,
  XDG_CACHE_HOME: path.join(home, "cache"), XDG_CONFIG_HOME: path.join(home, "config"),
  XDG_DATA_HOME: path.join(home, "data"), XDG_STATE_HOME: path.join(home, "state"),
  OPENCODE_DISABLE_AUTOUPDATE: "1", OPENCODE_DISABLE_MODELS_FETCH: "1", OPENCODE_SERVER_PASSWORD: "empty",
};
const reserve = net.createServer();
await new Promise(done => reserve.listen(0, "127.0.0.1", done));
const { port } = reserve.address();
await new Promise(done => reserve.close(done));
const server = spawn(program, ["serve", "--hostname", "127.0.0.1", "--port", String(port)], { cwd: home, env, stdio: "ignore" });

/// Its providers, once it has read them all: the list grows while it starts.
async function listed() {
  let before = 0;
  for (let tries = 0; tries < 60; tries++) {
    await new Promise(done => setTimeout(done, 500));
    const answer = await fetch(`http://127.0.0.1:${port}/api/integration`, {
      headers: { authorization: "Basic " + Buffer.from("opencode:empty").toString("base64") },
    }).then(said => said.json(), () => ({}));
    const rows = answer.data ?? [];
    if (rows.length > 100 && rows.length === before) return rows;
    before = rows.length;
  }
  throw new Error("OpenCode didn't list its providers.");
}

try {
  const version = /\d+\.\d+\.\d+/.exec(execFileSync(program, ["--version"], { env, encoding: "utf8" }))[0];
  const providers = (await listed()).map(({ id, name, methods }) => {
    const ways = methods.filter(way => way.type !== "env").map(({ type, id, label }) => ({ type, id, label }));
    return { id, name, ...(ways.length === 1 && ways[0].type === "key" ? {} : { methods: ways }) };
  });
  providers.sort((a, b) => (a.id < b.id ? -1 : 1));
  const file = new URL("../box/resources/catalogs/opencode-providers.json", import.meta.url);
  fs.writeFileSync(file, `{"opencode": ${JSON.stringify(version)}, "providers": [\n${providers.map(row => JSON.stringify(row)).join(",\n")}\n]}\n`);
  console.log(`${providers.length} providers of OpenCode ${version}`);
} finally {
  server.kill();
  await new Promise(done => (server.exitCode ?? server.signalCode) === null ? server.once("exit", done) : done());
  fs.rmSync(home, { recursive: true, force: true, maxRetries: 5 });
}
