// A stand-in MCP server on the web that you sign in to (MCP's OAuth: its protected resource's and
// its authorization server's metadata, a client registered as it asks, PKCE), on 127.0.0.1, for
// the cases that sign in to one of Your Servers. Its tools answer only with the token it gave.
//
// `oauthMcp({page})`: `page` is the sign-in page's address as the server names it (by default its
// own `/authorize`); `browse(opened, {deny})` is the browser on that page: it signs in (or turns it
// down) and answers with the address the page sends the browser back to. `calls` are the MCP calls
// it took, each with the sign-in it came with; `asked` every request's method and path, `tokens`
// each token request's grant type. Its tokens last an hour; `expire()` ends every access token it
// gave (as an hour would), `expireRefresh()` every refresh token too.
//
// Run on its own (`node oauth-mcp.mjs [--page <address>]`), it prints `{url, origin, page}` and
// serves until its input ends; `GET <origin>/calls` answers its calls, `GET <origin>/asked` and
// `GET <origin>/tokens` the others, and `POST <origin>/expire` and `POST <origin>/expire-refresh`
// do as `expire()` and `expireRefresh()`.
import { createHash, randomBytes } from "node:crypto";
import http from "node:http";
import { fileURLToPath } from "node:url";

const base64url = (bytes) => Buffer.from(bytes).toString("base64url");

export async function oauthMcp({ page } = {}) {
  const clients = new Map();
  const codes = new Map();
  const tokens = new Set();
  const refreshTokens = new Set();
  const calls = [];
  const asked = [];
  const granted = [];
  const registrations = [];
  const initializers = [];
  const expire = () => tokens.clear();
  const expireRefresh = () => { tokens.clear(); refreshTokens.clear(); };
  let origin;
  const server = http.createServer(async (request, response) => {
    const at = new URL(request.url, origin);
    let text = "";
    for await (const chunk of request) text += chunk;
    const json = (value, status = 200, headers = {}) => {
      response.writeHead(status, { "content-type": "application/json", ...headers });
      response.end(JSON.stringify(value));
    };
    const form = () => Object.fromEntries(new URLSearchParams(text));
    asked.push(`${request.method} ${at.pathname}`);
    switch (at.pathname) {
      case "/.well-known/oauth-protected-resource":
      case "/.well-known/oauth-protected-resource/mcp":
        return json({ resource: `${origin}/mcp`, authorization_servers: [origin] });
      case "/.well-known/oauth-authorization-server":
        return json({ issuer: origin, authorization_endpoint: page, token_endpoint: `${origin}/token`, registration_endpoint: `${origin}/register`,
          response_types_supported: ["code"], grant_types_supported: ["authorization_code", "refresh_token"], code_challenge_methods_supported: ["S256"], token_endpoint_auth_methods_supported: ["none"] });
      case "/register": {
        const asked = JSON.parse(text || "{}");
        registrations.push(asked);
        const id = `client-${clients.size + 1}`;
        clients.set(id, asked.redirect_uris ?? []);
        return json({ ...asked, client_id: id, token_endpoint_auth_method: "none" }, 201);
      }
      case "/authorize": {
        const returns = at.searchParams.get("redirect_uri");
        const state = at.searchParams.get("state");
        if (!clients.get(at.searchParams.get("client_id"))?.includes(returns) || at.searchParams.get("code_challenge_method") !== "S256") return json({ error: "invalid_request" }, 400);
        const back = new URL(returns);
        if (at.searchParams.get("deny") === "1") back.searchParams.set("error", "access_denied");
        else {
          const code = base64url(randomBytes(12));
          codes.set(code, { challenge: at.searchParams.get("code_challenge"), returns });
          back.searchParams.set("code", code);
        }
        back.searchParams.set("state", state);
        response.writeHead(302, { location: back.href });
        return response.end();
      }
      case "/token": {
        const given = form();
        if (given.grant_type === "authorization_code") {
          const kept = codes.get(given.code);
          codes.delete(given.code);
          if (!kept || kept.returns !== given.redirect_uri || base64url(createHash("sha256").update(given.code_verifier ?? "").digest()) !== kept.challenge) return json({ error: "invalid_grant" }, 400);
        } else if (given.grant_type !== "refresh_token") return json({ error: "unsupported_grant_type" }, 400);
        else if (!refreshTokens.delete(given.refresh_token) || !clients.has(given.client_id)) return json({ error: "invalid_grant" }, 400);
        granted.push(given.grant_type);
        const token = base64url(randomBytes(12));
        tokens.add(token);
        const refresh = base64url(randomBytes(12));
        refreshTokens.add(refresh);
        return json({ access_token: token, token_type: "Bearer", expires_in: 3600, refresh_token: refresh });
      }
      case "/registrations":
        return json(registrations);
      case "/initializers":
        return json(initializers);
      case "/calls":
        return json(calls);
      case "/asked":
        return json(asked);
      case "/tokens":
        return json(granted);
      case "/expire":
        expire();
        return json({});
      case "/expire-refresh":
        expireRefresh();
        return json({});
      case "/mcp": {
        const authorization = request.headers.authorization ?? "";
        if (request.method === "POST") {
          const message = JSON.parse(text || "{}");
          if (message.method === "initialize" && message.params?.clientInfo) initializers.push(message.params.clientInfo);
        }
        if (!tokens.has(authorization.replace(/^Bearer /, ""))) {
          return json({ error: "invalid_token" }, 401, { "www-authenticate": `Bearer resource_metadata="${origin}/.well-known/oauth-protected-resource"` });
        }
        if (request.method !== "POST") { response.writeHead(405); return response.end(); }
        const message = JSON.parse(text || "{}");
        calls.push({ method: message.method, authorization });
        if (message.id === undefined) { response.writeHead(202); return response.end(); }
        const result = message.method === "initialize"
          ? { protocolVersion: message.params?.protocolVersion ?? "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "stand-in", version: "1" } }
          : message.method === "tools/list"
            ? { tools: [{ name: "list_zones", description: "Lists your zones.", inputSchema: { type: "object", properties: {} } }] }
            : message.method === "tools/call" ? { content: [{ type: "text", text: "example.com" }] } : {};
        return json({ jsonrpc: "2.0", id: message.id, result }, 200, { "mcp-session-id": "stand-in" });
      }
    }
    response.writeHead(404);
    response.end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  origin = `http://127.0.0.1:${server.address().port}`;
  page ??= `${origin}/authorize`;
  return {
    url: `${origin}/mcp`,
    origin,
    page,
    calls,
    asked,
    tokens: granted,
    registrations,
    initializers,
    expire,
    expireRefresh,
    /** The browser on the sign-in page `opened`: the address it's sent back to. */
    async browse(opened, { deny = false } = {}) {
      if (!opened.startsWith(`${page}?`)) throw new Error(`Not this server's sign-in page: ${opened}`);
      const at = new URL(`${origin}/authorize${opened.slice(page.length)}`);
      if (deny) at.searchParams.set("deny", "1");
      const answer = await fetch(at, { redirect: "manual" });
      if (answer.status !== 302) throw new Error(`Its sign-in page answered ${answer.status}: ${await answer.text()}`);
      return answer.headers.get("location");
    },
    close: () => new Promise((resolve) => { server.closeAllConnections(); server.close(resolve); }),
  };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const at = process.argv.indexOf("--page");
  const served = await oauthMcp({ page: at > 0 ? process.argv[at + 1] : undefined });
  console.log(JSON.stringify({ url: served.url, origin: served.origin, page: served.page }));
  process.stdin.on("end", () => served.close().then(() => process.exit(0)));
  process.stdin.resume();
}
