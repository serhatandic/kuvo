// A desktop paired with one computer's box and talking to it over the relay, as the app does with
// every computer but its own: paired by the box on that computer, then a Noise session through the
// relay stand-in. The wire format comes from a stored signed release.
import { releasedFixture } from "./released-pack.mjs";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { inflateRawSync } from "node:zlib";
import { readJSON, relayAddress, until } from "./adapter.mjs";

export const wireFixture = releasedFixture("kuvo-link.js");

export const hasWire = () => fs.existsSync(wireFixture);

/** Mail as JSON alone: a newer box packs it (PROTOCOL.md, `line.mail-packed`), and sends a long base64 text in it as bytes
 * after the JSON (`line.mail-bytes`). */
function asText(payload) {
  if (payload[0] === 1) payload = inflateRawSync(payload.subarray(1));
  if (payload[0] !== 0) return payload;
  const end = 5 + payload.readUInt32BE(1);
  const { mail, bytes } = JSON.parse(payload.subarray(5, end));
  let at = end;
  for (const [pointer, url, size] of bytes) {
    const names = pointer.split("/").slice(1).map(name => name.replaceAll("~1", "/").replaceAll("~0", "~"));
    const last = names.pop();
    names.reduce((value, name) => value[name], mail)[last] = payload.subarray(at, at += size).toString(url ? "base64url" : "base64");
  }
  return Buffer.from(JSON.stringify(mail));
}

/** What each of one computer's `mails` announces of it, in order and whole: an announcement after the
 * first can say only what changed in it (`copy_delta`). Undefined where a mail announces nothing. */
export function announcedBy(mails) {
  let last;
  return mails.map(({ agents, agentsDelta }) => {
    if (agents) {
      const { at: _, ...rest } = agents;
      last = Buffer.from(JSON.stringify(rest));
    } else if (agentsDelta) {
      const { pieces, result } = agentsDelta.delta;
      last = Buffer.concat(pieces.map(piece => typeof piece === "string" ? Buffer.from(piece) : last.subarray(...piece)));
      assert.equal(createHash("sha256").update(last).digest("base64url"), result, "a change must make the announcement it was made of");
    } else return undefined;
    return JSON.parse(last);
  });
}

export async function loadWire(home, env) {
  assert.ok(hasWire(), "Set KUVO_CONFORMANCE_BRIDGE to the stored signed release for wire scenarios.");
  const fixtureEnv = { ...env, KUVO_HOME: home };
  const previous = Object.fromEntries(Object.keys(fixtureEnv).map(key => [key, process.env[key]]));
  Object.assign(process.env, fixtureEnv);
  try {
    const wire = await import(pathToFileURL(wireFixture).href);
    return { ...wire, openOneWay: (...sealed) => {
      const opened = wire.openOneWay(...sealed);
      return { ...opened, payload: asText(opened.payload) };
    } };
  } finally {
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
}

/** Mail exchanged by two scratch computers. A retry keeps the request, but the sender
 * gives each transmission a new number, just as it does in relay/door.rs. */
export function mailBetween(relay, codec, sender, recipient) {
  const link = computer => readJSON(path.join(computer.home, "run/link.json"));
  const source = link(sender), destination = link(recipient);
  const address = link => relayAddress(Buffer.from(link.secret, "base64url"));
  const from = address(source), to = address(destination);
  const own = Buffer.from(source.key, "base64url"), other = Buffer.from(destination.key, "base64url");
  const sourceKey = codec.publicOf(own), destinationKey = codec.publicOf(other);
  const read = packet => {
    if (!packet.from.equals(from) || !packet.to.equals(to)) return;
    const frame = codec.readFrame(packet.payload);
    if (frame?.kind === codec.Frame.mail) return JSON.parse(codec.openOneWay(frame.body, other, sourceKey).payload);
  };
  const sent = (since = 0) => relay.delivered.slice(since).map(read).filter(Boolean);
  const send = fields => {
    // Use the next free number after what arrived, leaving the live sender's clock ahead.
    const last = sent().reduce((n, mail) => Math.max(n, mail.n ?? 0), 0);
    const at = Date.now(), n = last ? last + 1 : at * 1000;
    const bytes = Buffer.from(JSON.stringify({ at, ...fields, n }));
    const { message } = codec.sealOneWay(bytes, own, destinationKey);
    relay.replay({ from, to, payload: codec.frame(codec.Frame.mail, 0, message) });
  };
  return { read, sent, send };
}

/** Pairs a desktop with `computer` (its local `ask`) under `secret`, and opens a session `session`
 * to it through `relay`: `ask(method, route, body, headers)` answers `{ status, json }`. */
export async function relayDesktop(t, relay, computer, ask, secret, session, name, { relaySecret, pairOn } = {}) {
  const wire = await loadWire(computer.home, computer.env);
  const key = wire.publicOf(secret).toString("base64url");
  // (Paired on another computer of the setup, `pairOn`, it reaches this one once this one hears of it.)
  const paired = await (pairOn ?? ask)("POST", "kuvo/devices/pair", { key, kind: "desktop", name }, { "x-kuvo-from": "app" });
  assert.equal(paired.status, 200, paired.text);
  if (pairOn) await until(async () => (await ask("GET", "kuvo/phones")).json.phones?.some(phone => phone.key === key && phone.pairing === paired.json.pairing),
    `${name} was not heard of where it connects.`, 30000);
  const link = readJSON(path.join(computer.home, "run", "link.json"));
  const address = relayAddress(relaySecret ?? Buffer.from(link.secret, "base64url"));
  if (relaySecret) await until(() => relay.has(address), "The Mac did not connect to the fixture relay", 20000);
  const target = Buffer.from((await ask("GET", "kuvo/setup")).json.you.key, "base64url");
  const device = relay.device();
  t.after(() => device.leave());
  const send = (kind, body) => device.send(address, wire.frame(kind, session, body));
  // (A change forwarded to its keeper is answered within 20 seconds.)
  const receive = async kind => {
    const message = wire.readRelay(await device.next(25000));
    assert.equal(message.kind, "deliver");
    const frame = wire.readFrame(message.payload);
    assert.equal(frame.session, session);
    assert.equal(frame.kind, kind);
    return frame.body;
  };
  const initiator = new wire.IKInitiator(secret, target, wire.PROLOGUE);
  const hello = { v: 1, app: "1.0.0", client: "desktop", pairing: paired.json.pairing };
  send(wire.Frame.handshake1, initiator.writeMessage1(Buffer.from(JSON.stringify(hello))));
  const { transport } = initiator.readMessage2(await receive(wire.Frame.handshake2));
  let requestId = 0;
  const request = async (method, route, body, headers = {}, raw = false) => {
    const id = ++requestId;
    const head = { t: "req", id, m: method, p: route, h: { "content-type": "application/json", ...headers } };
    const bytes = body === undefined ? Buffer.alloc(0) : Buffer.from(JSON.stringify(body));
    for (const part of wire.pieces(head, bytes, true)) {
      send(wire.Frame.transport, transport.seal(part));
    }
    const chunks = [];
    let status;
    for (;;) {
      const answer = wire.decodeMessage(transport.open(await receive(wire.Frame.transport)));
      assert.equal(answer.head.id, id);
      status ??= answer.head.s;
      chunks.push(answer.body);
      if (answer.head.end === true) {
        const text = Buffer.concat(chunks).toString();
        return raw ? { status, text } : { status, json: text ? JSON.parse(text) : undefined };
      }
    }
  };
  /** A socket through the relay (PROTOCOL.md, "Sockets"): its status (and words, where it's refused),
   * each message as it comes (`{ text }`, `{ binary }`, or `{ end: true }`), what's sent on it, and its
   * close. One socket at a time, with nothing else asked meanwhile. */
  const socket = async (route, headers = {}) => {
    const id = ++requestId;
    for (const part of wire.pieces({ t: "req", id, m: "GET", p: route, h: { ...headers, upgrade: "websocket" } }, Buffer.alloc(0), true)) {
      send(wire.Frame.transport, transport.seal(part));
    }
    const message = async () => {
      for (;;) {
        const said = wire.decodeMessage(transport.open(await receive(wire.Frame.transport)));
        // (What an earlier socket sent before it heard it was closed is passed over.)
        if (said.head.id === id) return said;
      }
    };
    const opened = await message();
    // (Refused: its words come with its end.)
    const words = [opened.body];
    for (let said = opened; opened.head.s !== 101 && said.head.end !== true;) {
      said = await message();
      words.push(said.body);
    }
    return {
      status: opened.head.s, text: Buffer.concat(words).toString(),
      async next() {
        const said = await message();
        if (said.head.end === true) return { end: true };
        return said.head.h?.type === "binary" ? { binary: said.body } : { text: said.body.toString() };
      },
      send: (text) => send(wire.Frame.transport, transport.seal(wire.encodeMessage({ t: "data", id }, Buffer.from(text)))),
      close: () => send(wire.Frame.transport, transport.seal(wire.encodeMessage({ t: "cancel", id }))),
    };
  };
  return { key, pairing: paired.json.pairing, ask: request, socket, refusedSocket: (route) => request("GET", route, undefined, { upgrade: "websocket" }, true), post: (route, body, headers) => request("POST", route, body, headers) };
}
