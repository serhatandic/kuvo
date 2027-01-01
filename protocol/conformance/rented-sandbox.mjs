// A sandbox a setup rents, without the provider: the account service that sells it to the main
// computer and the broker its guest claims from.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { accountStandIn } from "./account-stand-in.mjs";

/**
 * `mainEnv` and `guestEnv`: what the main computer and the sandbox run with. `rent(ask)`: signs the main
 * in and pays. `rental`: what the service knows, and how often it was asked for a claim (`claims`).
 */
export async function rentedSandbox(t, id = "sbx_fixture") {
  const rental = { id, bound: undefined, key: undefined, joined: false, setup: undefined, claims: 0, drains: 0 };
  const service = await accountStandIn(t, { id, connections: () => [rental.key, !!rental.revoked], answer: (method, url, body) => {
    if (url === `/v1/rentals/${rental.id}`) return { setupId: rental.setup, holdId: "checkout-1", computerKey: rental.key, paid: !rental.revoked, revoke: !!rental.revoked,
      joined: rental.joined, ...(rental.bound ? { invitationUntil: rental.bound.invitationUntil } : {}),
      ...(rental.checkingJoin ? { phase: "checking_join", invitationUntil: 0 } : {}) };
    if (url === `/v1/rentals/${rental.id}/bind`) {
      if (rental.missBind) { rental.missBind = false; return; }
      return rental.bound = body;
    }
    if (url === `/v1/rentals/${rental.id}/joined`) {
      if (rental.delayJoin) { rental.checkingJoin = true; return; }
      rental.checkingJoin = false;
      rental.activation = body.activation;
      return { joined: rental.joined = true };
    }
  } });
  const broker = createServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks));
    if (request.url.endsWith("/claim")) {
      rental.claims++;
      rental.key = body.computerKey;
      return response.end(JSON.stringify({ brokerKey: Buffer.alloc(32, 7).toString("base64url") }));
    }
    if (body.drained === true) rental.drains++;
    response.end(JSON.stringify({ paid: true, mayWork: true, demandRevision: 1, serverAt: 1, paidUntil: 3600001,
      setupId: rental.setup, confirmed: rental.reportConfirmed, activation: rental.reportConfirmed ? rental.bound?.invitation : rental.activation,
      invitation: rental.waiting || rental.joined ? undefined : rental.bound?.invitation }));
  });
  await new Promise(resolve => broker.listen(0, "127.0.0.1", resolve));
  // (A computer still running keeps its connection in use: closing alone would wait for it.)
  t.after(() => new Promise(resolve => { broker.close(resolve); broker.closeAllConnections(); }));
  return {
    rental, service,
    mainEnv: { KUVO_TEST_ACCOUNT_URL: service.url, KUVO_TEST_RENTAL_BROKER: "1" },
    guestEnv: { KUVO_RENTAL_ID: id, KUVO_RENTAL_BROKER: `http://127.0.0.1:${broker.address().port}`, KUVO_RENTAL_CLAIM: "fixture-claim" },
    async rent(ask, { pay = true, count } = {}) {
      rental.setup = (await ask("GET", "kuvo/setup")).json.setup;
      const account = async (route, body, status) => {
        const reply = await ask("POST", "kuvo/account/" + route, body, { "x-kuvo-from": "mac" });
        assert.equal(reply.status, status, reply.text);
        return reply.json;
      };
      const { challengeId } = await account("signin/start", { email: "test@example.invalid" }, 202);
      await account("signin/verify", { challengeId, code: "ABCD1234" }, 200);
      const { id } = await account("holds", { plan: "pro", billing: "monthly", count }, 201);
      if (pay) service.pay(id);
      return id;
    },
  };
}
