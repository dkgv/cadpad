// Native Models section, quick open and Explorer wiring (U03/U04/U05/U06/U09).
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-models-'));
const result=await build({
  stdin:{contents:"export {NativeModelsTree} from './native-models';export {NativeQuickOpen} from './native-quick-open';export {ProjectExplorer} from './explorer';export {indexGit} from './source-catalog';",
    resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},
  bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],
  plugins:[{name:'native-fixture',setup(builder){
    builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));
    builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__nativeModelsInvoke(...args);export class Channel{id=1;onmessage=()=>{};}',loader:'js'}));
    builder.onResolve({filter:/^@tauri-apps\/api\/menu$/},()=>({path:'@tauri-apps/api/menu',namespace:'fixturedep'}));
    builder.onLoad({filter:/.*/,namespace:'fixturedep'},()=>({contents:'export class Menu{static async new(){return {popup:async()=>{},close:async()=>{}};}}',loader:'js'}));
  }}],
});
const file=path.join(directory,'native-models.mjs');
await writeFile(file,result.outputFiles[0].text);
const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent','localStorage','Storage','CustomEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
globalThis.IS_REACT_ACT_ENVIRONMENT=true;
const calls=[];
globalThis.__nativeModelsInvoke=async(...args)=>{calls.push(args);return {files:[],entries:[]};};
const {createRoot}=await import('react-dom/client');
const {NativeModelsTree,NativeQuickOpen,ProjectExplorer,indexGit}=await import(pathToFileURL(file));

const drone={
  project:{id:'drone',name:'Drone'},
  folders:['cad','cad/rotor','out'],
  models:[
    {path:'cad/rotor/rotor.cadpad',outputs:[{id:'rotor',name:'Rotor'},{id:'blade',name:'Blade',kind:'output'}]},
    {path:'cad/frame.cadpad',outputs:[{id:'frame',name:'Frame'}]},
    {path:'cad/rotor/frame.cadpad',outputs:[{id:'frame',name:'Frame'}]},
  ],
  exports:[
    {path:'out/rotor-print.stl',format:'stl',origin:{file:'cad/rotor/rotor.cadpad',output:'rotor'},stale:true},
    {path:'out/broken.stl',format:'stl',origin:{file:'cad/rotor/rotor.cadpad',output:'blade'},missing:true},
  ],
  imports:[{path:'assets/bracket.step',format:'step'}],
  legacy:[{path:'legacy/twisted.py'}],
  internal:['cad/rotor/rotor.cadpad.js'],
};
const project=id=>({...drone,project:{id,name:id}});

const rowId=needle=>[...document.querySelectorAll('.native-models .native-row')].find(item=>item.dataset.rowId.endsWith(needle))?.dataset.rowId;
const rowOf=needle=>{const id=rowId(needle);return id?document.querySelector(`.native-models [data-row-id="${id}"]`):null;};
const btn=needle=>rowOf(needle)?.querySelector('[data-native-row]');
const labels=()=>[...document.querySelectorAll('.native-models .native-row')].map(item=>item.querySelector('.tree-label,.library-model-name').textContent);
const click=async node=>{assert.ok(node,'expected an element to click');await act(async()=>node.click());};
const typeInto=async(input,value)=>act(async()=>{
  Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(input,value);
  input.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
});

test('expansion and selection persist per project',async()=>{
  const root=createRoot(document.getElementById('root'));
  try{
    console.error('step1');await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-a'),onOpen:()=>{}})));console.error('step2');
    await click(btn('persist-a|cad#$folder'));
    await click(btn('persist-a|cad/rotor#$folder'));
    await click(btn('persist-a|cad/rotor/rotor.cadpad#$file'));
    await click(btn('persist-a|cad/rotor/rotor.cadpad#blade'));
    console.error('step3');const saved=JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:persist-a'));
    assert.deepEqual(saved.selected,{file:'cad/rotor/rotor.cadpad',entry:'blade'});
    assert.ok(saved.openRows.includes('persist-a|cad/rotor#$folder'));
    console.error('step4');await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-b'),onOpen:()=>{}})));console.error('step5');
    assert.equal(rowOf('persist-b|cad/rotor#$folder'),null,'another project starts with its own layout');
    assert.notEqual(window.localStorage.getItem('cadpad.native-project.v1:persist-b'),null,'the second project saves its own state');
    console.error('step6');await act(async()=>root.render(null));console.error('step7');
    console.error('step1');await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-a'),onOpen:()=>{}})));console.error('step2');
    assert.ok(rowOf('persist-a|cad/rotor/rotor.cadpad#blade'),'reopening a project restores its expansion');
    // A closed group stays closed across reloads.
    await click(document.querySelector('.native-models .export-toggle[aria-label="Hide contents of Rotor"]'));
    assert.equal(rowOf('persist-a|out/rotor-print.stl#'),null,'the closed group hides its exported files');
    console.error('step6');await act(async()=>root.render(null));console.error('step7');
    console.error('step1');await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-a'),onOpen:()=>{}})));console.error('step2');
    assert.equal(rowOf('persist-a|out/rotor-print.stl#'),null,'a closed group is remembered');
    console.error('step8');const reloaded=JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:persist-a'));
    assert.ok(reloaded.collapsedRows.includes('persist-a|cad/rotor/rotor.cadpad#rotor'));
    assert.deepEqual(reloaded.selected,{file:'cad/rotor/rotor.cadpad',entry:'blade'},'the selected output survives the reload');
  }finally{await act(async()=>root.unmount());}
});

test('indexing status is announced while busy and cleared afterwards',async()=>{
  const root=createRoot(document.getElementById('root'));
  const mock=project('status-project');
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:()=>{},status:{phase:'busy',label:'Indexing project'}})));
    const status=document.querySelector('.native-models-status');
    assert.equal(status.getAttribute('role'),'status');
    assert.equal(status.textContent,'Indexing project…');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:()=>{},status:{phase:'idle'}})));
    assert.equal(document.querySelector('.native-models-status'),null,'the status is cleared on success');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:()=>{},status:{phase:'error',message:'Project index is unavailable'}})));
    assert.equal(document.querySelector('.native-models-status'),null,'a failure clears the busy status');
    assert.equal(document.querySelector('.native-models-error').getAttribute('role'),'alert');
    assert.equal(document.querySelector('.native-models-error').textContent,'Project index is unavailable');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:()=>{},status:{phase:'busy',label:'Loading outputs'}})));
    assert.equal(document.querySelector('.native-models-status').textContent,'Loading outputs…');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:()=>{},status:{phase:'idle'}})));
    assert.equal(document.querySelector('.native-models-status'),null,'cancelling clears the status');
  }finally{await act(async()=>root.unmount());}
});

