import http from "node:http";
import { createHash } from "node:crypto";
import assert from "node:assert/strict";

// Mirrors the account service contract, plus the provisioning and checkout-status fields
// agreed for the app. Payment and provisioning are advanced explicitly by the scenario.
export async function accountStandIn(t, rental = undefined) {
  let authenticated = false, soldOut = false, paused = false, waiting = false, counter = 0, unavailable = false, reads = 0, signIns = 0, extra = false, newerPlan = false, tooOften = false;
  const missing = new Set();
  // A newer service: every object it answers with carries a field the box doesn't know, and
  // perhaps lacks one the box requires.
  const answered = value => Array.isArray(value) ? value.map(answered)
    : value && typeof value === "object" ? Object.fromEntries([...Object.entries(value).filter(([key]) => !missing.has(key)).map(([key, item]) => [key, answered(item)]), ...(extra ? [["addedLater", { by: "a newer service" }]] : [])])
    : value;
  const holds = new Map(), subscriptions = [], requests = [], heard = [];
  let holder = null, token = "fixture-token", sessionId = "session-1";
  let offlineLookup = false, monthly = 4900;
  const end = new Date(Date.now() + 30 * 86400000).toISOString();
  const account = { id: "account-1", email: "test@example.invalid" };
  const server = http.createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks)) : {};
    const reply = (status, value) => { res.writeHead(status, {"content-type":"application/json"}); res.end(value === undefined ? "" : JSON.stringify(status < 400 ? answered(value) : value)); };
    const route = req.method + " " + req.url;
    requests.push({ route });
    if (route === "POST /v1/signin/holder" && offlineLookup) return reply(503, {});
    if (route === "POST /v1/signin/holder") return reply(200, { holder: authenticated ? holder : null });
    if (route === "POST /v1/signin/verify" && body.code === "ABCD1234") holder = body.holder;
    if (req.headers["kuvo-plan-revision"] && ["GET /v1/me","GET /v1/subscriptions"].includes(route)) {
      res.setHeader("kuvo-plan-revision", createHash("sha256").update(JSON.stringify([subscriptions,rental?.connections?.()], (key, value) => key === "changes" ? undefined : value)).digest("hex"));
    }
    if (route === "GET /v1/availability") return reply(200, { sales: paused ? "paused" : "open", sandboxLimit: 5, plans: ["starter","pro","max"].map((id,i) => ({id, name: ["Small","Medium","Large"][i], units: 2**i, currency:"USD", monthlyCents:[1900,monthly,9900][i],yearlyCents:[19000,49000,99000][i],available:!soldOut && !paused, includesLicence:i>0, launchPrice:true,cpus:2**(i+1),memoryGb:4*2**i,diskGb:[50,50,110][i]})).concat(newerPlan ? [{id:"ultra",name:"Ultra",units:8,currency:"USD",monthlyCents:19900,yearlyCents:199000,available:true,includesLicence:true}] : []), licence:{name:"Work licence",currency:"USD",monthlyCents:1200,yearlyCents:12000,launchPrice:true} });
    if (route === "POST /v1/signin/start") { assert.ok(req.headers["idempotency-key"]); return reply(202,{challengeId:"challenge-1",expiresAt:end,resendAt:end}); }
    if (route === "POST /v1/signin/verify") { if (body.code !== "ABCD1234") return reply(400,{error:"wrong_code",attemptsLeft:2}); authenticated=true; signIns++; return reply(200,{token:"fixture-token",sessionId:"session-1",account:{...account,created:true}}); }
    if (route === "POST /v1/waitlist" && !req.headers.authorization) {
      if (body.turnstileToken !== "fixture-human") return reply(403,{error:"human_check_failed"});
      if (body.email !== "waitlist@example.invalid") return reply(400,{error:"invalid_email"});
      waiting=true; return reply(202,{joined:true});
    }
    if (route === "POST /v1/signin/recover" && authenticated && body.code === "ABCD1234") {
      token = body.token;
      sessionId = "session-2";
      holder = body.holder;
      return reply(200, { token, sessionId, account:{...account,created:false} });
    }
    if (!authenticated || req.headers.authorization !== "Bearer " + token) return reply(401,{error:"signed_out"});
    if (route === "GET /v1/me" && req.headers["kuvo-account-holder"]) holder = req.headers["kuvo-account-holder"].split(" ")[1];
    // (A scenario's own rented computer: what the service answers about it.)
    if (rental?.holdEnded && route === `POST /v1/rentals/${rental.id}/wake` && body.handover === true) {
      rental.refused = true;
      return reply(409, { error: "subscription_ended" });
    }
    const rented = rental?.answer?.(req.method, req.url, body);
    if (rented) return reply(200, rented);
    if (rental && route === "GET /v1/rentals/sbx_export") return reply(200, rental.view());
    if (rental && route === "GET /v1/rentals/sbx_export/export?format=chunks-v2") return reply(200, { ...rental.manifest(), format: "chunks-v2" });
    if (rental && route === "GET /v1/rentals/sbx_export/export?format=chunks-v1") return reply(200, rental.manifest());
    if (route === "GET /v1/me") return reply(200,{account,sessionId});
    if (route === "GET /v1/sessions") return reply(200,{sessions:[{id:sessionId, label:"Kuvo",createdAt:end,lastUsedAt:end,current:true}]});
    if (route === "DELETE /v1/sessions/" + sessionId) { authenticated=false; return reply(204); }
    if (route === "POST /v1/holds" || route === "POST /v1/licence/checkout") {
      if (paused) return reply(409,{error:"sales_paused"});
      if (body.plan && soldOut) return reply(409,{error:"sold_out"});
      const id = "checkout-" + ++counter;
      // The box checks the payment host even here. Only pay() below advances a test checkout.
      const hold = {id, ...body, state:"pending", expiresAt:end, units:2, checkoutUrl:"https://checkout.creem.io/"+id};
      holds.set(id,hold);
      return reply(201,body.plan ? hold : {requestId:id,checkoutUrl:hold.checkoutUrl});
    }
    // How a buyer heard about Kuvo, after a first purchase.
    if (req.method === "POST" && /^\/v1\/holds\/[^/]+\/heard$/.test(req.url)) {
      if (unavailable) return reply(503,{error:"payments_unavailable"});
      heard.push({ id: req.url.split("/").at(-2), ...body, bytes: Buffer.concat(chunks).length }); return reply(204);
    }
    if (req.url.startsWith("/v1/holds/")) {
      const hold = holds.get(req.url.split("/").at(-1));
      if (!hold) return reply(404,{error:"not_found"});
      if (req.method === "DELETE") { hold.state="cancelled"; return reply(204); }
      // (As in front of the service: when to ask again is only a header.)
      if (tooOften) { res.setHeader("Retry-After", "60"); return reply(429,{error:"rate_limited"}); }
      return reply(200,hold);
    }
    if (route === "GET /v1/subscriptions") { reads++; return unavailable ? reply(503,{error:"payments_unavailable"}) : reply(200,{subscriptions}); }
    if (route === "GET /v1/licence") {
      const sub = subscriptions.find(s=>s.kind==="sandbox" && ["pro","max"].includes(s.sandbox.plan)) ?? subscriptions.find(s=>s.kind==="licence" && s.status==="active");
      return reply(200,{active:!!sub,via:sub ? (sub.kind==="sandbox"?"plan":"subscription") : null,subscriptionId:sub?.id??null});
    }
    if (req.url.startsWith("/v1/subscriptions/")) {
      const [id, action, one] = req.url.split("/").slice(3);
      const sub = subscriptions.find(s=>s.id===id);
      if (!sub) return reply(404,{error:"not_found"});
      if (action==="change") {
        const order = ["starter","pro","max"];
        sub.billing = body.billing;
        const upgrade = body.billing === sub.sandbox.billing && order.indexOf(body.plan) > order.indexOf(sub.sandbox.plan);
        if (upgrade) {
          Object.assign(sub.sandbox,body,{pendingPlan:null,pendingBilling:null});
          if (["pro","max"].includes(sub.sandbox.plan)) subscriptions.filter(s=>s.kind==="licence").forEach(s=>s.status="canceled");
        } else {
          sub.sandbox.pendingPlan = body.plan;
          sub.sandbox.pendingBilling = body.billing;
        }
      }
      const going = sub.sandboxes?.filter(s=>!s.endsAt) ?? [];
      if (action==="cancel") {
        if (sub.sandboxes?.length > 1) return reply(409,{error:"several_sandboxes"});
        sub.status="scheduled_cancel";
      }
      if (action==="sandboxes") {
        if (going.length < 2) sub.status="scheduled_cancel";
        else going.find(s=>s.id===one).endsAt=sub.periodEnd;
        sub.sandbox = sub.sandboxes.find(s=>!s.endsAt);
      }
      return reply(200,sub);
    }
    if (route === "POST /v1/waitlist") { waiting=true; return reply(202,{joined:true}); }
    if (route === "DELETE /v1/waitlist") { waiting=false; return reply(204); }
    if (route === "POST /v1/billing/portal") return reply(200,{url:"https://creem.io/my-orders/login/fixture"});
    return reply(404,{error:"not_found"});
  });
  await new Promise(resolve=>server.listen(0,"127.0.0.1",resolve));
  t.after(()=>new Promise(resolve=>{server.close(resolve);server.closeAllConnections();}));
  return {
    requests,
    heard,
    holderUnavailable(value){ offlineLookup = value; },
    retire(){ authenticated = false; },
    offer(price, max){
      monthly = price;
      subscriptions[0].changes = {starter:"room", pro:"room", max};
    },
    anotherSandbox(id = "sbx_other", ended = false){
      const first = subscriptions[0];
      const computerKey = Buffer.alloc(32, subscriptions.length).toString("base64url");
      subscriptions.push({...first, id:"sub_"+id, status:ended ? "canceled" : "active",
        sandbox:{...first.sandbox, id, state:ended ? "ended" : "ready", computerKey}});
    },
    url:"http://127.0.0.1:"+server.address().port,
    pay(id) {
      const hold = holds.get(id); assert.ok(hold); hold.state="paid"; if (!subscriptions.length) hold.askHeard = true;
      const sandbox = hold.plan ? {id:rental?.id ?? "sandbox-"+(subscriptions.filter(s=>s.sandbox).length+1),name:"runner",plan:hold.plan,billing:hold.billing,state:"starting",pendingPlan:null,pendingBilling:null,overCapacity:false,region:"test-region"} : null;
      const sandboxes = hold.count ? Array.from({length:hold.count},(_, i)=>({
        ...sandbox, id:rental?.id ? (i ? rental.id+"_"+(i+1) : rental.id) : "sandbox-"+(i+1),
        name:"runner-"+(i+1), state:rental?.id ? "starting" : "ready", computerKey:null, endsAt:null
      })) : undefined;
      subscriptions.push({id:"sub-"+id,kind:sandbox?"sandbox":"licence",status:"active",billing:hold.billing,periodEnd:end,sandbox:sandboxes?.[0]??sandbox,sandboxes,...(sandboxes && {changes:{starter:"room",pro:"room",max:"sold_out"}})});
      if (sandbox && ["pro","max"].includes(sandbox.plan)) subscriptions.filter(s=>s.kind==="licence").forEach(s=>s.status="canceled");
    },
    endRental(details){Object.assign(subscriptions.find(s=>s.sandbox).sandbox,{state:"ended"}, details);},
    setSleeping(sleeping){subscriptions.find(s=>s.sandbox).sandbox.sleeping=sleeping;},
    ready(computerKey){Object.assign(subscriptions.find(s=>s.sandbox).sandbox,{state:"ready",computerKey});},
    renew(){
      const sub = subscriptions.find(s=>s.sandbox);
      Object.assign(sub.sandbox, {plan:sub.sandbox.pendingPlan,billing:sub.sandbox.pendingBilling,pendingPlan:null,pendingBilling:null});
      sub.periodEnd = "2028-01-01T00:00:00Z";
    },
    // A newer service: a plan and a sandbox state no box knows yet.
    newerPlan(value){newerPlan=value;},
    migrating(){subscriptions.find(s=>s.sandbox).sandbox.state="migrating";},
    renewalFailed(){const sub=subscriptions.find(s=>s.sandbox);sub.status="past_due";sub.sandbox.state="renewal_failed";},
    decline(id){holds.get(id).state="declined";},
    pause(){const sub=subscriptions.find(s=>s.sandbox);sub.status="paused";sub.sandbox.state="paused";},
    soldOut(){soldOut=true;},
    pauseSales(value){paused=value;},
    unavailable(value){unavailable=value;},
    tooOften(value){tooOften=value;},
    extraFields(value){extra=value;},
    omit(field, value){if (value) missing.add(field); else missing.delete(field);},
    get reads(){return reads;},
    get signIns(){return signIns;},
    get waitlisted(){return waiting;}
  };
}
