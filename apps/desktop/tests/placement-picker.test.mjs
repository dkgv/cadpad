// CPU tests for the placement picker: plain-words motion, candidate cards, Choose, instance options, bookkeeping notice.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const src=fileURLToPath(new URL('../src/',import.meta.url));
async function load(){
 await mkdir(path.join(process.cwd(),'target'),{recursive:true});
 const directory=await mkdtemp(path.join(process.cwd(),'target/placement-unit-'));
 const stub={name:'tauri-stub',setup(b){
  b.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'tauri-stub',namespace:'stub'}));
  b.onLoad({filter:/.*/,namespace:'stub'},()=>({contents:'export const invoke=(...args)=>globalThis.__invoke(...args);let next=0;export class Channel{id=++next};',loader:'js'}));
  b.onLoad({filter:/requirements\.css$/},()=>({contents:'',loader:'js'}));
  b.onResolve({filter:/^@cadpad\/viewer\/placed-replay$/},()=>({path:'placed-stub',namespace:'placed-stub'}));
  b.onLoad({filter:/.*/,namespace:'placed-stub'},()=>({contents:'export const decodeBase64=()=>new ArrayBuffer(0);export const placedReplayViewport=(node,scene)=>{globalThis.__scene=scene;globalThis.__poses=[];return {fit(){},focus(){},setPoses(poses){globalThis.__poses.push(poses);},setXray(){},dispose(){}};};',loader:'js'}));
  b.onResolve({filter:/^@cadpad\/viewer$/},()=>({path:'viewer-stub',namespace:'viewer-stub'}));
  b.onLoad({filter:/.*/,namespace:'viewer-stub'},()=>({contents:'export class CadViewport{}',loader:'js'}));
 }};
 const result=await build({stdin:{contents:`export * from './placement-review.ts';export * from './placement-picker.tsx';export * from './requirement-review.ts';export * from './requirement-cards.tsx';`,resolveDir:src,loader:'ts'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[stub]});
 const file=path.join(directory,'module.mjs');await writeFile(file,result.outputFiles[0].text);
 return {module:await import(pathToFileURL(file)),cleanup:()=>rm(directory,{recursive:true,force:true})};
}
function dom(){
 const window=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:window.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 return window;
}

const pose={rotation:[0,0,0,1],translation:[0,0,0]};
const candidate=(over={})=>({candidate_id:'cand_aaaaaaaaaaaa',pose,parts:[],mates:[{kind:'concentric',moving_feature:'cylinder_1',fixed_feature:'cylinder_2'}],
 free:[{kind:'helix',axis_point:[0,0,0],axis:[0,0,1],lead:1.25,range:[0,13.2]}],evidence:['bore fits the thread'],
 distinguishing:['seated against head underside'],penetration_mm:0,contact_area_mm2:42.5,valid:true,problems:[],checked:'sampled',...over});
const fix=(candidates,over={})=>({kind:'choose_placement',question:'How does nut.stl sit on screw.stl?',moving:{entry:'nut.stl',builder:'$file'},fixed:{kind:'model',model:{entry:'screw.stl',builder:'$file'}},candidates,equivalents_collapsed:0,auto_place:null,...over});

test('motion is described in plain words with its range', async()=>{
 const {module:m,cleanup}=await load();
 try{
  assert.equal(m.describeFreedom({kind:'helix',axis_point:[0,0,0],axis:[0,0,1],lead:1.25,range:[0,13.2]}).startsWith('screws along the thread, 0–13.2 mm'),true);
  assert.equal(m.describeFreedom({kind:'spin',axis_point:[0,0,0],axis:[0,0,1],range_deg:null}),'spins freely');
  assert.equal(m.describeFreedom({kind:'spin',axis_point:[0,0,0],axis:[0,0,1],range_deg:[0,360]}),'spins freely');
  assert.equal(m.describeFreedom({kind:'spin',axis_point:[0,0,0],axis:[0,0,1],range_deg:[-10,30]}),'turns about its axis, -10–30°');
  assert.equal(m.describeFreedom({kind:'slide',direction:[0,0,1],range:[-2,5]}),'slides along the z axis, -2–5 mm');
  assert.equal(m.describeFreedom({kind:'slide',direction:[0.6,0.8,0],range:null}),'slides freely along one direction');
  assert.equal(m.describeMotion([]),'Held in place: no free motion.');
  assert.equal(m.describeMotion([{kind:'spin',axis_point:[0,0,0],axis:[0,0,1],range_deg:null}]),'Spins freely.');
  assert.equal(m.describeFreedom({kind:'slide',direction:[1,0,0],range:[0,25.4]},'in'),'slides along the x axis, 0–1 in');
 }finally{await cleanup();}
});

test('placement bookkeeping: only NeedsReview and Dormant raise a notice; errors and clean scans do not', async()=>{
 const {module:m,cleanup}=await load();
 try{
  const scan={changed_instances:['inst_1'],affected_requirements:['req-1'],changes:[
   {instance:'inst_1',placement:'p1',kind:'Refitted',reason:'file edited'},
   {instance:'inst_2',placement:'p2',kind:'Dormant',reason:'nut.stl was deleted'}]};
  assert.equal(m.placementNotice(scan),'A placement needs your attention after files changed outside Cadpad: nut.stl was deleted');
  assert.deepEqual(m.placementAffected(scan),['req-1']);
  assert.equal(m.placementNotice({changes:[{instance:'a',placement:'b',kind:'PathUpdated',reason:''}]}),'');
  assert.equal(m.placementNotice({error:'boom'}),'');
  assert.equal(m.placementNotice(null),'');
  assert.deepEqual(m.placementAffected({error:'boom'}),[]);
  assert.equal(m.collapsedNote(0),'');
  assert.match(m.collapsedNote(12),/12 more options were left out/);
 }finally{await cleanup();}
});

test('needs_placement is a status with text, tone and its own test state', async()=>{
 const {module:m,cleanup}=await load();
 try{
  assert.equal(m.STATUS_TEXT.needs_placement,'Needs placement');
  assert.equal(m.statusTone('needs_placement'),'warn');
  const info={id:'r',name:'n',status:'needs_placement',approval:'approved',text:'t',draft_hash:'h',diagnostics:[],last_result:null};
  assert.equal(m.testState(info,null),'needs_placement');
  const result=m.readResult({status:'needs_placement',reasons:['nut.stl and screw.stl are not placed together any more'],body:{status:'met'}});
  assert.equal(m.testSummary('needs_placement',result),'nut.stl and screw.stl are not placed together any more');
 }finally{await cleanup();}
});

test('cards show facts, motion, contact area and validity; invalid ones are disabled with the reason; Choose places and reports', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();const calls=[];
 globalThis.__invoke=async(command,args)=>{
  calls.push([command,args]);
  if(command==='placement_preview')return {size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))};
  if(command==='place_model')return {instance:'inst_x',saved:[],chosen_by:'user',requirements:[{id:'req-1',ok:true,diagnostics:[]}]};
  throw new Error('unexpected '+command);
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const value=fix([
  candidate({parts:[{path:'screw.stl',pose,moving:false},{path:'nut.stl',pose,moving:true}]}),
  candidate({candidate_id:'cand_bbbbbbbbbbbb',distinguishing:['free along thread 0–13.2 mm'],free:[{kind:'spin',axis_point:[0,0,0],axis:[0,0,1],range_deg:null}],valid:false,problems:['overlaps the fixed side by 0.4 mm at 3 mm']}),
 ],{equivalents_collapsed:11});
 const placed=[];const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.PlacementPicker,{fix:value,requirementId:'req-1',workspace:'ws',onPlaced:()=>placed.push(1)})));
  await act(async()=>{await new Promise(r=>setTimeout(r,20));});
  const text=document.body.textContent;
  assert.match(text,/Where does nut\.stl go on screw\.stl\?/);
  assert.match(text,/2 ways were found, 1 usable/);
  assert.doesNotMatch(text,/cand_|inst_/,'internal ids are never shown');
  assert.match(text,/seated against head underside/);
  assert.match(text,/Screws along the thread, 0–13\.2 mm/);
  assert.match(text,/Spins freely/);
  assert.match(text,/Contact area 42\.5 mm²/);
  assert.match(text,/Overlaps the other part by 0\.4 mm\./);
  assert.match(text,/overlaps the fixed side by 0\.4 mm at 3 mm/,'the engine text stays in the details');
  assert.match(text,/11 more options were left out/);
  assert.doesNotMatch(text,/best|recommend|score/i);
  const buttons=[...document.querySelectorAll('button')].filter(b=>b.textContent==='Choose');
  assert.equal(buttons.length,1);
  assert.equal(buttons[0].disabled,false);
  assert.match(document.querySelector('.rq-place-more summary')?.textContent??'',/1 option can’t be used/);
  assert.ok(document.querySelector('canvas[aria-label]'),'a preview canvas is drawn for the candidate with parts');
  assert.deepEqual(calls.find(([c])=>c==='placement_preview')[1].parts.map(p=>p.moving),[false,true]);
  await act(async()=>{buttons[0].click();await new Promise(r=>setTimeout(r,10));});
  const place=calls.find(([c])=>c==='place_model');
  assert.deepEqual(place[1],{workspace:'ws',candidateId:'cand_aaaaaaaaaaaa',moving:value.moving,fixed:value.fixed,ask:{intent:'any',faces:[]}});
  assert.match(document.body.textContent,/Placed\. The requirement compiles again/);
  assert.equal(placed.length,1);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('a failed placement shows the error and keeps the options', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();
 globalThis.__invoke=async(command)=>{
  if(command==='place_model')throw {code:'INVALID_PLACEMENT',message:'the engine no longer offers cand_aaaaaaaaaaaa'};
  throw new Error('unexpected '+command);
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.PlacementPicker,{fix:fix([candidate()]),requirementId:'req-1',workspace:'ws'})));
  await act(async()=>{[...document.querySelectorAll('button')].find(b=>b.textContent==='Choose').click();await new Promise(r=>setTimeout(r,10));});
  assert.match(document.querySelector('[role=alert]').textContent,/no longer offers/);
  assert.equal([...document.querySelectorAll('button')].find(b=>b.textContent==='Choose').disabled,false);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('a requirement card with E_NEEDS_PLACEMENT and E_INSTANCE_AMBIGUOUS shows both choices; "Use this one" applies the edit in the app, not through the assistant', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();
 const calls=[];
 globalThis.__invoke=async(command,args)=>{
  calls.push([command,args]);
  if(command==='apply_requirement_fix')return {id:'req-1',ok:true,diagnostics:[],was_approved:false,approval:'draft'};
  return {size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))};
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const asks=[],refreshed=[];
 const edit={at:'claims[0].args.against.part.instance',value:'inst_111111111111'};
 const info={id:'req-1',name:'Nut clear of screw',status:'draft',approval:'draft',text:'the nut does not overlap @screw.stl',draft_hash:'r1',draft_hashes:null,print:null,rendered:null,approved:null,last_result:null,
  diagnostics:[
   {code:'E_NEEDS_PLACEMENT',severity:'error',at:'claims[0]',message:'nut.stl and screw.stl are not placed together.',fix:fix([candidate()])},
   {code:'E_INSTANCE_AMBIGUOUS',severity:'error',at:'claims[0].args.against',message:'screw.stl is placed 2 times',fix:{kind:'choose_instance',question:'Which of the 2 placed copies of screw.stl is meant?',options:[
     {instance:'inst_111111111111',distinguishing:['mated to nut.stl by concentric fit'],edit},
     {instance:'inst_222222222222',distinguishing:['not mated to anything'],edit:{...edit,value:'inst_222222222222'}}]}},
  ]};
 const actions={busy:null,agentBusy:false,run:null,approve:()=>{},remove:()=>{},start:()=>{},cancel:()=>{},crossCheck:async()=>({}),ask:p=>{asks.push(p);},editWording:()=>{},replay:async()=>{},placementWorkspace:()=>'ws',refresh:()=>refreshed.push(1)};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.RequirementCard,{info,actions})));
  const text=document.body.textContent;
  assert.match(text,/seated against head underside/);
  assert.match(text,/mated to nut\.stl by concentric fit/);
  assert.match(text,/not mated to anything/);
  const use=[...document.querySelectorAll('button')].filter(b=>b.textContent==='Use this one');
  assert.equal(use.length,2);
  await act(async()=>{use[0].click();await new Promise(r=>setTimeout(r,5));});
  assert.equal(asks.length,0,'nothing is handed to the assistant');
  const apply=calls.find(([c])=>c==='apply_requirement_fix');
  assert.deepEqual(apply[1],{workspace:'ws',requirementId:'req-1',edit});
  assert.equal(refreshed.length,1);
  assert.match(document.body.textContent,/Applied to the draft\. Review it to continue/);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('an approved requirement that needs placement opens with the reason and the options', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();
 globalThis.__invoke=async()=>({size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))});
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const info={id:'req-1',name:'Nut clear of screw',status:'needs_placement',approval:'approved',text:'t',draft_hash:'r1',draft_hashes:null,print:null,rendered:null,approved:{hashes:{requirement:'r',manifest:'m',plan:'p'},rendered:'x',print:{title:'x',sets:[],lines:[],details:[]}},
  last_result:{status:'needs_placement',reasons:['nut.stl is no longer placed on screw.stl'],body:null},
  diagnostics:[{code:'E_NEEDS_PLACEMENT',severity:'error',at:'claims[0]',message:'m',fix:fix([candidate()])}]};
 const actions={busy:null,agentBusy:false,run:null,approve:()=>{},remove:()=>{},start:()=>{},cancel:()=>{},crossCheck:async()=>({}),ask:()=>{},editWording:()=>{},replay:async()=>{},placementWorkspace:()=>'ws',refresh:()=>{}};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.RequirementCard,{info,actions})));
  const text=document.body.textContent;
  assert.match(text,/Needs placement/);
  assert.match(text,/nut\.stl is no longer placed on screw\.stl/);
  assert.match(text,/seated against head underside/);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('applying a copy to an approved requirement says a new draft needs review; a failure is shown inline', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();
 let mode='approved';
 globalThis.__invoke=async(command)=>{
  if(command!=='apply_requirement_fix')throw new Error('unexpected '+command);
  if(mode==='fail')throw {code:'INVALID_FIX',message:'this is not a choice offered for the requirement as it is now'};
  return {id:'req-1',ok:false,diagnostics:[{severity:'error',message:'still ambiguous'}],was_approved:true,approval:'edited_since_approval'};
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const choose={kind:'choose_instance',question:'Which?',options:[{instance:'inst_1',distinguishing:['a'],edit:{at:'claims[0].args.a.part.instance',value:'inst_1'}}]};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.InstancePicker,{fix:choose,requirementId:'req-1',workspace:'ws'})));
  mode='fail';
  await act(async()=>{[...document.querySelectorAll('button')].find(b=>b.textContent==='Use this one').click();await new Promise(r=>setTimeout(r,10));});
  assert.match(document.querySelector('[role=alert]').textContent,/not a choice offered/);
  assert.equal([...document.querySelectorAll('button')].find(b=>b.textContent==='Use this one').disabled,false);
  mode='approved';
  await act(async()=>{[...document.querySelectorAll('button')].find(b=>b.textContent==='Use this one').click();await new Promise(r=>setTimeout(r,10));});
  assert.match(document.body.textContent,/Applied to a new draft\. The approved version is unchanged until you review and approve the draft\..*still has a problem: still ambiguous/);
  assert.equal(document.querySelector('[role=alert]'),null);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('a needs_placement requirement without a stored fix shows a loading state, then the fetched picker', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();const calls=[];let release;
 globalThis.__invoke=async(command,args)=>{
  calls.push([command,args]);
  if(command==='placement_choices_for_requirement')return new Promise(r=>{release=()=>r([fix([candidate()])]);});
  return {size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))};
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const info={id:'req-1',name:'Nut clear of screw',status:'needs_placement',approval:'approved',text:'t',draft_hash:'r1',draft_hashes:null,print:null,rendered:null,approved:{hashes:{requirement:'r',manifest:'m',plan:'p'},rendered:'x',print:{title:'x',sets:[],lines:[],details:[]}},
  last_result:{status:'needs_placement',reasons:['nut.stl is no longer placed on screw.stl'],body:null},diagnostics:[]};
 const actions={busy:null,agentBusy:false,run:null,approve:()=>{},remove:()=>{},start:()=>{},cancel:()=>{},crossCheck:async()=>({}),ask:()=>{},editWording:()=>{},replay:async()=>{},placementWorkspace:()=>'ws',refresh:()=>{}};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.RequirementCard,{info,actions})));
  assert.match(document.body.textContent,/nut\.stl is no longer placed on screw\.stl/);
  assert.ok(document.querySelector('[aria-busy=true][role=status]'),'loading state while the engine looks');
  assert.equal(document.querySelectorAll('button').length>0&&[...document.querySelectorAll('button')].some(b=>b.textContent==='Choose'),false);
  assert.deepEqual(calls.find(([c])=>c==='placement_choices_for_requirement')[1],{workspace:'ws',requirementId:'req-1'});
  await act(async()=>{release();await new Promise(r=>setTimeout(r,10));});
  assert.match(document.body.textContent,/seated against head underside/);
  assert.ok([...document.querySelectorAll('button')].some(b=>b.textContent==='Choose'));
  assert.equal(document.querySelector('[aria-busy=true][role=status]'),null);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('a stored fix is used as is: no fetch', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();const calls=[];
 globalThis.__invoke=async(command)=>{calls.push(command);return {size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))};};
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const info={id:'req-1',name:'n',status:'needs_placement',approval:'approved',text:'t',draft_hash:'r1',draft_hashes:null,print:null,rendered:null,approved:null,last_result:{status:'needs_placement',reasons:[],body:null},
  diagnostics:[{code:'E_NEEDS_PLACEMENT',severity:'error',at:'claims[0]',message:'m',fix:fix([candidate()])}]};
 const actions={busy:null,agentBusy:false,run:null,approve:()=>{},remove:()=>{},start:()=>{},cancel:()=>{},crossCheck:async()=>({}),ask:()=>{},editWording:()=>{},replay:async()=>{},placementWorkspace:()=>'ws',refresh:()=>{}};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.RequirementCard,{info,actions})));
  assert.equal(calls.includes('placement_choices_for_requirement'),false);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('LruCache is bounded and drops the least recently used entry', async()=>{
 const {module:m,cleanup}=await load();
 try{
  assert.equal(m.PREVIEW_CACHE_SIZE,64);
  const cache=new m.LruCache(3);
  for(const key of ['a','b','c'])cache.set(key,key.toUpperCase());
  assert.equal(cache.get('a'),'A');
  cache.set('d','D');
  assert.equal(cache.size,3);
  assert.equal(cache.get('b'),undefined);
  assert.deepEqual(['a','c','d'].map(key=>cache.get(key)),['A','C','D']);
 }finally{await cleanup();}
});

test('a preview is rendered once per request: remounting a card reuses the picture', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();let renders=0;
 globalThis.__invoke=async(command)=>{
  if(command!=='placement_preview')throw new Error('unexpected '+command);
  renders++;return {size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))};
 };
 m.previewCache.clear();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const parts=[{path:'screw.stl',pose,moving:false},{path:'nut.stl',pose,moving:true}];
 const other=[{path:'screw.stl',pose,moving:false},{path:'nut.stl',pose:{...pose,translation:[0,0,5]},moving:true}];
 const show=async(list)=>{
  await act(async()=>root.render(React.createElement(m.PlacementPreview,{workspace:'ws',parts:list,label:'p'})));
  await act(async()=>{await new Promise(r=>setTimeout(r,15));});
 };
 const error=console.error;console.error=()=>{};
 try{
  await show(parts);
  assert.equal(renders,1);
  await act(async()=>root.render(null));
  await show(parts);
  assert.equal(renders,1,'same request: served from memory');
  assert.ok(document.querySelector('canvas'),'and drawn immediately');
  await show(other);
  assert.equal(renders,2,'a different pose is a different request');
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('short reasons for options that cannot be used; names never show instance ids', async()=>{
 const {module:m,cleanup}=await load();
 try{
  assert.match(m.problemSummary(['cannot_verify: the free motion is too large to check at the justified density: slide (361 positions) x spin (6408 positions) multiply to 2313288 positions, over the limit of 6000.']),/^Can’t be checked: it can move too much/);
  assert.match(m.problemSummary(['cannot_verify: an open mesh has no inside, so overlap cannot be judged']),/not a closed solid/);
  assert.equal(m.problemSummary(['overlaps the fixed side by 0.400 mm at 3 mm']),'Overlaps the other part by 0.400 mm.');
  assert.equal(m.modelName({entry:'parts/a/frame.py',builder:'slab5'}),'slab5 (frame.py)');
  assert.equal(m.modelName({entry:'parts/a/beam_near.stl',builder:'$file'}),'beam_near.stl');
  const names=m.placementNames(fix([],{fixed:{kind:'instance',instance:'inst_bfbc1c9f9dd6'}}));
  assert.deepEqual(names,{moving:'nut.stl',fixed:'the placed part'});
  assert.equal(m.placementNames(fix([],{fixed:{kind:'instance',instance:'inst_x'},fixed_name:'slab5 (frame.py)'})).fixed,'slab5 (frame.py)');
 }finally{await cleanup();}
});

test('the engine message for a placement choice is not repeated above the picker', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();
 globalThis.__invoke=async()=>({size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))});
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const info={id:'req-1',name:'n',status:'draft',approval:'draft',text:'t',draft_hash:'r1',draft_hashes:null,print:null,rendered:null,approved:null,last_result:null,
  diagnostics:[{code:'E_NEEDS_PLACEMENT',severity:'error',at:'claims[0]',message:'nut.stl and inst_bfbc1c9f9dd6 are not placed together. The engine found 1 candidate placement(s)',fix:fix([candidate()])}]};
 const actions={busy:null,agentBusy:false,run:null,approve:()=>{},remove:()=>{},start:()=>{},cancel:()=>{},crossCheck:async()=>({}),ask:()=>{},editWording:()=>{},replay:async()=>{},placementWorkspace:()=>'ws',refresh:()=>{}};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.RequirementCard,{info,actions})));
  const text=document.body.textContent;
  assert.doesNotMatch(text,/inst_bfbc1c9f9dd6|engine found/);
  assert.match(text,/Where does nut\.stl go on screw\.stl\?/);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('a picture opens the option in 3D; arrows step through the options without refetching meshes and Choose places it', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();const calls=[];
 m.meshCache.clear();
 globalThis.__invoke=async(command,args)=>{
  calls.push([command,args]);
  if(command==='placement_preview')return {size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))};
  if(command==='placement_meshes')return {parts:args.parts.map(p=>({path:p.path,name:p.path,moving:p.moving,pose:p.pose,positions:'',indices:''}))};
  if(command==='place_model')return {instance:'inst_x',saved:[],chosen_by:'user',requirements:[]};
  throw new Error('unexpected '+command);
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const parts=[{path:'screw.stl',pose,moving:false},{path:'nut.stl',pose,moving:true}];
 const parts2=[{path:'screw.stl',pose,moving:false},{path:'nut.stl',pose:{...pose,translation:[0,0,5]},moving:true}];
 const value=fix([candidate({parts}),candidate({candidate_id:'cand_bbbbbbbbbbbb',parts:parts2})]);
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.PlacementPicker,{fix:value,requirementId:'req-1',workspace:'ws'})));
  await act(async()=>{document.querySelector('button[aria-label="View option 1 in 3D"]').click();await new Promise(r=>setTimeout(r,20));});
  const dialog=document.querySelector('[role=dialog]');
  assert.ok(dialog);
  assert.equal(dialog.querySelector('.eyebrow'),null,'no redundant eyebrow above the title');
  assert.match(dialog.textContent,/Option 1 of 2/);
  assert.match(dialog.textContent,/nut\.stl \(being placed\)/);
  assert.deepEqual(globalThis.__scene.sides.map(side=>side.focus),[false,true]);
  assert.equal(calls.filter(([c])=>c==='placement_meshes').length,1);
  await act(async()=>{document.querySelector('button[aria-label="Next option"]').click();await new Promise(r=>setTimeout(r,10));});
  assert.match(document.querySelector('[role=dialog]').textContent,/Option 2 of 2/);
  assert.equal(calls.filter(([c])=>c==='placement_meshes').length,1,'stepping options reuses cached meshes');
  assert.equal(globalThis.__poses.length,1,'poses are updated in place');
  assert.deepEqual(globalThis.__poses[0][1].translation,[0,0,5]);
  await act(async()=>{[...document.querySelectorAll('[role=dialog] button')].find(b=>b.textContent==='Choose option 2').click();await new Promise(r=>setTimeout(r,10));});
  assert.equal(calls.find(([c])=>c==='place_model')[1].candidateId,'cand_bbbbbbbbbbbb');
  assert.equal(document.querySelector('[role=dialog]'),null,'the 3D view closes once placed');
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('3D option viewer uses the app spinner while loading and Choose shows Placing progress while in flight', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();
 m.meshCache.clear();
 let releaseMeshes,releasePlace;
 globalThis.__invoke=async(command,args)=>{
  if(command==='placement_preview')return {size:8,pixels:btoa(String.fromCharCode(...new Array(8*8*3).fill(0)))};
  if(command==='placement_meshes')return new Promise(r=>{releaseMeshes=()=>r({parts:args.parts.map(p=>({path:p.path,name:p.path,moving:p.moving,pose:p.pose,positions:'',indices:''}))});});
  if(command==='place_model')return new Promise(r=>{releasePlace=()=>r({instance:'inst_x',saved:[],chosen_by:'user',requirements:[{id:'req-1',ok:true,diagnostics:[]}]});});
  throw new Error('unexpected '+command);
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const parts=[{path:'screw.stl',pose,moving:false},{path:'nut.stl',pose,moving:true}];
 const value=fix([candidate({parts})]);
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(React.createElement(m.PlacementPicker,{fix:value,requirementId:'req-1',workspace:'ws'})));
  await act(async()=>{document.querySelector('button[aria-label="View option 1 in 3D"]').click();});
  assert.ok(document.querySelector('[role=dialog] .model-opening-spinner'),'uses the app model-opening-spinner while loading');
  await act(async()=>{releaseMeshes();await new Promise(r=>setTimeout(r,15));});
  assert.equal(document.querySelector('[role=dialog] .model-opening-spinner'),null);
  await act(async()=>{[...document.querySelectorAll('[role=dialog] button')].find(b=>b.textContent==='Choose option 1').click();});
  assert.ok(document.querySelector('[role=dialog] .cloud-spinner'),'modal button shows spinner while placing');
  assert.match(document.body.textContent,/Placing…/);
  assert.match(document.body.textContent,/Placing nut\.stl and updating requirement/);
  await act(async()=>{releasePlace();await new Promise(r=>setTimeout(r,15));});
  assert.equal(document.querySelector('[role=dialog]'),null);
 }finally{console.error=error;root.render(null);await cleanup();}
});

test('a deferred placement search shows progress, cancels and can be retried', async()=>{
 const {module:m,cleanup}=await load();
 const window=dom();const calls=[];
 let channel;
 globalThis.__invoke=async(command,args)=>{
  calls.push([command,args]);
  if(command==='search_placements')channel=args.channel;
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const face={model:{entry:'screw.stl',builder:'$file'},face:'plane_2'};
 const request=fix([],{faces:[face],replace:'inst_old'});
 const button=label=>[...document.querySelectorAll('button')].find(item=>item.textContent===label);
 try{
  await act(async()=>root.render(React.createElement(m.PlacementPicker,{fix:request,workspace:'ws',requirementId:'req'})));
  assert.equal(calls.length,0);
  await act(async()=>button('Find placements').click());
  const first=channel;
  assert.deepEqual(calls[0][1].ask.faces,[face]);
  assert.equal(calls[0][1].replace,'inst_old');
  await act(async()=>channel.onmessage({progress:'Checking candidate motion and overlap…'}));
  assert.match(document.querySelector('[role=status]').textContent,/Checking candidate motion/);
  await act(async()=>button('Cancel search').click());
  assert.deepEqual(calls.at(-1),['disconnect_stream',{subscriptionId:first.id}]);
  await act(async()=>first.onmessage({outcome:{candidates:[candidate()],fixed:request.fixed,faces:[face]}}));
  assert.ok(button('Find placements'));
  assert.equal(button('Choose'),undefined);
  await act(async()=>button('Find placements').click());
  await act(async()=>channel.onmessage({outcome:{candidates:[candidate()],fixed:request.fixed,faces:[face]}}));
  assert.ok(button('Choose'));
 }finally{
  await act(async()=>root.unmount());
  window.window.close();
  await cleanup();
 }
});
