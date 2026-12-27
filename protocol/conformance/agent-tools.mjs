// Kuvo's tools as each stand-in agent reaches them: through the tool server it was given.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";

/** Kuvo's tool server as an agent was given it (a program, or an address), spoken to as it does. */
export class Tools {
  constructor(given, env) {
    this.given = given;
    this.next = 1;
    if (given.url) {
      this.headers = { "content-type": "application/json", accept: "application/json, text/event-stream" };
      const pairs = Array.isArray(given.headers) ? given.headers.map(({ name, value }) => [name, value]) : Object.entries(given.headers ?? {});
      for (const [name, value] of pairs) this.headers[name] = value;
      return;
    }
    const pairs = Array.isArray(given.env) ? Object.fromEntries(given.env.map(({ name, value }) => [name, value])) : given.env ?? {};
    this.child = spawn(given.command, given.args ?? [], { env: { HOME: env.HOME, PATH: "/usr/bin:/bin", ...pairs }, stdio: ["pipe", "pipe", "pipe"] });
    this.waiting = new Map();
    this.err = "";
    let out = "";
    this.child.stderr.on("data", chunk => { this.err = (this.err + chunk).slice(-4000); });
    this.child.stdout.on("data", chunk => {
      out += chunk;
      for (let at = out.indexOf("\n"); at >= 0; at = out.indexOf("\n")) {
        const line = out.slice(0, at).trim();
        out = out.slice(at + 1);
        if (!line) continue;
        const message = JSON.parse(line);
        if (message.method === "notifications/tools/list_changed") this.changed = true;
        if (message.id === undefined) continue;
        const done = this.waiting.get(message.id);
        this.waiting.delete(message.id);
        done?.(message);
      }
    });
  }
  async ask(method, params = {}) {
    const id = this.next++;
    if (this.given.url) {
      const answer = await fetch(this.given.url, { method: "POST", headers: this.headers, body: JSON.stringify({ jsonrpc: "2.0", id, method, params }) });
      const session = answer.headers.get("mcp-session-id");
      if (session) this.headers["mcp-session-id"] = session;
      const text = await answer.text();
      const line = text.split("\n").find(each => each.startsWith("data:"));
      return JSON.parse(line ? line.slice(5) : text);
    }
    this.child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    return new Promise(resolve => this.waiting.set(id, resolve));
  }
  async open() {
    const started = await this.ask("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "agent", version: "1" } });
    assert.ok(started.result, JSON.stringify(started) + (this.err ?? ""));
    if (this.child) this.child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
    this.instructions = started.result.instructions;
    const listed = await this.ask("tools/list");
    this.listed = listed.result.tools;
    return this.listed.map(tool => tool.name).sort();
  }
  async call(name, args = {}) {
    const said = await this.ask("tools/call", { name, arguments: args });
    return { isError: Boolean(said.error || said.result?.isError), text: (said.result?.content ?? []).map(part => part.text ?? "").join("") || said.error?.message };
  }
  close() {
    if (!this.child) return;
    this.child.stdin.end();
    if (this.child.exitCode === null) this.child.kill();
  }
}
