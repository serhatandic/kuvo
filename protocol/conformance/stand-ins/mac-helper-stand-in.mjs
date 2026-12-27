// Kuvo Helper's part for a computer of the Mac app's: its keys, which its setup's file never has, and
// new ones as it joins again.
import { createHmac, createPrivateKey, createPublicKey, randomBytes } from "node:crypto";
import http from "node:http";
import path from "node:path";
import { readJSON, write } from "../adapter.mjs";

const own = () => {
  const [key, sign, secret] = [32, 32, 32].map(length => randomBytes(length).toString("base64url"));
  const seed = Buffer.concat([Buffer.from("302e020100300506032b656e04220420", "hex"), Buffer.from(key, "base64url")]);
  const known = createPublicKey(createPrivateKey({ key: seed, format: "der", type: "pkcs8" })).export({ format: "jwk" }).x;
  return { known, keys: { key, sign, secret } };
};

/** Makes the computer at `home` the Mac app's, before it first starts. */
export async function macHelper(t, home) {
  const password = "a-disposable-test-password";
  let active = own(), pending;
  const host = http.createServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks));
    const answer = (status, value) => response.writeHead(status, { "content-type": "application/json", "x-kuvo-host-version": "1" }).end(JSON.stringify(value));
    if (request.url === "/hello") {
      const proof = createHmac("sha256", password).update(`kuvo-host-hello\0${body.nonce}\0${request.headers.host}`).digest("hex");
      return answer(200, { proof });
    }
    if (request.headers.authorization !== `Bearer ${password}`) return answer(403, {});
    const { keyNow } = readJSON(path.join(home, "run/link.json"));
    if (request.url === "/link/rotate") {
      if (body.previous !== active.known) return answer(409, {});
      pending = own();
      return answer(200, pending.keys);
    }
    if (pending && keyNow === pending.known) [active, pending] = [pending, undefined];
    return request.url === "/link/identity" ? answer(200, active.keys) : answer(404, {});
  });
  await new Promise(resolve => host.listen(0, "127.0.0.1", resolve));
  t.after(() => new Promise(resolve => host.close(resolve)));
  write(path.join(home, "box/kind"), "mac");
  write(path.join(home, "run/host.json"), JSON.stringify({ formatVersion: 1, password, url: `http://127.0.0.1:${host.address().port}` }));
}
