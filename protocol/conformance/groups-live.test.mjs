// A live group on two different coding agents, in an isolated account and box.
// The credentials are inputs; only their read-only copies reach the agents.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { headers, seedSession, stopFixtureHolders } from "./claude.mjs";
import { seedCodexSession } from "./codex.mjs";

const binary=boxBinary();
const claude=process.env.KUVO_CONFORMANCE_CLAUDE, codex=process.env.KUVO_CONFORMANCE_CODEX;
const credentials=process.env.KUVO_CONFORMANCE_CLAUDE_CREDENTIALS, account=process.env.KUVO_CONFORMANCE_CLAUDE_ACCOUNT;
const auth=process.env.KUVO_CONFORMANCE_CODEX_AUTH, cache=process.env.KUVO_CONFORMANCE_CODEX_CACHE;

test("a live group hears from Claude Code on Haiku and Codex on GPT-6-Luna",{timeout:300000,
  skip:(!claude||!codex||!credentials||!account||!auth||!cache)?"Set the isolated live Claude and Codex inputs.":binary.typescript?"The live proof uses the Rust resident.":process.platform==="win32"?"The live launcher is on Unix.":false,
},async()=>{
  // Do not use a copied account whose access token is about to expire.
  const claudeBytes=fs.readFileSync(credentials),codexBytes=fs.readFileSync(auth);
  const claudeExpires=JSON.parse(claudeBytes).claudeAiOauth?.expiresAt;
  const codexTokens=JSON.parse(codexBytes).tokens;
  const codexExpires=(() => {
    try {return 1000*JSON.parse(Buffer.from(codexTokens.access_token.split(".")[1],"base64url")).exp;}
    catch {return 0;}
  })();
  assert.ok(claudeExpires>Date.now()+30*60_000,"The Claude access token is too close to expiry.");
  assert.ok(codexExpires>Date.now()+30*60_000,"The Codex access token is too close to expiry.");
  const root=fs.realpathSync(scratch()),home=path.join(root,"box"),relay=await localRelay();
  let resident;
  try {
    privateHome(home);
    const base=isolatedEnv(root), claudeConfig=path.join(base.HOME,".claude"), codexConfig=path.join(base.HOME,".codex");
    for(const config of [claudeConfig,codexConfig])fs.mkdirSync(config,{recursive:true,mode:0o700});
    write(path.join(claudeConfig,".credentials.json"),claudeBytes,{mode:0o400});
    const oauthAccount=JSON.parse(fs.readFileSync(account,"utf8")).oauthAccount;
    write(path.join(claudeConfig,".claude.json"),JSON.stringify({oauthAccount}),{mode:0o400});
    write(path.join(codexConfig,"auth.json"),codexBytes,{mode:0o400});
    fs.copyFileSync(cache,path.join(codexConfig,"models_cache.json"));
    const bin=path.join(base.HOME,".local","bin");
    for(const [name,program] of [["claude",claude],["codex",codex]])write(path.join(bin,name),`#!/bin/sh\nexec "${program}" "$@"\n`,{mode:0o755});
    const env={...base,CLAUDE_CONFIG_DIR:claudeConfig,CODEX_HOME:codexConfig,KUVO_TEST_PATH_ONLY:"1",KUVO_SANDBOX:"off",PATH:[bin,"/usr/bin:/bin"].join(path.delimiter)};
    write(path.join(home,"folder-version.json"),'{"version":23}\n');
    write(path.join(home,"box","opencode.json"),"{}\n");
    write(path.join(home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
    for(const [bot,name,providerID,id,seed] of [
      ["bot_ada","Ada","claude-code","haiku",seedSession],
      ["bot_ben","Ben","codex-cli","gpt-6-luna",seedCodexSession],
    ]){
      const folder=path.join(home,"bots",bot),directory=path.join(folder,"workspace"),session="ses_"+bot;
      fs.mkdirSync(directory,{recursive:true});
      seed(home,session,{directory,model:id});
      write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id:bot,name,model:{providerID,id},created:"2026-10-22T08:00:00Z"}));
      write(path.join(folder,"session"),session);
      write(path.join(folder,"via"),"bridge");
      write(path.join(folder,"directory"),directory);
      write(path.join(folder,"MEMORY.md"),"");
    }
    resident=startBox({binary,home,env,relay});
    const listener=await resident.ready();
    const ask=(method,route,body)=>request(listener,method,route,body,headers,60000);
    const made=await ask("POST","kuvo/groups",{name:"Hello",members:["bot_ada","bot_ben"]});
    assert.equal(made.status,201,made.text);
    const route=`kuvo/groups/${made.json.group.id}`;
    const sent=await ask("POST",route,{text:"Ada and Ben: please each say hello in one short sentence, once. Do not use tools; if you have already said hello, reply PASS."});
    assert.equal(sent.status,200,sent.text);
    let chat;
    await until(async()=>{
      chat=(await ask("GET",route)).json;
      return ["bot_ada","bot_ben"].every(bot=>chat?.messages?.some(message=>message.author===bot&&message.kind==="message"));
    },()=>`Both real agents did not answer the group: ${JSON.stringify(chat)}\n${resident.log()}`,180000,500);
    await ask("POST",route+"/stop",{});
    assert.ok(chat.messages.some(message=>message.author==="bot_ada"&&message.text.trim()));
    assert.ok(chat.messages.some(message=>message.author==="bot_ben"&&message.text.trim()));
    const kept=JSON.parse(fs.readFileSync(path.join(home,"groups",made.json.group.id,"group.json"),"utf8"));
    for(const [bot,providerID,model] of [["bot_ada","claude-code","haiku"],["bot_ben","codex-cli","gpt-6-luna"]]){
      const seat=JSON.parse(fs.readFileSync(path.join(home,"agents/sessions",kept.group.seats[bot],"session.json"),"utf8"));
      assert.equal(seat.model.providerID,providerID);assert.equal(seat.model.id,model);
    }
    assert.ok(fs.readFileSync(path.join(claudeConfig,".credentials.json")).equals(claudeBytes),"The copied Claude sign-in changed.");
    assert.ok(fs.readFileSync(path.join(codexConfig,"auth.json")).equals(codexBytes),"The copied Codex sign-in changed.");
    console.log("Live: Claude Code (Haiku) and Codex (GPT-6-Luna) each answered one group message.");
    await ask("DELETE",route);
  }finally{
    await resident?.stop();await stopFixtureHolders(home);await relay.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:5});
  }
});
