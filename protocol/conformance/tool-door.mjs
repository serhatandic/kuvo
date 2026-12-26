// Kuvo's tools as the program an agent starts (`kuvo-box mcp`) reaches them: by a socket of this
// account's alone, a named pipe on Windows.
import { request } from "node:http";
import path from "node:path";
import { pipeAddress, readJSON } from "./adapter.mjs";

const socket = home => process.platform === "win32" ? pipeAddress(home, "tools") : path.join(home, "run/agents/tools.sock");

/** What the program is told by the agent of `session` that starts it (OpenCode's server: `@engine`). */
export const toolDoor = (home, session) => {
  const key = readJSON(path.join(home, "run/agents/relay.json")).socket[session];
  if (!key) throw new Error(`The agent of ${session} has no key to Kuvo's tools.`);
  return { KUVO_TOOL_SOCKET: socket(home), KUVO_TOOL_RELAY_KEY: `Bearer ${key}` };
};

/** One message to the tools an agent was given (`env`), as its program sends it. */
export const askTools = (env, body, session) => new Promise((resolve, reject) => {
  const asked = request({ socketPath: env.KUVO_TOOL_SOCKET, path: "/mcp", method: "POST", headers: {
    "Content-Type": "application/json", Accept: "application/json, text/event-stream", Authorization: env.KUVO_TOOL_RELAY_KEY,
    ...(session ? { "Mcp-Session-Id": session } : {}),
  } }, answer => {
    let text = "";
    answer.setEncoding("utf8").on("data", part => text += part).on("error", reject)
      .on("end", () => resolve({ status: answer.statusCode, text, session: answer.headers["mcp-session-id"] ?? session }));
  });
  asked.on("error", reject);
  asked.end(JSON.stringify(body));
});

let asked = 0;
/** What the tools answer the agent of `session`. */
export const askToolsAs = async (home, session, body) => {
  const { status, text } = await askTools(toolDoor(home, session), { jsonrpc: "2.0", id: ++asked, ...body });
  if (status !== 200) throw new Error(`Kuvo's tools answered ${status}: ${text}`);
  return JSON.parse(text.startsWith("{") ? text : text.split("\n").find(line => line.startsWith("data:")).slice(5)).result;
};
