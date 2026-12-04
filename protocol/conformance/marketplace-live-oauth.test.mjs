// Opt-in, public MCP discovery through the real resident's Add Integration route.
// No browser is opened, no account signs in, and the resident's home is disposable.
// Run: KUVO_BOX_BIN=box/target/debug/kuvo-box KUVO_LIVE_MCP=1 node --test protocol/conformance/marketplace-live-oauth.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { boxBinary } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const endpoints = [
  "https://mcp.cloudflare.com/mcp",
  "https://api.githubcopilot.com/mcp/",
  "https://mcp.linear.app/mcp",
  "https://mcp.notion.com/mcp",
];
for (const input of endpoints) {
  test(`Add Integration discovers authentication for ${input}`, {
    skip: process.env.KUVO_LIVE_MCP !== "1", timeout: 180000,
  }, async t => {
    assert.equal(boxBinary().typescript, false, "Use the Rust resident");
    const { computer } = await bench(t);
    const box = await computer("Discovery");
    const proc = box.start();
    const call = box.connect(await proc.ready());
    const added = await call("POST", "kuvo/marketplace/apps/custom", {
      input, title: new URL(input).hostname, check: false, codemode: true,
    }, { "x-kuvo-from": "app" }, 150000);
    // Never print generated OAuth state, client credentials or callback values.
    const flow = added.json?.signIn;
    const page = flow?.opens;
    const summary = { status: added.status, message: added.json?.message,
      signInError: added.json?.signInError,
      page: page ? new URL(page).origin + new URL(page).pathname : undefined };
    t.diagnostic(JSON.stringify(summary));
    for (const line of proc.log().split("\n").filter(line => line.includes("Marketplace HTTPS "))) t.diagnostic(line);
    if (new URL(input).hostname === "api.githubcopilot.com") {
      assert.equal(added.status, 400, JSON.stringify(summary));
      assert.match(added.json.message, /needs a key instead of a sign-in.*Authorization header under Advanced/);
      assert.equal(page, undefined);
      return;
    }
    assert.equal(added.status, 200, JSON.stringify(summary));
    assert.ok(page, JSON.stringify(summary));
    assert.equal(new URL(page).protocol, "https:");
    assert.equal(new URL(page).searchParams.get("code_challenge_method"), "S256");
  });
}
