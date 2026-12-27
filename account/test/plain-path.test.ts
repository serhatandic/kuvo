// Exercise the server's original request target and the matching rule in both edge hosts.
import assert from "node:assert/strict";
import { once } from "node:events";
import { readFileSync } from "node:fs";
import { get } from "node:http";
import { test } from "node:test";
import { createHttpServer } from "../src/http.ts";

const plain = ["/", "/admin/", "/.well-known/acme-challenge/a-1", "/v1/rentals/sbx_1/claim",
  "/v1/files/box-1.2.tar.gz", "/v1/me?next=//a/../b&text=%23%20"];
const other = ["//a/a/b", "/a/x/..\\b", "/a//b", "/a/.", "/a/../b", "/a/%2E/b", "/a%2fb", "/a#b", "http://example.org/a"];

test("only plain paths reach the account service, with the query unchanged", async (t) => {
  const seen: string[] = [];
  const server = createHttpServer({
    async handle(request) {
      seen.push(request.url);
      return new Response(null, { status: 204 });
    },
    async everyMinute() {}, async pendingRentalWakes() {}, async releaseMail() {}, async sendPost() { return 0; }, async checkAccess() {},
  }, { trustProxy: false });
  server.listen(0, "127.0.0.1");
  t.after(() => { server.close(); });
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address === "object");
  const { port } = address;
  for (const path of [...plain, ...other]) {
    const status = await new Promise<number | undefined>((resolve, reject) => {
      get({ host: "127.0.0.1", port, path }, res => {
        res.resume();
        resolve(res.statusCode);
      }).on("error", reject);
    });
    assert.equal(status, plain.includes(path) ? 204 : 400, path);
  }
  assert.deepEqual(seen, plain.map(path => "http://account.local" + path));
});

test("the edge accepts the same paths before choosing a location", () => {
  const read = (file: string) => readFileSync(new URL(file, import.meta.url), "utf8");
  const common = read("../../relay/nginx/01-kuvo-common.conf");
  const allow = common.match(/map \$request_uri \$kuvo_plain_path \{\s*default 0;\s*"~([^"]+)" 1;/);
  assert.ok(allow);
  const rule = new RegExp(allow[1]!);
  for (const path of [...plain, ...other]) assert.equal(rule.test(path), plain.includes(path), path);
  for (const host of ["kuvo-account", "kuvo-sandbox-broker"]) {
    const servers = read("../nginx/" + host + ".conf").split(/^server \{/m).slice(1);
    assert.equal(servers.length, 2);
    for (const server of servers) {
      assert.match(server.split(/\n\s*location /)[0]!, /if \(\$kuvo_plain_path = 0\) \{\s*return 400;/);
    }
  }
});
