// An offline group with a transcript in the released disk format. Read and edit
// the same kept group through both resident binaries, then compare their homes.
// Usage: node protocol/conformance/differential/groups-conversation.mjs FOLDER
// KUVO_CONFORMANCE_AREA=agents-claude KUVO_DIFFERENTIAL_CLAUDE=FOLDER/claude.json \
// KUVO_BOX_BIN_A=... KUVO_BOX_BIN_B=... \
// node protocol/conformance/differential FOLDER/seed FOLDER/requests.json
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { write } from "../adapter.mjs";

const [folder]=process.argv.slice(2);
assert.ok(folder,"Give a scratch folder.");
const seed=path.join(folder,"seed"),at="2026-10-22T08:00:00Z";
fs.mkdirSync(seed,{recursive:true,mode:0o700});
write(path.join(seed,"folder-version.json"),'{"version":23}\n');
write(path.join(seed,"box/opencode.json"),"{}\n");
write(path.join(seed,"bin/bot-words.json"),fs.readFileSync(new URL("../../../box/resources/shared/bot-words.json",import.meta.url)));
const sessions={};
for(const [bot,name] of [["bot_ada","Ada"],["bot_ben","Ben"]]){
  const root=path.join(seed,"bots",bot),session="ses_"+bot;
  fs.mkdirSync(path.join(root,"workspace"),{recursive:true});
  write(path.join(root,"bot.json"),JSON.stringify({kuvo:1,id:bot,name,created:at,model:{providerID:"claude-code",id:"opus"}}));
  write(path.join(root,"session"),session);
  write(path.join(root,"via"),"bridge");
  write(path.join(root,"MEMORY.md"),"");
  sessions[session]={model:"opus"};
}
const group={id:"grp_team",name:"Team",members:["bot_ada","bot_ben"],seats:{},heard:{},created:at,viewed:at};
write(path.join(seed,"groups/grp_team/group.json"),JSON.stringify({kuvo:1,status:"active",group},null,2));
write(path.join(seed,"groups/grp_team/messages.json"),JSON.stringify([
  {id:"gm_first",kind:"message",text:"What should we do next?",time:at},
  {id:"gm_ada",kind:"message",author:"bot_ada",text:"Review the notes.",time:"2026-10-22T08:01:00Z"},
  {id:"gm_ben",kind:"message",author:"bot_ben",text:"Agreed.",time:"2026-10-22T08:02:00Z"}
],null,2));
write(path.join(folder,"claude.json"),JSON.stringify({sessions,script:{}}));
const route="kuvo/groups/grp_team",headers={"x-kuvo-from":"app"};
write(path.join(folder,"requests.json"),JSON.stringify([
  {method:"GET",path:"kuvo/groups",headers},
  {method:"GET",path:route,headers},
  {method:"GET",path:route+"/mentions?q=",headers},
  {method:"PATCH",path:route,body:{purpose:"Review the notes"},headers},
  {method:"POST",path:route+"/undo",body:{message:"gm_ben"},headers},
  {method:"GET",path:route,headers},
],null,1));
