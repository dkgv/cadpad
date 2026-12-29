// Managed generator files against the owning model in the Models tree (S04): browser DOM with a mock catalog.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-managed-ui-'));
const result=await build({
  stdin:{contents:"export {NativeModelsTree} from './native-models';export {managedFileRows,managedFileGitIndex} from './native-managed-files';",
    resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},
  bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],
  plugins:[{name:'native-fixture',setup(builder){
    builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));
    builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__nativeModelsInvoke(...args);export class Channel{id=1;onmessage=()=>{}};',loader:'js'}));
    builder.onResolve({filter:/^@tauri-apps\/api\/menu$/},()=>({path:'@tauri-apps/api/menu',namespace:'fixturedep'}));
    builder.onLoad({filter:/.*/,namespace:'fixturedep'},()=>({contents:'export class Menu{static async new(){return {popup:async()=>{},close:async()=>{}};}}',loader:'js'}));
  }}],
});
const file=path.join(directory,'native-managed-ui.mjs');
await writeFile(file,result.outputFiles[0].text);
const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent','localStorage','Storage','CustomEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
globalThis.IS_REACT_ACT_ENVIRONMENT=true;
globalThis.__nativeModelsInvoke=async()=>({files:[],entries:[]});
const {createRoot}=await import('react-dom/client');
const {NativeModelsTree,managedFileRows,managedFileGitIndex}=await import(pathToFileURL(file));

const digestA='a'.repeat(64);
const mock={project:{id:'managed-project',name:'Managed'},folders:['cad','cad/rotor'],
  models:[{path:'cad/rotor/rotor.cadpad',outputs:[{id:'rotor',name:'Rotor'}]}]};
const rows=managedFileRows(
  [{digest:digestA,model:'cad/rotor/rotor.cadpad',feature:'Blades'}],
  [{digest:digestA,present:false}],
);
const click=async node=>{assert.ok(node,'expected an element to click');await act(async()=>node.click());};
const rowOf=id=>document.querySelector(`.native-models [data-row-id="${id}"]`);

test('a missing managed file is reported against its model with Restore and Retry',async()=>{
  const root=createRoot(document.getElementById('root'));
  const events=[];
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,{
      mock,managedFiles:rows,git:managedFileGitIndex(rows),onOpen:()=>{},
      onManagedAction:(row,action)=>events.push([row.digest,action]),
    })));
    const notice=document.querySelector('.native-managed-files [role="alert"]');
    assert.ok(notice,'a managed-file problem is announced');
    assert.match(notice.textContent,/Blades in cad\/rotor\/rotor\.cadpad needs generated logic that is missing/);
    assert.equal(/\.js|\.cadpad\/generators|locate|browse/i.test(notice.textContent),false,'the notice never names a script file or a store path');
    const buttons=[...notice.querySelectorAll('button')].map(button=>button.textContent);
    assert.deepEqual(buttons,['Restore','Retry'],'only Restore and Retry are offered');
    await click(notice.querySelectorAll('button')[0]);
    assert.deepEqual(events,[[digestA,'restore']],'choosing Restore reports the action');
    await click(document.querySelector('.native-managed-files [role="alert"] button:nth-of-type(2)'));
    assert.deepEqual(events.at(-1),[digestA,'retry']);

    await click(rowOf('managed-project|cad#$folder').querySelector('[data-native-row]'));
    await click(rowOf('managed-project|cad/rotor#$folder').querySelector('[data-native-row]'));
    const modelRow=rowOf('managed-project|cad/rotor/rotor.cadpad#rotor').querySelector('[data-native-row]');
    assert.ok(modelRow.classList.contains('git-deleted'),'the change is filed under the model that owns it');
    assert.match(modelRow.getAttribute('aria-label'),/Deleted/);
  }finally{await act(async()=>root.unmount());dom.window.close();await rm(directory,{recursive:true,force:true});delete globalThis.__nativeModelsInvoke;}
});
