// The relay itself (`relay/src/server.ts`, in a process and folder of its own) behind a tap that
// counts what each computer and the relay say to each other. For measuring only: a scenario uses the
// stand-in, which starts at once and can be told what to do. `npm ci` in `relay/` first.
import { spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { relayAddress, until } from "./adapter.mjs";

const folder = fileURLToPath(new URL("../../relay/", import.meta.url));
const freePort = () => new Promise((resolve, reject) => {
  const server = net.createServer().on("error", reject).listen(0, "127.0.0.1", () => { const { port } = server.address(); server.close(() => resolve(port)); });
});

// Whole WebSocket frames, as they come: `each(opcode, body, bytes on the connection)`.
function frames(each) {
  let rest = Buffer.alloc(0);
  return chunk => {
    rest = rest.length ? Buffer.concat([rest, chunk]) : chunk;
    for (;;) {
      if (rest.length < 2) return;
      let length = rest[1] & 0x7f, start = 2;
      if (length === 126) { if (rest.length < 4) return; length = rest.readUInt16BE(2); start = 4; }
      else if (length === 127) { if (rest.length < 10) return; length = Number(rest.readBigUInt64BE(2)); start = 10; }
      const mask = rest[1] & 0x80 ? rest.subarray(start, start + 4) : null;
      if (mask) start += 4;
      if (rest.length < start + length) return;
      // Only a frame's first bytes say what it is.
      const body = Buffer.from(rest.subarray(start, start + Math.min(length, 48)));
      if (mask) for (let i = 0; i < body.length; i++) body[i] ^= mask[i % 4];
      const opcode = rest[0] & 0x0f;
      rest = rest.subarray(start + length);
      each(opcode, body, start + length);
    }
  };
}

// Requests one after another on a connection: `each(head, body, bytes)`; true from it: a WebSocket from here on.
function requests(each, upgraded) {
  let rest = Buffer.alloc(0), after;
  return chunk => {
    if (after) return after(chunk);
    rest = Buffer.concat([rest, chunk]);
    for (;;) {
      const end = rest.indexOf("\r\n\r\n");
      if (end < 0) return;
      const head = rest.subarray(0, end).toString("latin1");
      const length = Number(/\r\ncontent-length: *(\d+)/i.exec(head)?.[1] ?? 0);
      if (rest.length < end + 4 + length) return;
      const body = rest.subarray(end + 4, end + 4 + length);
      rest = rest.subarray(end + 4 + length);
      if (each(head, body, end + 4 + length)) {
        after = upgraded;
        if (rest.length) after(rest);
        return;
      }
    }
  };
}

/** `source`: the relay's folder, for another version of it than this one's.
 * `heard`: everything said, oldest first, `{at, conn, who, up, what, to, bytes}`: `who` is the computer's address
 * or key, `up` whether it was said to the relay, `bytes` with the WebSocket's or HTTP's own but not TLS's. */
export async function realRelay({ data, env = {}, source = folder }) {
  const heard = [], connections = new Set(), offline = new Set();
  let child, relayPort, conn = 0;
  let output = "";
  const say = row => heard.push({ at: Date.now(), ...row });
  const start = async () => {
    relayPort = await freePort();
    child = spawn(process.execPath, ["--experimental-strip-types", "--disable-warning=ExperimentalWarning", "src/server.ts"], {
      cwd: source, env: { PATH: process.env.PATH, HOST: "127.0.0.1", PORT: String(relayPort), DATA_DIR: data, ...env }, stdio: ["ignore", "pipe", "pipe"],
    });
    child.stdout.on("data", text => { output += text; });
    child.stderr.on("data", text => { output += text; });
    const mine = child;
    await until(async () => {
      if (mine.exitCode !== null) throw new Error(`The relay ended as it started (npm ci in relay/?): ${output.slice(-2000)}`);
      return fetch(`http://127.0.0.1:${relayPort}/health`).then(answer => answer.ok, () => false);
    }, "The relay never answered.", 15000, 50);
  };
  const stop = async (signal = "SIGTERM") => {
    const mine = child;
    if (!mine || mine.exitCode !== null || mine.signalCode !== null) return;
    const ended = new Promise(resolve => mine.once("exit", resolve));
    mine.kill(signal);
    await ended;
  };
  const tap = net.createServer(client => {
    const id = ++conn, state = { client, who: null };
    const relay = net.connect(relayPort, "127.0.0.1");
    state.relay = relay;
    client.setNoDelay(true); relay.setNoDelay(true);
    connections.add(state);
    say({ conn: id, up: true, what: "connection", bytes: 0 });
    let socket = false, down;
    const up = requests((head, body, bytes) => {
      if (/\r\nupgrade: *websocket/i.test(head)) {
        socket = true;
        say({ conn: id, up: true, what: "upgrade", bytes });
        return true;
      }
      let about = {};
      try { about = JSON.parse(Buffer.from(JSON.parse(body).data, "base64url")); } catch { /* Not signed: the path says enough. */ }
      state.who = about.computer ?? null;
      say({ conn: id, who: state.who, up: true, what: `${head.split(" ")[1]} ${about.action ?? ""}`.trim(), bytes });
      return false;
    }, frames((opcode, body, bytes) => {
      if (opcode === 2 && body[0] === 1) state.who = relayAddress(body.subarray(1, 33)).toString("base64url");
      const to = opcode === 2 && body[0] === 2 ? body.subarray(1, 17).toString("base64url") : undefined;
      say({ conn: id, who: state.who, up: true, bytes, to, ...(opcode === 2 && body[0] === 8 ? { pass: body.subarray(1, 17) } : {}),
        what: opcode === 2 ? to ? to === state.who ? "to itself" : "mail" : body[0] === 8 ? "lease" : "hello" : { 8: "close", 9: "ping", 10: "pong" }[opcode] ?? `opcode ${opcode}` });
    }));
    const downFrames = frames((opcode, body, bytes) => say({ conn: id, who: state.who, up: false, bytes, ...(opcode === 2 && body[0] === 8 ? { renewed: body.length === 21 } : {}),
      to: opcode === 2 && body[0] === 2 ? body.subarray(1, 17).toString("base64url") : undefined,
      what: opcode === 2 ? { 1: "hello", 2: body.subarray(1, 17).toString("base64url") === state.who ? "to itself" : "mail", 3: "not there", 7: "left", 8: "lease" }[body[0]] ?? `kind ${body[0]}` : { 8: "close", 9: "ping", 10: "pong" }[opcode] ?? `opcode ${opcode}` }));
    client.on("data", chunk => {
      up(chunk);
      // (Before the relay gets it: a computer that's off says nothing.)
      if (offline.has(state.who)) { client.destroy(); relay.destroy(); } else if (!relay.destroyed) relay.write(chunk);
    });
    relay.on("data", chunk => {
      if (!client.destroyed) client.write(chunk);
      if (!socket) return say({ conn: id, who: state.who, up: false, what: "HTTP answer", bytes: chunk.length });
      if (down) return down(chunk);
      const end = chunk.indexOf("\r\n\r\n");
      say({ conn: id, up: false, what: "upgrade", bytes: end + 4 });
      down = downFrames;
      if (chunk.length > end + 4) down(chunk.subarray(end + 4));
    });
    const over = () => { connections.delete(state); client.destroy(); relay.destroy(); };
    for (const side of [client, relay]) side.on("close", over).on("error", over);
  });
  await start();
  await new Promise(resolve => tap.listen(0, "127.0.0.1", resolve));
  const read = file => { try { return fs.readFileSync(`/proc/${child.pid}/${file}`, "utf8"); } catch { return ""; } };
  return {
    url: `ws://127.0.0.1:${tap.address().port}`, heard, log: () => output,
    lease: setup => { try { return JSON.parse(fs.readFileSync(path.join(data, "setup-leases", setup + ".json"), "utf8")); } catch { return undefined; } },
    /** What the relay's process has used so far (Linux only): processor ms, bytes and calls written, memory now. */
    used() {
      let cpu = 0;
      try { for (const task of fs.readdirSync(`/proc/${child.pid}/task`)) cpu += Number(read(`task/${task}/schedstat`).split(" ")[0]) / 1e6; } catch { /* Not Linux. */ }
      const io = Object.fromEntries(read("io").split("\n").filter(Boolean).map(line => line.split(": ")).map(([name, n]) => [name, Number(n)]));
      return { cpu, disk: io.write_bytes ?? 0, writes: io.syscw ?? 0, memory: Number(/VmRSS:\s+(\d+)/.exec(read("status"))?.[1] ?? 0) * 1024 };
    },
    /** Takes one computer off (its address, and its key for its requests) and keeps it off until the answer is called. */
    disconnect(...names) {
      const all = names.map(name => name.toString("base64url"));
      for (const who of all) offline.add(who);
      for (const each of connections) if (all.includes(each.who)) { each.client.destroy(); each.relay.destroy(); }
      return () => { for (const who of all) offline.delete(who); };
    },
    /** Says `body` to the relay as the computer at `address`, on its open connection; false when it has none. */
    say(address, body) {
      const mine = [...connections].findLast(each => each.who === address.toString("base64url"));
      if (!mine) return false;
      mine.relay.write(Buffer.concat([Buffer.from([0x82, 0x80 | body.length, 0, 0, 0, 0]), body]));
      return true;
    },
    /** Stops the relay and starts it again after `ms`, as an update of it does; with SIGKILL, as a crash.
     * `version`: the folder of the one to start, from now on. */
    async restart(ms = 2000, signal = "SIGTERM", version = source) {
      await stop(signal);
      source = version;
      await new Promise(resolve => setTimeout(resolve, ms));
      await start();
    },
    async close() {
      for (const { client, relay } of connections) { client.destroy(); relay.destroy(); }
      await new Promise(resolve => tap.close(resolve));
      await stop();
    },
  };
}
