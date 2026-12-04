// An offline legacy parent, its child and two side questions, for the same six reads on both boxes.
// node protocol/conformance/differential/continuity-read.mjs FOLDER
// KUVO_CONFORMANCE_AREA=agents-claude KUVO_BOX_BIN_A=/path/to/extracted/released/bin/kuvo-link.js \
//   KUVO_BOX_BIN_B=box/target/debug/kuvo-box node protocol/conformance/differential FOLDER/seed FOLDER/requests.json
import fs from 'node:fs';import path from 'node:path';
import {write,readJSON} from '../adapter.mjs';
import {seedSession} from '../claude.mjs';
import {seedPeerSetup} from '../peer-fixture.mjs';
const root=process.argv[2],home=path.join(root,'seed');fs.mkdirSync(home,{recursive:true,mode:0o700});
seedPeerSetup(home,'http://127.0.0.1:1');
write(path.join(home,'box/opencode.json'),'{}\n');
const parent='ses_continuity_parent',child='ses_continuity_child';
for(const id of [parent,child]) seedSession(home,id,{directory:'/fixture/workspace',model:'opus'});
const childHeader=path.join(home,'agents/sessions',child,'session.json');
write(childHeader,JSON.stringify({...readJSON(childHeader),parentID:parent,title:'Review the parser',metadata:{kuvoSubagent:true,kuvo:{messages:{via:'parent'}},kuvoAgent:'claude-code'}}));
const rows=(id,content)=>write(path.join(home,'agents/sessions',id,'messages.json'),JSON.stringify(content));
rows(parent,[{type:'user',id:'msg_p1',time:{created:1},text:'Review the parser.'},{type:'assistant',id:'msg_p2',agent:'build',model:{providerID:'claude-code',id:'opus'},time:{created:2,completed:3},content:[{type:'tool',id:'task_p1',name:'subagent',state:{status:'completed',input:{description:'Review the parser'},content:[],metadata:{sessionID:child}}},{type:'text',id:'part_p1',text:'The review is done.'}]},{type:'idle',id:'msg_p3',time:{created:4},outcome:'succeeded'}]);
rows(child,[{type:'user',id:'msg_c1',time:{created:2},text:'Review the parser.'},{type:'assistant',id:'msg_c2',agent:'reviewer',model:{providerID:'claude-code',id:'opus'},time:{created:3,completed:4},content:[{type:'text',id:'part_c1',text:'Reads a token.'}]},{type:'idle',id:'msg_c3',time:{created:5},outcome:'succeeded'}]);
write(path.join(home,'agents/side-questions.json'),JSON.stringify([{id:'btw_old',session:parent,question:'What was the task?',files:['example.txt'],attached:[{name:'example.txt',text:'Token.'}],state:'answered',answer:'Review the parser.',asked:10,answered:11},{id:'btw_next',session:parent,thread:'btw_old',question:'And its answer?',state:'answered',answer:'Reads a token.',asked:12,answered:13}]));
const base='kuvo/agents/api/session/',side='kuvo/agents/api/kuvo/btw/'+parent,headers={'x-kuvo-from':'app'};
write(path.join(root,'requests.json'),JSON.stringify([base+parent+'?context=0',base+parent+'/message?order=asc',base+child+'?context=0',base+child+'/message?order=asc',side,side+'/threads'].map(path=>({method:'GET',path,headers})),null,2));
