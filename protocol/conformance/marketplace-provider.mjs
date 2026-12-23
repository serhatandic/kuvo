// A stand-in service on this computer that's signed in to, takes a key or needs neither, by path. Only
// a box with the fixture feature trusts its certificate (KUVO_TEST_MARKETPLACE_TLS=1).
import assert from "node:assert/strict";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import { createHash, randomUUID } from "node:crypto";
import { once } from "node:events";

const tls = new URL("../../box/crates/kuvo_services/src/marketplace/test-tls/", import.meta.url);
const ca = fs.readFileSync(new URL("ca.pem", tls));
export const tokenFixture = "token-mcp-fixture-5571-only-for-this-test";

export async function oauth(t, {cloudflareRecording = false} = {}) {
  const codes = new Map(), issued = [], tokenCalls = [];
  // What the one without a sign-in says of itself: its tools, and what each answers.
  const open = {instructions: undefined, tools: [], answer: ""};
  let refuse = false;
  let origin;
  let initializers = 0;
  const server = https.createServer({
    key: fs.readFileSync(new URL("leaf.key", tls)),
    cert: fs.readFileSync(new URL("leaf.pem", tls)),
  }, async (req, res) => {
    const u = new URL(req.url, origin);
    const json = (status, value) => {
      res.writeHead(status, {"content-type":"application/json"});
      res.end(JSON.stringify(value));
    };
    switch (u.pathname) {
      case "/token-mcp": {
        // A token integration's service: only its fixture token is taken (#5571).
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        if (req.headers.authorization !== "Bearer " + tokenFixture) return json(401, {error:"bad token"});
        const message = JSON.parse(Buffer.concat(chunks).toString() || "{}");
        tokenCalls.push(message.method);
        if (message.method === "initialize") {
          res.writeHead(200, {"content-type":"application/json", "mcp-session-id":"fixture-session"});
          return res.end(JSON.stringify({jsonrpc:"2.0", id:message.id, result:{protocolVersion:"2025-06-18", capabilities:{tools:{}}, serverInfo:{name:"Token fixture",version:"1"}}}));
        }
        if (message.method === "notifications/initialized") { res.writeHead(202); return res.end(); }
        if (req.headers["mcp-session-id"] !== "fixture-session") return json(404, {error:"no such session"});
        return json(200, {jsonrpc:"2.0", id:message.id, result:{tools:[]}});
      }
      case "/open-mcp": {
        // One that needs no sign-in, by its own name.
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        const message = JSON.parse(Buffer.concat(chunks).toString() || "{}");
        if (message.method === "notifications/initialized") { res.writeHead(202); return res.end(); }
        const result = message.method === "initialize" ? {protocolVersion:"2025-06-18", capabilities:{tools:{}}, serverInfo:{name:"Tide Tables",version:"1"}, instructions:open.instructions}
          : message.method === "tools/call" ? {content:[{type:"text", text:open.answer}]} : {tools:open.tools};
        return json(200, {jsonrpc:"2.0", id:message.id, result});
      }
      case "/github-mcp/":
        req.resume();
        if (req.headers.authorization === "Bearer fixture-personal-access-token") {
          return json(200, {jsonrpc:"2.0", id:1, result:{protocolVersion:"2025-06-18", capabilities:{}, serverInfo:{name:"GitHub fixture",version:"1"}}});
        }
        res.writeHead(401, {
          "content-type":"text/plain",
          "www-authenticate":`Bearer error="invalid_request", error_description="No access token was provided in this request", resource_metadata="${origin}/.well-known/oauth-protected-resource/github-mcp/"`,
        });
        return res.end("bad request: missing required Authorization header");
      case "/.well-known/oauth-protected-resource/github-mcp/":
        return json(200, {resource:origin+"/github-mcp/", authorization_servers:[origin+"/login/oauth"]});
      case "/.well-known/oauth-authorization-server/login/oauth":
        return json(200, {issuer:origin+"/login/oauth", authorization_endpoint:origin+"/login/oauth/authorize", token_endpoint:origin+"/login/oauth/access_token",code_challenge_methods_supported:["S256"],scopes_supported:["offline_access"]});
      case "/mcp":
        // The captured Cloudflare challenge has no response body.
        if (cloudflareRecording) {
          initializers++;
          assert.equal(req.method,"POST");
          assert.equal(req.headers.accept,"application/json, text/event-stream");
          const chunks = [];
          for await (const chunk of req) chunks.push(chunk);
          assert.equal(JSON.parse(Buffer.concat(chunks)).method,"initialize");
          res.writeHead(401, {
            "cache-control":"no-store",
            "www-authenticate":`Bearer realm="OAuth", resource_metadata="${origin}/.well-known/oauth-protected-resource/mcp", scope="user:read account:read"`,
          });
          return res.end();
        }
        // No tools needed for these sign-in tests. Consume the initialize body.
        req.resume();
        return json(401, {error:"sign-in needed"});
      case "/.well-known/oauth-protected-resource/mcp":
        if (cloudflareRecording) return json(200, {
          resource:origin+"/mcp",authorization_servers:[origin],scopes_supported:["user:read","account:read"],
          bearer_methods_supported:["header"],resource_name:"Cloudflare API MCP Server",
        });
        return json(404, {});
      case "/.well-known/oauth-protected-resource":
        return json(200, {authorization_servers:[origin]});
      case "/.well-known/oauth-authorization-server":
        return json(200, {
          issuer:origin,authorization_endpoint:origin+"/authorize", token_endpoint:origin+"/token", registration_endpoint:origin+"/register",
          ...(cloudflareRecording ? {protected_resources:[origin+"/mcp"],code_challenge_methods_supported:["S256"],client_id_metadata_document_supported:true} : {}),
        });
      case "/register":
        req.resume();
        return json(201, {client_id:"fixture-client"});
      case "/authorize": {
        const q = u.searchParams;
        assert.equal(q.get("code_challenge_method"), "S256");
        const back = new URL(q.get("redirect_uri"));
        assert.equal(back.hostname, "127.0.0.1");
        assert.equal(back.pathname, "/marketplace/oauth/callback");
        back.searchParams.set("state", q.get("state"));
        if (refuse) back.searchParams.set("error", "access_denied");
        else {
          const code = randomUUID();
          codes.set(code, {redirect:q.get("redirect_uri"), challenge:q.get("code_challenge")});
          back.searchParams.set("code", code);
        }
        res.writeHead(302, {location: back.href});
        return res.end();
      }
      case "/token": {
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        const fields = new URLSearchParams(Buffer.concat(chunks).toString());
        const record = codes.get(fields.get("code"));
        codes.delete(fields.get("code"));
        if (!record || record.redirect !== fields.get("redirect_uri") ||
          record.challenge !== createHash("sha256").update(fields.get("code_verifier")).digest("base64url")) {
          return json(400, {error:"invalid_grant"});
        }
        const token = randomUUID();
        issued.push(token);
        return json(200, {access_token:token, refresh_token:randomUUID(), expires_in:3600});
      }
      default: return json(404, {});
    }
  });
  if (cloudflareRecording) server.once("connection", socket => socket.destroy());
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  origin = "https://localhost:" + server.address().port;
  t.after(() => new Promise(resolve => {
    server.close(resolve);
    server.closeAllConnections();
  }));
  const browser = address => new Promise((resolve, reject) => {
    const url = new URL(address);
    const secure = url.protocol === "https:";
    const client = secure ? https : http;
    client.get(url, {
      ...(secure ? {ca, lookup: (_, options, done) => {
        if (options.all) done(null, [{address:"127.0.0.1", family:4}]);
        else done(null,"127.0.0.1",4);
      }} : {}),
    }, res => {
      res.resume();
      res.on("end", () => resolve({status:res.statusCode, location:res.headers.location}));
    }).on("error", reject);
  });
  return {
    open, url: origin + "/mcp", openUrl: origin + "/open-mcp", tokenUrl: origin + "/token-mcp", tokenCalls, issued, browser, get initializers() { return initializers; },
    refuse(on) { refuse = on; },
  };
}
