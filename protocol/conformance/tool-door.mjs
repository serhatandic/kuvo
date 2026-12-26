// Kuvo's tools as the program an agent starts (`kuvo-box mcp`) reaches them: by a socket of this
// account's alone, a named pipe on Windows.
import { request } from "node:http";
import path from "node:path";

/** Where a computer's tools are, for a program started by a test. (A pipe's name isn't its place:
 *  on Windows, the address an earlier release gave.) */
export const toolDoor = (home, record) => process.platform === "win32"
  ? { KUVO_TOOL_RELAY: `http://127.0.0.1:${record.port}/mcp` }
  : { KUVO_TOOL_SOCKET: path.join(home, "run/agents/tools.sock") };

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
