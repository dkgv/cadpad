// Live native project integration: Explorer catalog from the project index, quick open,
// real parts/steps/assembly panel and native import/share command wiring.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-live-'));
const result=await build({
  stdin:{contents:"export {requestPartFocus,takePartFocus} from './part-focus';export {ProjectExplorer} from './explorer';export {QuickModelSelector} from './quick-model';export {NativeAuthoring,nativeStepPlan} from './native-authoring';export {NativeParts,partGroups} from './native-parts';export {resetSourceCatalogCache} from './source-catalog';export {resetProjectFileWatches} from './project-files';",
    resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},
  bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],
  plugins:[{name:'native-live-fixture',setup(builder){
    builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));
    builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__nativeLiveInvoke(...args);export class Channel{id=1;onmessage=()=>{};}',loader:'js'}));
    builder.onResolve({filter:/^@tauri-apps\/api\/menu$/},()=>({path:'@tauri-apps/api/menu',namespace:'fixturedep'}));
    builder.onLoad({filter:/.*/,namespace:'fixturedep'},()=>({contents:'export class Menu{static async new(){return {popup:async()=>{},close:async()=>{}};}}',loader:'js'}));
  }}],
});
const file=path.join(directory,'native-live.mjs');
await writeFile(file,result.outputFiles[0].text);
const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
for(const key of ['window','document','navigator','HTMLElement','HTMLDialogElement','Node','Event','MouseEvent','KeyboardEvent','localStorage','Storage','CustomEvent','FormData'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
if(!dom.window.Element.prototype.scrollIntoView)dom.window.Element.prototype.scrollIntoView=function(){};
dom.window.HTMLDialogElement.prototype.showModal=function(){this.open=true;};
dom.window.HTMLDialogElement.prototype.close=function(){this.open=false;};
globalThis.IS_REACT_ACT_ENVIRONMENT=true;
const {createRoot}=await import('react-dom/client');
const {requestPartFocus,takePartFocus,ProjectExplorer,QuickModelSelector,NativeAuthoring,NativeParts,partGroups,resetSourceCatalogCache,resetProjectFileWatches}=await import(pathToFileURL(file));

const nativeFiles=[
  {path:'cad/rotor.cadpad',description:'Native CAD model',diagnostic:null,recommended:'$native',
    builders:[{id:'$native',kind:'model_file',label:'Rotor',available:true,reason:'',line:1}],
    native:{title:'Rotor',name:'Rotor',file_name:'rotor.cadpad',available:true,diagnostic:null,legacy:false,parts:1,features:2,parameters:2,
      outputs:[{id:'out:main',name:'Main',occurrences:['occ:body'],formats:['step','stl']},{id:'out:blade',name:'Blade',occurrences:['occ:blade']}],
      part_list:[{id:'part:body',name:'Body',features:2}]}},
  {path:'cad/frame.cadpad',description:'Native CAD model',diagnostic:null,recommended:'$native',
    builders:[{id:'$native',kind:'model_file',label:'Frame',available:true,reason:'',line:1}],
    native:{title:'Frame',name:'Frame',file_name:'frame.cadpad',available:true,diagnostic:null,legacy:false,parts:1,features:1,parameters:0,
      outputs:[{id:'out:main',name:'Main',occurrences:['occ:frame']}],part_list:[{id:'part:frame',name:'Frame',features:1}]}},
  {path:'cad/rotor/frame.cadpad',description:'Native CAD model',diagnostic:null,recommended:'$native',
    builders:[{id:'$native',kind:'model_file',label:'Frame',available:true,reason:'',line:1}],
    native:{title:'Frame',name:'Frame',file_name:'frame.cadpad',available:true,diagnostic:null,legacy:false,parts:1,features:1,parameters:0,
      outputs:[{id:'out:main',name:'Main',occurrences:['occ:frame']}],part_list:[{id:'part:frame',name:'Frame',features:1}]}},
  {path:'out/rotor-print.step',description:'CAD file',diagnostic:null,
    builders:[{id:'$file',kind:'model_file',label:'rotor-print.step',available:true,reason:'',line:0}],
    exported_from:{source:'cad/rotor.cadpad',builder:'$native'},stale:true},
  {path:'legacy/twisted.py',description:'Legacy Python model',diagnostic:null,builders:[],legacy:true},
];

const click=async node=>{assert.ok(node,'expected an element');await act(async()=>{node.click();});};
const typeInto=async(input,value)=>act(async()=>{
  Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(input,value);
  input.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
});
const rowId=needle=>[...document.querySelectorAll('.native-models .native-row')].map(item=>item.dataset.rowId).find(id=>id?.endsWith(needle));
const rowOf=needle=>{const id=rowId(needle);return id?document.querySelector(`.native-models [data-row-id="${id}"]`):null;};
/** Right-clicks `node` and chooses `label` from the menu it opens. */
const chooseFromMenu=async(node,label)=>{
  assert.ok(node,'expected a row to right-click');
  await act(async()=>{node.dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:4,clientY:4}));});
  const item=[...document.querySelectorAll('[role="menuitem"]')].find(button=>button.textContent===label);
  assert.ok(item,`menu item ${label}`);
  await click(item);
};
const partRow=name=>[...document.querySelectorAll('.native-part')].find(row=>row.querySelector('.native-part-name')?.textContent===name);

test('live Explorer renders named outputs, folders, exports, legacy migration, search and active reveal from the project index',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  const calls=[];
  globalThis.__nativeLiveInvoke=async(command,args)=>{
    calls.push([command,args]);
    if(command==='project_source_index')return {files:nativeFiles,directories:['cad','cad/rotor','out','legacy']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    return {};
  };
  const root=createRoot(document.getElementById('root'));
  const opened=[];let upgraded=0;
  const base={workspace:'live-ws',revision:'r1',parts:[],hidden:new Set(),onChooseBuilder:(file,entry)=>opened.push([file,entry]),onSelect:()=>{},onToggleVisibility:()=>{},onShowAll:()=>{},onUpgradeLegacy:()=>{upgraded+=1;},activeModel:{entry:'cad/rotor.cadpad',builder:'$native'}};
  try{
    await act(async()=>root.render(React.createElement(ProjectExplorer,base)));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    assert.ok(document.querySelector('[aria-label="Native models"]'),'the live project index feeds the native Models tree');
    assert.equal(document.querySelector('[aria-label="Indexed models"]'),null,'the legacy source catalog is not mounted for a native project');
    const active=document.querySelector('.native-models [aria-current="true"]');
    assert.equal(active?.dataset.rowId,'live-ws|cad/rotor.cadpad#$native','the active native model reveals its output row');
    assert.ok(rowOf('live-ws|cad/rotor.cadpad#$native'),'the model file exposes its named output');
    assert.equal(rowOf('live-ws|cad/rotor.cadpad#$native').dataset.kind,'model');
    assert.match(rowOf('live-ws|cad/rotor.cadpad#$native').textContent,/Main/);
    assert.ok(rowOf('live-ws|cad/rotor.cadpad#out:blade'),'a second named output is a child row');
    assert.match(rowOf('live-ws|cad/rotor.cadpad#out:blade').textContent,/Blade/);
    const print=rowOf('live-ws|out/rotor-print.step#');
    assert.ok(print,'the exported STEP file is listed under its origin');
    assert.ok(print.closest('.native-row').textContent.includes('stale')||print.textContent.includes('stale'));
    await click(rowOf('live-ws|cad/rotor#$folder').querySelector('[data-native-row]'));
    const frameA=rowOf('live-ws|cad/frame.cadpad#$native');
    const frameB=rowOf('live-ws|cad/rotor/frame.cadpad#$native');
    assert.ok(frameA&&frameB,'same-named model files keep distinct rows keyed by path');
    assert.notEqual(frameA.dataset.rowId,frameB.dataset.rowId);
    await click(frameA.querySelector('[data-native-row]'));
    await click(frameB.querySelector('[data-native-row]'));
    assert.deepEqual(opened.slice(-2),[['cad/frame.cadpad','$native'],['cad/rotor/frame.cadpad','$native']]);

    const search=document.querySelector('[aria-label="Search Explorer"]');
    await typeInto(search,'blade');
    assert.ok([...document.querySelectorAll('.native-models .library-model-name')].some(node=>node.textContent==='Blade'),'live search finds named outputs');
    await click(document.querySelector('[aria-label="Clear Explorer search"]'));
    await click(rowOf('live-ws|cad/rotor.cadpad#out:blade').querySelector('[data-native-row]'));
    assert.deepEqual(opened.at(-1),['cad/rotor.cadpad','out:blade'],'opening an output passes its file and row identity');

    const legacySection=[...document.querySelectorAll('.sidebar-section')].find(section=>section.textContent.includes('Legacy models'));
    assert.ok(legacySection,'legacy Python files remain in their own section');
    await click([...legacySection.querySelectorAll('summary')].find(node=>node.textContent==='legacy'));
    assert.ok(legacySection.textContent.includes('twisted.py'));
    await click(legacySection.querySelector('.legacy-upgrade-button'));
    assert.equal(upgraded,1,'the legacy section offers Migrate');
    await click(rowOf('live-ws|legacy#$folder').querySelector('[data-native-row]'));
    const legacyRow=rowOf('live-ws|legacy/twisted.py#$file');
    assert.ok(legacyRow,'legacy Python is also a discoverable row in Models');
    assert.ok(legacyRow.dataset.kind==='legacy');
    assert.equal(rowOf('live-ws|out/rotor-print.step#').dataset.depth,'3','the export nests under the origin output');
  }finally{
    await act(async()=>root.unmount());
  }
});

test('quick open indexes before it is opened and finds parts inside models',async()=>{
  resetSourceCatalogCache();
  let requests=0;
  const drone={path:'cad/drone.cadpad',description:'Native CAD model',diagnostic:null,recommended:'$native',
    builders:[{id:'$native',kind:'model_file',label:'Drone',available:true,reason:'',line:1}],
    native:{title:'Drone',name:'Drone',file_name:'drone.cadpad',available:true,outputs:[{id:'out:drone',name:'Drone'}],
      part_list:[{id:'part:bolt',name:'Bolt'},{id:'part:bracket',name:'Bracket'}],
      occurrences:[{id:'occ:b1',name:'Bolt 1',part:'part:bolt'},{id:'occ:b2',name:'Bolt 2',part:'part:bolt'},{id:'occ:left',name:'Left mount',part:'part:bracket'}]}};
  globalThis.__nativeLiveInvoke=async command=>{
    if(command==='project_source_index'){requests+=1;return {files:[drone],directories:['cad']};}
    return {};
  };
  const root=createRoot(document.getElementById('root')),chosen=[];
  const show=open=>act(async()=>root.render(React.createElement(QuickModelSelector,{open,workspace:'parts-ws',revision:'r1',onClose:()=>{},onChoose:(...args)=>chosen.push(args)})));
  const names=()=>[...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent);
  try{
    await show(false);
    assert.equal(requests,1,'the index loads while quick open is closed');
    await show(true);
    assert.equal(requests,1,'opening reuses it');
    assert.ok(!names().includes('Bolt'),'parts stay out of the unfiltered list');
    const input=document.querySelector('[role="combobox"]');
    await typeInto(input,'bolt');
    assert.deepEqual(names(),['Bolt'],'numbered copies share one row');
    await click(document.querySelector('.quick-model-row'));
    assert.deepEqual(chosen.at(-1).slice(0,2),['cad/drone.cadpad','$native']);
    assert.ok(chosen.at(-1)[2].includes('Bolt 1'),'the part to select is passed along');
    await typeInto(input,'left mount');
    assert.deepEqual(names(),['Left mount'],'a renamed copy is found by its own name');
  }finally{
    await act(async()=>root.unmount());
  }
});

test('live quick open searches folders, files, named outputs and exports and opens a native model',async()=>{
  resetSourceCatalogCache();
  globalThis.__nativeLiveInvoke=async(command)=>{
    if(command==='project_source_index')return {files:nativeFiles,directories:['cad','cad/rotor','out','legacy']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    return {};
  };
  const root=createRoot(document.getElementById('root'));
  const chosen=[];
  try{
    await act(async()=>root.render(React.createElement(QuickModelSelector,{open:true,workspace:'live-ws',revision:'r1',onClose:()=>{},onChoose:(...args)=>chosen.push(args)})));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    const input=document.querySelector('[role="combobox"]');
    assert.ok(input);
    assert.ok([...document.querySelectorAll('.quick-model-row strong')].some(node=>node.textContent==='rotor.cadpad'),'model files are quick-open candidates');
    assert.ok([...document.querySelectorAll('.quick-model-row strong')].some(node=>node.textContent==='rotor'),'folders are quick-open candidates');
    assert.ok([...document.querySelectorAll('.quick-model-row small')].some(node=>node.textContent==='out/rotor-print.step'),'exports are quick-open candidates');
    await typeInto(input,'blade');
    const blade=[...document.querySelectorAll('.quick-model-row strong')].find(node=>node.textContent==='Blade');
    assert.ok(blade,'named outputs are searchable');
    await click(blade.closest('button'));
    assert.deepEqual(chosen.at(-1),['cad/rotor.cadpad','$native'],'choosing a named output opens the native file with the native builder');
  }finally{
    await act(async()=>root.unmount());
  }
});

test('choosing a folder in quick open reveals it in Explorer',async()=>{
  resetSourceCatalogCache();
  globalThis.__nativeLiveInvoke=async(command)=>{
    if(command==='project_source_index')return {files:nativeFiles,directories:['cad','cad/rotor','out','legacy']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    return {};
  };
  const root=createRoot(document.getElementById('root'));
  const chosen=[];
  function Harness(){
    const [open,setOpen]=React.useState(true),[folder,setFolder]=React.useState(null);
    return React.createElement(React.Fragment,null,
      React.createElement(ProjectExplorer,{workspace:'folder-ws',revision:'r1',parts:[],hidden:new Set(),onChooseBuilder:()=>{},onSelect:()=>{},onToggleVisibility:()=>{},onShowAll:()=>{},revealFolder:folder,onFolderRevealed:()=>setFolder(null)}),
      React.createElement(QuickModelSelector,{open,workspace:'folder-ws',revision:'r1',busy:true,onClose:()=>setOpen(false),onChoose:(...args)=>chosen.push(args),onRevealFolder:path=>setFolder({path})}));
  }
  try{
    await act(async()=>root.render(React.createElement(Harness)));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    const row=()=>[...document.querySelectorAll('.native-row')].find(node=>node.dataset.kind==='folder'&&node.querySelector('.tree-label')?.textContent==='rotor');
    assert.equal(row(),undefined,'the nested folder starts hidden in its collapsed parent');
    await typeInto(document.querySelector('[aria-label="Search Explorer"]'),'legacy');
    const option=[...document.querySelectorAll('.quick-model-row')].find(node=>node.querySelector('small')?.textContent==='cad/rotor'&&node.textContent.includes('folder'));
    await click(option);
    assert.equal(document.querySelector('.quick-model-popover'),null,'quick open closes');
    assert.equal(document.querySelector('[aria-label="Search Explorer"]').value,'','the Explorer filter is cleared');
    assert.ok(row().classList.contains('is-revealed'),'the folder is highlighted');
    assert.ok(row().contains(document.activeElement),'the folder has focus');
    assert.equal(document.activeElement.getAttribute('aria-expanded'),'true','the folder is open');
    assert.deepEqual(chosen,[],'no model is opened');
    await act(async()=>document.querySelector('[aria-label="Search Explorer"]').focus());
    assert.ok(!row().classList.contains('is-revealed'),'the highlight ends when focus leaves');
  }finally{
    await act(async()=>root.unmount());
  }
});

const baseReply=()=>({
  workspace_id:'native-ws',revision:'r1',
  document:{name:'Rotor',parts:[
    {id:'part:blade',name:'Blade',features:[
      {id:'feat:extrude',kind:'extrude',params:{height:12,profile:{kind:'circle',diameter:20}}},
      {id:'feat:tip',kind:'box',params:{size:[4,4,'height']}},
      {id:'feat:gen',kind:'generator',params:{generator:'gen:blades'}},
    ],references:[]},
    {id:'part:frame',name:'Frame',features:[{id:'feat:frame',kind:'box',params:{size:[40,20,5]}}],link:{path:'cad/frame.cadpad'}},
  ],occurrences:[
    {id:'occ:blade1',name:'Blade 1',part:'part:blade',parent:'occ:frame'},
    {id:'occ:blade2',name:'Blade 2',part:'part:blade'},
    {id:'occ:frame',name:'Frame 1',part:'part:frame'},
  ]},
  document_digest:'digest:r1',
  linkable_files:['cad/frame.cadpad'],
  parameters:{height:{value:12,unit:'mm',minimum:1,maximum:100,description:'Blade height'}},
  parts_list:[
    {instance_id:'Blade 1',occurrence_id:'occ:blade1',definition_id:'part:blade',name:'Blade 1',kind:'shared',shared_instances:2,accuracy:'exact',units:'mm',volume_mm3:1234.5,mass_kg:0.01},
    {instance_id:'Blade 2',occurrence_id:'occ:blade2',definition_id:'part:blade',name:'Blade 2',kind:'shared',shared_instances:2,accuracy:'exact',units:'mm',volume_mm3:1234.5,mass_kg:0.01},
    {instance_id:'Frame 1',occurrence_id:'occ:frame',definition_id:'part:frame',name:'Frame 1',kind:'independent',shared_instances:1,accuracy:'exact',units:'mm',volume_mm3:4000,mass_kg:0.03},
  ],
  assembly:{
    grounded:['Frame 1'],solve_order:['Frame 1','Blade 1'],
    outcomes:[{id:'mate:1',kind:'coincident',status:'conflict',message:'Blade 1 cannot stay against Blade 2.',residual_mm:1.25,residual_deg:0.5}],
    redundant:['mate:0'],conflicts:['mate:1'],residual_max_mm:1.25,residual_max_deg:0.5,degrees_of_freedom:1,
    preserved_last_valid_pose:false,tolerance_mm:0.01,tolerance_deg:0.1,motion_gated:true,
  },
});

test('NativeAuthoring renders real parts, steps, assembly diagnostics and typed edits; selection survives revision repair',async()=>{
  resetSourceCatalogCache();
  const calls=[];let reply=baseReply();
  reply.document.name='Rotor.cadpad';
  globalThis.__nativeLiveInvoke=async(command,args)=>{
    calls.push([command,args]);
    if(command==='native_document')return structuredClone(reply);
    return {};
  };
  const root=createRoot(document.getElementById('root'));
  const edits=[];const parameters=[];const openedModels=[];
  const props={workspace:'native-ws',revision:'r1',onEdit:edit=>edits.push(edit),onParameter:(...args)=>parameters.push(args),onOpenModel:(...args)=>openedModels.push(args)};
  try{
    await act(async()=>root.render(React.createElement(NativeAuthoring,props)));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    assert.ok(document.querySelector('.native-parts'),'real parts render');
    assert.equal(document.querySelector('.native-feature'),null);
    await act(async()=>{partRow('Blade 1').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true}));});
    assert.ok(![...document.querySelectorAll('[role="menuitem"]')].some(item=>item.textContent.startsWith('Jump to')),'a local definition has no jump even when its model name ends in .cadpad');
    await chooseFromMenu(partRow('Blade 1'),'Rename definition…');
    const rename=document.querySelector('[aria-label="Rename Blade"]');
    await act(async()=>{rename.value='New blade';rename.blur();});
    assert.deepEqual(edits.at(-1).edit,{kind:'rename_part',part:'part:blade',name:'New blade'});
    await click(partRow('Blade 1').querySelector('.native-part-row'));
    const toggle=partRow('Frame 1').querySelector('.export-toggle');
    await act(async()=>toggle.click());
    assert.equal(partRow('Blade 1'),undefined);
    assert.ok(partRow('Blade 2'));
    await act(async()=>toggle.click());
    assert.ok(partRow('Blade 1'));
    assert.equal(document.querySelector('.native-build-steps').open,false,'Build steps renders closed');
    assert.equal(document.querySelectorAll('.native-part').length,3,'each occurrence is listed once');
    assert.equal(partRow('Blade 1').querySelector('.native-part-shared').textContent,'×2','a shared definition shows its instance count');
    assert.match(partRow('Blade 1').querySelector('.native-part-row').title,/Shared definition, 2 occurrences change together\./);
    assert.match(partRow('Blade 1').querySelector('.native-part-row').title,/1234\.5 mm³/);
    assert.equal(partRow('Frame 1').querySelector('.native-part-shared'),null,'an independent part has no count');
    await click(partRow('Frame 1').querySelector('[aria-label="Isolate Frame 1"]'));
    assert.ok(partRow('Blade 1').classList.contains('is-hidden'),'isolating a part hides the others');
    assert.ok(partRow('Blade 2').classList.contains('is-hidden'),'isolating hides every other occurrence');
    assert.equal(partRow('Frame 1').querySelector('[aria-label="Unfocus Frame 1"]').getAttribute('aria-pressed'),'true');
    assert.equal(partRow('Frame 1').querySelector('[aria-label="Hide Frame 1"]'),null,'the focused part cannot be hidden');
    await act(async()=>{partRow('Frame 1').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:4,clientY:4}));});
    const focusedItems=[...document.querySelectorAll('[role="menuitem"]')];
    assert.equal(focusedItems.some(item=>item.textContent==='Hide'),false,'the focused part menu omits Hide');
    await click(focusedItems.find(item=>item.textContent==='Unfocus'));
    assert.equal(partRow('Blade 1').classList.contains('is-hidden'),false,'unfocusing shows every part again');
    await act(async()=>window.dispatchEvent(new CustomEvent('cadpad-canvas-visibility',{detail:{workspace:'native-ws',revision:'r1',hidden:['Blade 1','Blade 2'],source:'app'}})));
    assert.ok(partRow('Blade 1').classList.contains('is-hidden'),'canvas visibility changes sync into the tree');
    assert.ok(partRow('Frame 1').querySelector('[aria-label="Unfocus Frame 1"]'));
    await click(partRow('Frame 1').querySelector('[aria-label="Unfocus Frame 1"]'));
    assert.equal(partRow('Blade 1').classList.contains('is-hidden'),false);
    assert.match(document.querySelector('.native-assembly').textContent,/Largest position error 1\.250 mm; largest angle error 0\.500°/);
    assert.match(document.querySelector('.native-assembly').textContent,/Blade 1 cannot stay against Blade 2\./);
    assert.match(document.querySelector('.native-assembly').textContent,/1 repeated placement rule ignored/);

    assert.doesNotMatch(document.body.textContent,/Generated logic|Approve|Revoke/,'generated features need no approval');

    const sizeInput=document.getElementById('native-parameter:dimension:part:blade:feat:extrude:height');
    assert.ok(sizeInput,'the selected part shows its literal sizes as typed inputs');
    assert.equal(sizeInput.getAttribute('aria-label'),'Height of Extrude in mm');
    assert.equal(sizeInput.value,'12');
    await typeInto(sizeInput,'20');
    await act(async()=>{sizeInput.dispatchEvent(new dom.window.Event('focusout',{bubbles:true}));});
    assert.equal(edits.at(-1).edit.kind,'update_feature');
    assert.equal(edits.at(-1).edit.part,'part:blade');
    assert.equal(edits.at(-1).edit.feature,'feat:extrude');
    assert.deepEqual(edits.at(-1).edit.params,{height:20,profile:{kind:'circle',diameter:20}},'the nested profile is preserved');
    assert.equal(edits.at(-1).document_digest,'digest:r1');

    const parameterInput=document.getElementById('native-parameter:part:part:blade:height');
    assert.ok(parameterInput,'the selected part shows its own parameters as typed inputs');
    await act(async()=>{
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(parameterInput,'15');
      parameterInput.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
    });
    await act(async()=>{
      parameterInput.dispatchEvent(new dom.window.Event('focusout',{bubbles:true}));
    });
    assert.deepEqual(parameters.at(-1),['height',15,'mm']);

    await chooseFromMenu(partRow('Frame 1'),'Jump to Frame 1');
    assert.deepEqual(openedModels.at(-1),['cad/frame.cadpad','$native'],'a linked part opens the file it comes from');
    await click(partRow('Blade 1').querySelector('.native-part-row'));
    assert.match(document.querySelector('.native-sharing-note').textContent,/Changes apply to all of them/,'a shared part says so where it is edited');
    assert.ok(document.querySelector('[aria-label="Selected part parameters"]'),'selecting a copy shows the shared part');
    const partParameterInput=document.getElementById('native-parameter:part:part:blade:height');
    assert.ok(partParameterInput,'the shared part exposes its parameters for edit-all');
    await act(async()=>{
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(partParameterInput,'18');
      partParameterInput.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
    });
    await act(async()=>{
      partParameterInput.dispatchEvent(new dom.window.Event('focusout',{bubbles:true}));
    });
    assert.deepEqual(parameters.at(-1),['height',18,'mm'],'a part parameter changes the model value');
    await click([...document.querySelectorAll('.native-sharing-note button')].find(button=>button.textContent==='Edit only this one'));
    assert.equal(edits.at(-1).edit.kind,'make_independent');
    assert.equal(edits.at(-1).edit.occurrence,'occ:blade1');
    assert.match(edits.at(-1).edit.new_part,/^part:/);
    assert.equal(edits.at(-1).edit.new_name,'Blade 1');
    const separations=edits.length;
    await chooseFromMenu(partRow('Blade 1'),'Separate from Other Copies');
    assert.equal(edits.length,separations+1);
    assert.equal(edits.at(-1).edit.kind,'make_independent');

    const stepRow=document.querySelector('[data-step-id="feat:extrude"] .native-step-row');
    await click(stepRow);
    assert.equal(document.querySelector('[data-step-id="feat:extrude"] .native-step-row').getAttribute('aria-pressed'),'true');

    reply={...baseReply(),revision:'r2',document_digest:'digest:r2'};
    await act(async()=>root.render(React.createElement(NativeAuthoring,{...props,revision:'r2'})));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    assert.equal(document.querySelector('[data-step-id="feat:extrude"] .native-step-row').getAttribute('aria-pressed'),'true','selection survives a regeneration revision');

    reply={...baseReply(),revision:'r3',document_digest:'digest:r3',
      document:{...baseReply().document,parts:[{id:'part:blade',name:'Blade',features:[{id:'feat:other',kind:'box',params:{size:[10,10,10]}}],references:[]}]},
      parts_list:[{instance_id:'Blade 1',occurrence_id:'occ:blade1',definition_id:'part:blade',name:'Blade 1',kind:'independent',shared_instances:1,accuracy:'exact'}]};
    await act(async()=>root.render(React.createElement(NativeAuthoring,{...props,revision:'r3'})));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    const lost=document.querySelector('.native-selection-lost');
    assert.ok(lost,'a selection removed by a revision prompts for repair');
    await click([...lost.querySelectorAll('button')].find(button=>button.textContent==='Repair selection'));
    assert.equal(document.querySelector('.native-selection-lost'),null);
    assert.equal(document.querySelector('[data-step-id="feat:other"] .native-step-row').getAttribute('aria-pressed'),'true');
  }finally{
    await act(async()=>root.unmount());
  }
});

test('a native model lists its parts under its own row in Models and its sizes and build steps in Parameters',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  globalThis.__nativeLiveInvoke=async command=>{
    if(command==='project_source_index')return {files:nativeFiles,directories:['cad','cad/rotor','out','legacy']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    if(command==='native_document')return baseReply();
    return {};
  };
  const root=createRoot(document.getElementById('root'));
  const tree=React.createElement(NativeAuthoring,{workspace:'native-ws',revision:'r1',failureMessage:'Build failed',onEdit:()=>{}});
  const props={workspace:'live-ws',revision:'r1',parts:[],hidden:new Set(),tree,selectionPanel:React.createElement('p',null,'Face area'),onChooseBuilder:()=>{},onSelect:()=>{},onToggleVisibility:()=>{},onShowAll:()=>{},
    activeModel:{entry:'cad/rotor.cadpad',builder:'$native'}};
  try{
    await act(async()=>root.render(React.createElement(ProjectExplorer,props)));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    const model=rowOf('live-ws|cad/rotor.cadpad#$native');
    assert.ok(model,'the open model has a row');
    const list=model.nextElementSibling;
    assert.ok(list?.classList.contains('native-model-parts'),'the parts follow the open model row');
    assert.deepEqual([...list.querySelectorAll('.native-part-name')].map(node=>node.textContent),['Blade 2','Frame 1','Blade 1']);
    assert.ok(Number(list.style.paddingLeft.replace('px',''))>Number(model.style.paddingLeft.replace('px','')||0),'parts are indented one level under the model');
    assert.equal(document.querySelectorAll('.native-part').length,3,'parts are listed only once');
    assert.equal(document.querySelector('.explorer-loaded-model'),null,'there is no separate Parts section for a native model');
    const features=[...document.querySelectorAll('.sidebar-section')].find(section=>section.querySelector('.native-parameters'));
    assert.ok(features,'sizes and build steps live in Parameters');
    assert.equal(features.querySelectorAll('.native-part').length,0,'the Parameters section does not repeat the parts');
    assert.equal(document.querySelector('[aria-label$="Features section"]'),null,'there is no separate Features section');
    assert.equal(document.querySelector('[aria-label="Collapse Selection section"]'),null);
    const inspector=document.querySelector('[aria-label="Geometry inspector"]');
    assert.equal(document.querySelector('.inspect-pick'),null);
    const inspectSection=inspector.closest('.sidebar-section');
    assert.equal(inspectSection.querySelector('button[aria-expanded=true]').textContent,'Inspect');
    assert.ok(inspectSection.compareDocumentPosition(features)&dom.window.Node.DOCUMENT_POSITION_FOLLOWING,'Inspect precedes Parameters');
    assert.match(inspector.textContent,/Face area/);
    assert.equal(features.querySelector('.native-build-steps'),null,'no part is current yet');
    assert.doesNotMatch(features.textContent,/Build failed/);
    assert.equal(features.querySelector('.native-selection-filters,.native-feature-group,button[aria-label="Insert model"]'),null);
    await click(partRow('Blade 2').querySelector('.native-part-row'));
    assert.equal(features.querySelector('.native-build-steps').open,false,'Build steps is closed by default');
    assert.ok(features.querySelector('[data-step-id="feat:extrude"]'));
    await click(document.querySelector('[aria-label="Collapse Parameters section"]'));
    assert.equal(document.querySelectorAll('.native-model-parts .native-part').length,3);
    assert.equal(document.querySelector('[aria-label="Add profile / plane"]'),null);
    await click(document.querySelector('[aria-label="Expand Parameters section"]'));
    assert.match(inspector.textContent,/Part mass10 g/);
    assert.equal(features.querySelector('[data-step-id="feat:frame"]'),null);
    await act(async()=>window.dispatchEvent(new CustomEvent('cadpad-canvas-selection-changed',{detail:{
      workspace:'native-ws',revision:'r1',entity:{instance_id:'Frame 1',entity_id:'face:2'}
    }})));
    assert.ok(features.querySelector('[data-step-id="feat:frame"]'));
    assert.equal(features.querySelector('[data-step-id="feat:extrude"]'),null);
    await click(model.querySelector('.export-toggle'));
    assert.equal(document.querySelector('.native-model-parts'),null,'collapsing the model hides its parts');
    assert.equal(document.querySelectorAll('.native-part').length,0,'collapsed parts are not drawn anywhere else');
    await click(rowOf('live-ws|cad/rotor.cadpad#$native').querySelector('.export-toggle'));
    assert.equal(document.querySelectorAll('.native-model-parts .native-part').length,3,'expanding the model shows its parts again');

    // A part picked in the viewport while its model is collapsed reveals and selects it.
    await click(rowOf('live-ws|cad/rotor.cadpad#$native').querySelector('.export-toggle'));
    await click(document.querySelector('[aria-label="Collapse Models section"]'));
    assert.equal(document.querySelector('.native-model-parts'),null);
    await act(async()=>window.dispatchEvent(new CustomEvent('cadpad-canvas-selection-changed',{detail:{
      workspace:'native-ws',revision:'r1',entity:{instance_id:'Blade 1',entity_id:'face:1'}
    }})));
    assert.equal(document.querySelectorAll('.native-model-parts .native-part').length,3,'the model row opens to show the selected part');
    assert.ok(document.querySelector('[aria-label="Collapse Models section"]'),'the Models section opens too');
    assert.ok(partRow('Blade 1').classList.contains('selected'),'the picked part is selected in the tree');
    await click(rowOf('live-ws|cad/rotor.cadpad#$native').querySelector('.export-toggle'));
    assert.equal(document.querySelector('.native-model-parts'),null,'the user can still collapse it while the part stays selected');
  }finally{
    await act(async()=>root.unmount());
  }
});

test('a model of one part has no part row unless it is hidden, and two parts are listed',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  globalThis.__nativeLiveInvoke=async command=>command==='project_source_index'?{files:nativeFiles,directories:['cad','cad/rotor','out','legacy']}:command==='project_git_status'?{repo:false,entries:[]}:{};
  let linked=false;
  const part=id=>({instance_id:id,name:id,accuracy:'exact',...(linked?{source:{path:'cad/rotor.cadpad',instances:[]}}:{})});
  const noop=()=>{},modelId='sole-ws|cad/frame.cadpad#$native';
  const root=createRoot(document.getElementById('root'));
  const render=(ids,hidden=[],selected=null)=>act(async()=>{
    root.render(React.createElement(ProjectExplorer,{workspace:'sole-ws',revision:'r1',parts:[],hidden:new Set(),
      tree:React.createElement(NativeParts,{revision:'r1',parts:ids.map(part),hidden:new Set(hidden),selected,onSelectPart:noop,onToggleVisibility:noop,onHiddenChange:noop,onShowAll:noop,onIsolate:noop}),
      onChooseBuilder:noop,onSelect:noop,onToggleVisibility:noop,onShowAll:noop,activeModel:{entry:'cad/frame.cadpad',builder:'$native'}}));
    await new Promise(resolve=>setTimeout(resolve,10));
  });
  try{
    await render(['body']);
    assert.equal(partRow('body'),undefined);
    assert.equal(rowOf(modelId).querySelector('.export-toggle'),null,'nothing to expand');
    await render(['body'],[],{kind:'part',id:'body'});
    await click(document.querySelector('[aria-label="Scroll to open model"]'));
    assert.equal(document.activeElement.closest('.native-row')?.dataset.rowId,modelId,'the model row stands for its part');
    await render(['body'],['body']);
    assert.ok(partRow('body').querySelector('[aria-label="Show body"]'),'a hidden part can be shown again');
    linked=true;await render(['body']);linked=false;
    assert.ok(partRow('body'),'a part from another model keeps its row and its jump');
    await render(['body','lid']);
    assert.ok(partRow('body')&&partRow('lid'));
    assert.ok(rowOf(modelId).querySelector('.export-toggle'));
  }finally{await act(async()=>root.unmount());}
});

test('parts of placed models are listed in closed groups that open on selection and hide together',async()=>{
  const row=(id,name)=>({instance_id:id,name,accuracy:'exact',...partGroups(id,name)});
  const parts=[row('occ:a/body','Brake (+Y)/body'),row('occ:a/cam','Brake (+Y)/cam'),row('occ:b/sub/pin','Arm/Joint/pin'),row('occ:bolt','1/2 bolt'),row('occ:b/nut','Arm/1/2 nut')];
  const names=()=>[...document.querySelectorAll('.native-part-name')].map(node=>node.textContent);
  const root=createRoot(document.getElementById('root'));
  let hidden=new Set(),selected=null;
  const render=()=>act(async()=>root.render(React.createElement(NativeParts,{revision:'r1',parts,hidden,selected,onSelectPart:()=>{},onToggleVisibility:()=>{},onHiddenChange:next=>{hidden=next;},onShowAll:()=>{},onIsolate:()=>{}})));
  try{
    await render();
    assert.deepEqual(names(),['Brake (+Y)','Arm','1/2 bolt'],'a slash in a part name makes no group');
    selected={kind:'part',id:'occ:b/sub/pin'};
    await render();
    assert.deepEqual(names(),['Brake (+Y)','Arm','Joint','pin','1/2 nut','1/2 bolt']);
    await click(partRow('Arm').querySelector('.export-toggle'));
    assert.deepEqual(names(),['Brake (+Y)','Arm','1/2 bolt'],'a group can be closed while its part stays selected');
    await click(document.querySelector('[aria-label="Hide Brake (+Y)"]'));
    assert.deepEqual([...hidden],['occ:a/body','occ:a/cam']);
    await render();
    await click(document.querySelector('[aria-label="Show Brake (+Y)"]'));
    assert.equal(hidden.size,0);
    await click(document.querySelector('[aria-label="Isolate Arm"]'));
    assert.deepEqual([...hidden],['occ:a/body','occ:a/cam','occ:bolt']);
  }finally{
    await act(async()=>root.unmount());
  }
});

test('Jump to Beam follows the compiled definition past its parent and ignores same-named placements',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  const reply=baseReply();
  reply.parts_list[2].name=reply.parts_list[2].instance_id='Beam';
  reply.component_sources={'part:frame':{path:'cad/beam.cadpad',part:'part:beam'}};
  const files=['rotor','frame','beam'].map(name=>({...nativeFiles[0],path:`cad/${name}.cadpad`,
    native:{name,outputs:[{id:'main'}],part_list:reply.document.parts,occurrences:reply.document.occurrences}}));
  globalThis.__nativeLiveInvoke=async command=>command==='native_document'?reply:command==='project_source_index'?{files,directories:['cad']}:{};
  const root=createRoot(document.getElementById('root'));
  const noop=()=>{},opened=[];
  const render=(entry,tree)=>act(async()=>root.render(React.createElement(ProjectExplorer,{
    workspace:'beam-ws',revision:'r1',parts:[],hidden:new Set(),tree,activeModel:{entry,builder:'$native'},
    onChooseBuilder:(...args)=>opened.push(args),onSelect:noop,onToggleVisibility:noop,onShowAll:noop,
  })));
  try{
    await render('cad/rotor.cadpad',React.createElement(NativeAuthoring,{workspace:'beam-ws',revision:'r1',onEdit:noop}));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    await chooseFromMenu(partRow('Beam'),'Jump to Beam');
    const [entry,,,target]=opened[0];
    assert.equal(entry,'cad/beam.cadpad');
    assert.equal(target.definition,'part:beam');
    requestPartFocus({...target,entry,project:'beam-ws'});
    const parts=[
      {instance_id:'Beam',name:'Beam',native:{occurrence:'occ:frame',part:'part:other'}},
      {instance_id:'Short copy',name:'Short copy',native:{occurrence:'occ:copy',part:'part:beam'}},
      {instance_id:'Long member',name:'Long member',native:{occurrence:'occ:local',part:'part:beam'}},
    ];
    assert.equal(takePartFocus('beam-ws',entry,parts),'Long member');
    requestPartFocus({...target,entry,project:'beam-ws',instances:['occ:copy']});
    assert.equal(takePartFocus('beam-ws',entry,parts),'Short copy','preserve a matching source occurrence');
    await render(entry,React.createElement(NativeParts,{revision:'r1',hidden:new Set(),selected:null,onSelectPart:noop,
      parts:parts.slice().reverse().map(row=>({...row,source:target,definitionId:row.native.part,occurrenceId:row.native.occurrence,accuracy:'exact'}))}));
    assert.equal(document.activeElement.closest('[data-part-id]')?.dataset.partId,'Long member');
    await act(async()=>{partRow('Long member').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true}));});
    assert.ok(![...document.querySelectorAll('[role="menuitem"]')].some(item=>item.textContent.startsWith('Jump to')),'the destination cannot jump back to itself');
  }finally{await act(async()=>root.unmount());}
});

test('a placed part or group jumps to its own model file in Models',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  const model=(path,name,parts,occurrences)=>({path,description:'Native CAD model',diagnostic:null,recommended:'$native',
    builders:[{id:'$native',kind:'model_file',label:name,available:true,reason:'',line:1}],
    native:{title:name,name,available:true,diagnostic:null,legacy:false,outputs:[{id:'out:main',name}],part_list:parts,occurrences}});
  const files=[
    model('top.cadpad','Top',[{id:'arm',name:'Arm',link:{path:'lib/arm.cadpad',part:null}},{id:'plate',name:'Plate'}],[{id:'occ:arm',part:'arm'},{id:'occ:plate',part:'plate'}]),
    model('lib/arm.cadpad','Arm',[{id:'beam',name:'Beam'},{id:'pin',name:'Pin',link:{path:'lib/small/pin.cadpad',part:'pin'}}],[{id:'beam',part:'beam'},{id:'pin',part:'pin'}]),
    model('lib/small/pin.cadpad','Pin',[{id:'pin',name:'Pin'}],[{id:'occ:shaft',name:'Shaft',part:'pin'}]),
  ];
  globalThis.__nativeLiveInvoke=async command=>command==='project_source_index'?{files,directories:['lib','lib/small']}:command==='project_git_status'?{repo:false,entries:[]}:{};
  const row=(id,name)=>({instance_id:id,name,accuracy:'exact',...partGroups(id,name)});
  const parts=[row('occ:arm[1]/beam','Arm 2/beam'),row('occ:arm[1]/pin','Arm 2/pin'),row('occ:plate','Plate')];
  const noop=()=>{},opened=[];let cleared=0;
  const tree=React.createElement(NativeParts,{revision:'r1',parts,occurrences:[{id:parts[1].instance_id,name:parts[1].name,definition:{file:'lib/arm.cadpad'}}],onJumpToModel:noop,hidden:new Set(),selected:null,onSelectPart:noop,onClearSelection:()=>{cleared++;},onToggleVisibility:noop,onHiddenChange:noop,onShowAll:noop,onIsolate:noop});
  const root=createRoot(document.getElementById('root'));
  const revealed=()=>document.querySelector('.native-row.is-revealed')?.dataset.rowId;
  try{
    await act(async()=>root.render(React.createElement(ProjectExplorer,{workspace:'jump-ws',revision:'r1',parts:[],hidden:new Set(),tree,onChooseBuilder:(...args)=>opened.push(args),onSelect:noop,onToggleVisibility:noop,onShowAll:noop,activeModel:{entry:'top.cadpad',builder:'$native'}})));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    assert.equal(rowOf('lib/arm.cadpad#$native'),null,'the source model starts inside a closed folder');
    await chooseFromMenu(partRow('Arm 2'),'Jump to Arm 2');
    assert.equal(revealed(),'jump-ws|lib/arm.cadpad#$native');
    assert.equal(cleared,1,'jumping clears the selected part');
    assert.equal(document.querySelector('.native-row-model.selected, .native-row-output.selected, .native-row-modelFile.selected'),null,'the open model is no longer highlighted');
    assert.ok(rowOf('lib/arm.cadpad#$native').contains(document.activeElement));
    await click(partRow('Arm 2').querySelector('.export-toggle'));
    await chooseFromMenu(partRow('beam'),'Jump to beam');
    await act(async()=>{partRow('pin').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true}));});
    const navigation=[...document.querySelectorAll('[role="menuitem"]')].filter(item=>/^(Open |Jump to )/.test(item.textContent));
    assert.deepEqual(navigation.map(item=>item.textContent),['Jump to pin']);
    await click(navigation[0]);
    assert.equal(revealed(),'jump-ws|lib/small/pin.cadpad#$native','a link inside a placed model is followed');
    await act(async()=>{partRow('Plate').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true}));});
    assert.ok(![...document.querySelectorAll('[role="menuitem"]')].some(item=>item.textContent.startsWith('Jump to')),'a part of the open model has nowhere to jump');
    assert.deepEqual(opened,[
      ['lib/arm.cadpad','$native',true,{path:'lib/arm.cadpad',instances:[]}],
      ['lib/arm.cadpad','$native',true,{path:'lib/arm.cadpad',instances:['beam','Beam']}],
      ['lib/small/pin.cadpad','$native',true,{path:'lib/small/pin.cadpad',instances:['occ:shaft','Shaft','pin','Pin']}],
    ],'each jump opens the linked model in a normal tab');

    const destination=rows=>act(async()=>root.render(React.createElement(ProjectExplorer,{
      workspace:'jump-ws',revision:'r1',parts:[],hidden:new Set(),activeModel:{entry:'lib/small/pin.cadpad',builder:'$native'},
      tree:React.cloneElement(tree,{parts:rows}),onChooseBuilder:noop,onSelect:noop,onToggleVisibility:noop,onShowAll:noop,
    })));
    await destination([]);
    const proto=dom.window.HTMLElement.prototype,original=proto.scrollIntoView;
    const scrolled=[];
    proto.scrollIntoView=function(options){scrolled.push([this.dataset.partId,options?.block]);};
    try{
      await destination([row('other','Other'),{...row('group/shaft','Pin/Shaft'),occurrenceId:'occ:shaft'}]);
      assert.equal(document.activeElement.closest('[data-part-id]')?.dataset.partId,'group/shaft');
      assert.deepEqual(scrolled.at(-1),['group/shaft','center'],'the exact nested row scrolls into view after loading');
    }finally{
      if(original)proto.scrollIntoView=original;else delete proto.scrollIntoView;
    }
  }finally{
    await act(async()=>root.unmount());
  }
});

test('the scope button shows the selected part of a composite model, and the model itself without a selection',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  globalThis.__nativeLiveInvoke=async command=>command==='project_source_index'?{files:nativeFiles,directories:['cad','cad/rotor','out','legacy']}:command==='project_git_status'?{repo:false,entries:[]}:{};
  const row=(id,name)=>({instance_id:id,name,accuracy:'exact',...partGroups(id,name)});
  const parts=[row('occ:a/body','Brake/body'),row('occ:c','Bolt')];
  const noop=()=>{},modelId='scope-ws|cad/rotor.cadpad#$native';
  const root=createRoot(document.getElementById('root'));
  const render=(selected,selectedInstances=[])=>act(async()=>root.render(React.createElement(ProjectExplorer,{workspace:'scope-ws',revision:'r1',parts:[],hidden:new Set(),
    tree:React.createElement(NativeParts,{revision:'r1',parts,hidden:new Set(),selected,selectedInstances,onSelectPart:noop,onToggleVisibility:noop,onHiddenChange:noop,onShowAll:noop,onIsolate:noop}),
    onChooseBuilder:noop,onSelect:noop,onToggleVisibility:noop,onShowAll:noop,activeModel:{entry:'cad/rotor.cadpad',builder:'$native'}})));
  const scope=()=>click(document.querySelector('[aria-label="Scroll to open model"]'));
  const focusedPart=()=>document.activeElement.closest('[data-part-id]')?.dataset.partId;
  try{
    await render({kind:'part',id:'occ:a/body'});
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    await scope();
    assert.equal(focusedPart(),'occ:a/body');
    document.activeElement.blur();
    await scope();
    assert.equal(focusedPart(),'occ:a/body','a row that is already open is shown again');
    await click(partRow('Brake').querySelector('.export-toggle'));
    await click(rowOf(modelId).querySelector('.export-toggle'));
    assert.equal(partRow('Brake'),undefined,'the open model is collapsed');
    await scope();
    assert.equal(focusedPart(),'occ:a/body','the model and the group reopen');
    await render(null,['occ:c']);
    await scope();
    assert.equal(focusedPart(),'occ:c','a part known only from the canvas is shown');
    await render(null);
    await scope();
    assert.equal(document.activeElement,rowOf(modelId));
  }finally{
    await act(async()=>root.unmount());
  }
});

test.after(async()=>{await rm(directory,{recursive:true,force:true});});

test('every part selected in the canvas is marked, and a closed group marks the ones inside it',async()=>{
  const row=(id,name)=>({instance_id:id,name,accuracy:'exact',...partGroups(id,name)});
  const parts=[row('occ:a/body','Brake/body'),row('occ:b/pin','Arm/pin'),row('occ:c','Bolt'),row('occ:d','Nut')];
  const root=createRoot(document.getElementById('root'));
  const noop=()=>{};
  const render=ids=>act(async()=>root.render(React.createElement(NativeParts,{revision:'r1',parts,hidden:new Set(),selectedInstances:ids,
    selected:ids.length?{kind:'part',id:ids.at(-1)}:null,onSelectPart:noop,onToggleVisibility:noop,onHiddenChange:noop,onShowAll:noop,onIsolate:noop})));
  const marked=name=>[...document.querySelectorAll(`.${name}>.native-row-line .native-part-name`)].map(node=>node.textContent);
  try{
    await render(['occ:a/body','occ:c','occ:b/pin']);
    assert.deepEqual(marked('selected'),['pin','Bolt']);
    assert.deepEqual(marked('has-selection'),['Brake'],'only the closed group stands in for its part');
    await click(partRow('Brake').querySelector('.export-toggle'));
    assert.deepEqual(marked('selected'),['body','pin','Bolt']);
    assert.deepEqual(marked('has-selection'),[]);
    await render([]);
    assert.deepEqual(marked('selected'),[]);
  }finally{
    await act(async()=>root.unmount());
  }
});

test('the open STL or exported file is the marked row in Models',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  const files=[...nativeFiles,{path:'box.stl',description:'CAD file',diagnostic:null,builders:[{id:'$file',kind:'model_file',label:'box.stl',available:true,reason:'',line:0}]}];
  globalThis.__nativeLiveInvoke=async command=>command==='project_source_index'?{files,directories:['cad','cad/rotor','out','legacy']}:command==='project_git_status'?{repo:false,entries:[]}:{};
  const root=createRoot(document.getElementById('root')),noop=()=>{},opened=[];
  const show=entry=>act(async()=>{
    root.render(React.createElement(ProjectExplorer,{workspace:'open-file-ws',revision:'r1',parts:[],hidden:new Set(),onChooseBuilder:(file,builder)=>opened.push([file,builder]),onSelect:noop,onToggleVisibility:noop,onShowAll:noop,activeModel:{entry,builder:'$file'}}));
    await new Promise(resolve=>setTimeout(resolve,10));
  });
  const marked=()=>[...document.querySelectorAll('.native-models .native-row.selected')].map(row=>row.dataset.rowId);
  try{
    await show('box.stl');
    assert.deepEqual(marked(),['open-file-ws|box.stl#$file']);
    await show('out/rotor-print.step');
    assert.deepEqual(marked(),['open-file-ws|out/rotor-print.step#']);
    await click(document.querySelector('[data-native-row="open-file-ws|box.stl#$file"]'));
    assert.deepEqual(opened,[['box.stl','$file']],'one click opens an imported file');
  }finally{await act(async()=>root.unmount());}
});

test('files dropped on the Explorer are copied into the folder under the pointer and shown',async()=>{
  resetSourceCatalogCache();resetProjectFileWatches();
  const files=[...nativeFiles],sent=[];
  globalThis.__nativeLiveInvoke=async(command,args,options)=>{
    if(command==='project_source_index')return {files:[...files],directories:['cad','cad/rotor','out','legacy']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    if(command==='add_project_file'){
      const header=options.headers['cadpad-file'];
      assert.match(header,/^[\x20-\x7e]*$/,'header values must be ASCII');
      const target=JSON.parse(header),path=(target.folder?target.folder+'/':'')+target.name;
      sent.push([target,[...args]]);
      files.push({path,description:'CAD file',diagnostic:null,builders:[{id:'$file',kind:'model_file',label:target.name,available:true,reason:'',line:0}]});
      return {path};
    }
    return {};
  };
  const root=createRoot(document.getElementById('root')),noop=()=>{};
  const fire=async(type,node,dropped)=>{
    const event=new dom.window.Event(type,{bubbles:true,cancelable:true});
    Object.defineProperty(event,'dataTransfer',{value:{types:['Files'],files:dropped,dropEffect:'none'}});
    await act(async()=>{node.dispatchEvent(event);await new Promise(resolve=>setTimeout(resolve,30));});
    return event;
  };
  const file=(name,bytes)=>({name,size:bytes.length,arrayBuffer:async()=>new Uint8Array(bytes).buffer});
  try{
    await act(async()=>{
      root.render(React.createElement(ProjectExplorer,{workspace:'drop-ws',revision:'r1',parts:[],hidden:new Set(),onChooseBuilder:noop,onSelect:noop,onToggleVisibility:noop,onShowAll:noop}));
      await new Promise(resolve=>setTimeout(resolve,10));
    });
    const folder=()=>rowOf('drop-ws|cad#$folder').querySelector('[data-native-row]');
    assert.equal((await fire('dragover',folder(),[])).defaultPrevented,true);
    assert.equal(document.querySelector('.explorer-drop-hint').textContent,'Add to cad');
    await fire('drop',folder(),[file('bøsning.step',[1,2,255]),file('notes.pdf',[1])]);
    assert.deepEqual(sent,[[{workspace:'drop-ws',folder:'cad',name:'bøsning.step'},[1,2,255]]]);
    assert.equal(document.querySelector('.explorer-drop-hint'),null);
    assert.match(document.querySelector('.explorer-drop-problems').textContent,/notes\.pdf was not added/);
    assert.ok(rowOf('drop-ws|cad/bøsning.step#$file'),'the folder opens to show the new file');
    await fire('drop',document.querySelector('.explorer-tools'),[file('box.stl',[3])]);
    assert.equal(sent[1][0].folder,'','anywhere else adds to the project folder');
    assert.equal(document.querySelector('.explorer-drop-problems'),null);
  }finally{await act(async()=>root.unmount());}
});
