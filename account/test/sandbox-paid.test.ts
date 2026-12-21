// The page Creem sends the buyer's browser to once a sandbox is paid: the service's own, on its
// public address, with nothing to sign in for and nothing read from the request.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { describe, it } from "node:test";
import { parseConfig } from "../src/config.ts";
import { call, testEnv, useService } from "./http.ts";

useService();

const WORDS = "Your sandbox is getting ready in Kuvo, where it shows under Computers as “Getting ready…”. You can close this tab.";

describe("the after-payment page", () => {
  it("answers anyone with a plain page saying the payment is in, kept out of search engines", async () => {
    const page = await call("GET", "/v1/sandbox/paid");
    assert.equal(page.status, 200);
    assert.match(page.headers.get("content-type") ?? "", /^text\/html; charset=utf-8$/);
    assert.ok(page.text.includes("<h1>Payment received.</h1>"), page.text);
    assert.ok(page.text.includes(WORDS), page.text);
    assert.ok(page.text.includes(`<meta name="robots" content="noindex">`));
    assert.equal(page.headers.get("x-robots-tag"), "noindex");
    assert.match(page.text, /<title>[^<]+<\/title>/);
    assert.equal(page.headers.get("referrer-policy"), "no-referrer");
  });

  it("shows the Kuvo logo above the title without loading anything else", async () => {
    const page = await call("GET", "/v1/sandbox/paid");
    assert.match(page.text, /<svg\b[^>]*aria-label="Kuvo"[^>]*>.*?<path\b.*?<\/svg>\s*<h1>/s);
    assert.doesNotMatch(page.text, /<script|<link|<img|<image|\b(?:src|srcset|href)\s*=|@import|url\((?!#)/i);
    const style = page.text.match(/<style>(.*?)<\/style>/s)?.[1];
    assert.ok(style);
    const hash = createHash("sha256").update(style).digest("base64");
    assert.equal(page.headers.get("content-security-policy"),
      `default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; style-src 'sha256-${hash}'`);
  });

  it("is the same page whatever Creem adds to the address, echoing none of it", async () => {
    const plain = await call("GET", "/v1/sandbox/paid");
    const marker = "chk_<b>marker</b>";
    const withQuery = await call("GET", `/v1/sandbox/paid?checkout_id=${encodeURIComponent(marker)}&order_id=ord_1&signature=abc`, { token: "kas_not_a_session" });
    assert.equal(withQuery.status, 200);
    assert.equal(withQuery.text, plain.text);
    assert.ok(!withQuery.text.includes("marker"));
    assert.ok(!withQuery.text.includes("ord_1"));
  });

  it("is only a page to read", async () => {
    assert.equal((await call("POST", "/v1/sandbox/paid", { body: {} })).status, 405);
  });

  it("is where Creem sends the buyer unless CHECKOUT_SUCCESS_URL says otherwise, which must still be https", () => {
    assert.equal(parseConfig(testEnv({ PUBLIC_BASE_URL: "https://api.kuvo.run" })).creem.successUrl, "https://api.kuvo.run/v1/sandbox/paid");
    assert.equal(parseConfig(testEnv({ PUBLIC_BASE_URL: "https://api.kuvo.run", CHECKOUT_SUCCESS_URL: "" })).creem.successUrl, "https://api.kuvo.run/v1/sandbox/paid");
    assert.equal(parseConfig(testEnv({ CHECKOUT_SUCCESS_URL: "https://example.com/paid" })).creem.successUrl, "https://example.com/paid");
    assert.throws(() => parseConfig(testEnv({ CHECKOUT_SUCCESS_URL: "http://example.com/paid" })), /CHECKOUT_SUCCESS_URL must be https/);
    assert.throws(() => parseConfig(testEnv({ CHECKOUT_SUCCESS_URL: "not a url" })), /CHECKOUT_SUCCESS_URL must be a URL/);
  });
});
