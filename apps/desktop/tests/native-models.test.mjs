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

const rowId=needle=>[...document.querySelectorAll('.native-models .native-row')].find(item=>{
  const id=item.dataset.rowId;
  return id.endsWith(needle)||id.endsWith(needle+'#')||id.slice(0,id.lastIndexOf('#')).endsWith(needle);
})?.dataset.rowId;
const rowOf=needle=>{const id=rowId(needle);return id?document.querySelector(`.native-models [data-row-id="${id}"]`):null;};
const btn=needle=>rowOf(needle)?.querySelector('[data-native-row]');
const labels=()=>[...document.querySelectorAll('.native-models .native-row')].map(item=>item.querySelector('.tree-label,.library-model-name').textContent);
const click=async node=>{assert.ok(node,'expected an element to click');await act(async()=>node.click());};
const typeInto=async(input,value)=>act(async()=>{
  Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(input,value);
  input.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
});

test('Models renders the native catalog with grouping, indentation, disclosure, row actions and ordering',async()=>{
  const root=createRoot(document.getElementById('root'));
  const opened=[];
  const mock=project('order-project');
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:(file,entry)=>opened.push([file,entry])})));
    assert.deepEqual(labels(),['assets','cad','legacy','out'],'folders sort alphabetically and start collapsed');
    assert.equal(btn('$folder').textContent,'assets');
    const cadFolder=rowOf('order-project|cad#$folder');
    assert.equal(cadFolder.querySelector('[data-native-row]').getAttribute('aria-expanded'),'false');

    await click(btn('order-project|cad#$folder'));
    assert.deepEqual(labels(),['assets','cad','rotor','Frame','legacy','out'],'nested folders sort before models inside a folder');
    assert.equal(rowOf('order-project|cad/rotor#$folder').dataset.depth,'1','indentation follows the folder depth');
    assert.equal(rowOf('order-project|cad/frame.cadpad#frame').dataset.depth,'1','a single-model file shows its model directly');

    await click(btn('order-project|cad/rotor#$folder'));
    assert.deepEqual(labels(),['assets','cad','rotor','Frame','rotor.cadpad','Frame','legacy','out'],'a file with several outputs keeps its file row; a same-named model sits in its own folder');
    const nested=rowOf('order-project|cad/rotor/frame.cadpad#frame');
    assert.equal(nested.dataset.depth,'2','a nested model indents one level further');
    assert.notEqual(nested.dataset.rowId,rowOf('order-project|cad/frame.cadpad#frame').dataset.rowId,'row ids keep same-named files apart');
    assert.equal(document.body.textContent.includes('rotor.cadpad.js'),false,'internal generator scripts are never shown as documents');

    await click(btn('order-project|cad/rotor/rotor.cadpad#$file'));
    assert.equal(rowOf('#rotor').dataset.kind,'model','a builder becomes a named model');
    assert.equal(rowOf('#blade').dataset.kind,'output','a second builder becomes a named output');
    assert.equal(rowOf('order-project|cad/rotor/rotor.cadpad#rotor').dataset.depth,'3','outputs indent under their file');
    assert.equal([...document.querySelectorAll('.native-models .library-model-name')].filter(node=>node.textContent==='Frame').length,2,'both same-named files list their own frame');

    const blade=btn('order-project|cad/rotor/rotor.cadpad#blade');
    assert.match(blade.getAttribute('aria-label'),/Blade, output, in cad\/rotor\/rotor\.cadpad/,'rows carry a screen-reader name with kind and owner');
    assert.equal(btn('order-project|cad/rotor/rotor.cadpad#$file').getAttribute('aria-label'),'rotor.cadpad, model file');

    const print=rowOf('rotor-print.stl');
    assert.ok(print,'an exported STL is a row');
    assert.equal(print.dataset.depth,'4','the export indents under the model it came from');
    assert.ok(print.textContent.includes('exported'));
    assert.ok(print.querySelector('.export-stale'),'a stale export is marked');
    assert.ok(rowOf('broken.stl').classList.contains('is-missing'),'a missing export is marked');

    await click(btn('order-project|assets#$folder'));
    assert.ok(rowOf('bracket.step'),'imported files stay discoverable');

    const legacyRow=rowOf('order-project|legacy#$folder');
    await click(btn('order-project|legacy#$folder'));
    assert.equal(btn('order-project|legacy/twisted.py#$file').getAttribute('aria-label'),'twisted.py, legacy Python model, read-only, Legacy Python model. Migrate it to edit; the original file is kept.');
    await click(document.querySelector('.native-models .native-row-legacy .native-row-action'));
    assert.equal(document.querySelector('.native-models .native-row-legacy .native-row-action').textContent,'Migrate…');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:()=>{},onMigrate:migrated=>opened.push(['migrate',migrated.path])})));
    await click(document.querySelector('.native-models .native-row-legacy .native-row-action'));
    assert.deepEqual(opened,[['migrate','legacy/twisted.py']],'legacy Python offers a guided migration action');
  }finally{await act(async()=>root.unmount());}
});

test('one-click open selects the output and keeps the active row revealed',async()=>{
  const root=createRoot(document.getElementById('root'));
  const opened=[];
  const mock=project('open-project');
  const props={mock,onOpen:(file,entry)=>opened.push([file,entry])};
  try{
    // The active model sits in a folder that was never expanded by hand.
    await act(async()=>root.render(React.createElement(NativeModelsTree,{...props,active:{file:'cad/rotor/rotor.cadpad',entry:'blade'}})));
    assert.ok(rowOf('open-project|cad/rotor/rotor.cadpad#blade'),'the active model reveals its folder and file');
    assert.equal(btn('open-project|cad/rotor/rotor.cadpad#blade').getAttribute('aria-current'),'true');
    assert.deepEqual(opened,[],'revealing the active row does not open it again');

    await click(btn('open-project|cad/rotor/rotor.cadpad#blade'));
    assert.deepEqual(opened,[['cad/rotor/rotor.cadpad','blade']],'one click opens the selected output');
    await click(btn('open-project|cad/rotor/rotor.cadpad#rotor'));
    assert.deepEqual(opened.at(-1),['cad/rotor/rotor.cadpad','rotor'],'tab reuse opens the other output of the same file');
    await click(btn('open-project|cad/frame.cadpad#frame'));
    assert.deepEqual(opened.at(-1),['cad/frame.cadpad','frame']);
    await click(btn('open-project|cad/rotor/frame.cadpad#frame'));
    assert.deepEqual(opened.at(-1),['cad/rotor/frame.cadpad','frame'],'switching between same-named files opens the right one');

    const scroller=document.querySelector('.native-models-scroll');
    Object.defineProperty(scroller,'clientHeight',{configurable:true,value:100});
    Object.defineProperty(rowOf('open-project|cad/rotor/frame.cadpad#frame'),'offsetTop',{configurable:true,value:260});
    await act(async()=>root.render(React.createElement(NativeModelsTree,{...props,active:{file:'cad/rotor/frame.cadpad',entry:'frame'},revealToken:1})));
    assert.equal(scroller.scrollTop,210,'the active row scrolls roughly to the center of its pane');
    assert.equal(document.activeElement.dataset.rowId,'open-project|cad/rotor/frame.cadpad#frame','reveal focuses the active row');
  }finally{await act(async()=>root.unmount());}
});

test('selecting a model expands it so its parts are shown',async()=>{
  const root=createRoot(document.getElementById('root'));
  const mock=project('expand-project');
  const opened=[];
  const setPartsHost=()=>{};
  function Host(){
    const [active,setActive]=React.useState({file:'cad/rotor/rotor.cadpad',entry:'rotor'});
    return React.createElement(NativeModelsTree,{mock,active,onPartsHost:setPartsHost,
      onOpen:(file,entry)=>{opened.push([file,entry]);setActive({file,entry});}});
  }
  const partsUnder=needle=>rowOf(needle)?.nextElementSibling?.classList.contains('native-model-parts')??false;
  try{
    await act(async()=>root.render(React.createElement(Host)));
    const model='expand-project|cad/rotor/rotor.cadpad#rotor';
    assert.equal(partsUnder(model),true,'the active model starts expanded with its parts');
    await click(document.querySelector('.export-toggle[aria-label="Hide contents of Rotor"]'));
    assert.equal(partsUnder(model),false,'collapsing the model hides its parts');
    await click(btn(model));
    assert.equal(partsUnder(model),true,'selecting the model expands it again');
    assert.deepEqual(opened,[['cad/rotor/rotor.cadpad','rotor']]);

    const blade='expand-project|cad/rotor/rotor.cadpad#blade';
    await click(document.querySelector('.export-toggle[aria-label="Hide contents of Blade"]'));
    assert.equal(partsUnder(blade),false,'an inactive model can be collapsed');
    await click(btn(blade));
    assert.equal(partsUnder(blade),true,'selecting a collapsed model expands it to show its parts');
    assert.deepEqual(opened.at(-1),['cad/rotor/rotor.cadpad','blade']);
  }finally{await act(async()=>root.unmount());}
});

test('a folder holding the active model collapses and expands, even while the builder is busy',async()=>{
  const root=createRoot(document.getElementById('root'));
  const mock=project('collapse-project');
  const props={mock,onOpen:()=>{},active:{file:'cad/rotor/rotor.cadpad',entry:'blade'},disabled:true};
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,props)));
    assert.ok(rowOf('collapse-project|cad/rotor/rotor.cadpad#blade'),'the active model starts revealed');
    await click(btn('collapse-project|cad/rotor#$folder'));
    assert.equal(rowOf('collapse-project|cad/rotor/rotor.cadpad#blade'),null,'collapsing the folder hides the active model');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{...props,mock:{...mock}})));
    assert.equal(rowOf('collapse-project|cad/rotor/rotor.cadpad#blade'),null,'a catalog refresh keeps the folder collapsed');
    await click(btn('collapse-project|cad/rotor#$folder'));
    assert.ok(rowOf('collapse-project|cad/rotor/rotor.cadpad#blade'),'expanding the folder shows it again');
  }finally{await act(async()=>root.unmount());}
});

test('a late response never replaces a newer selection',async()=>{
  const root=createRoot(document.getElementById('root'));
  const props={mock:project('late-project'),onOpen:()=>{}};
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,props)));
    await click(btn('late-project|cad#$folder'));
    await click(btn('late-project|cad/frame.cadpad#frame'));
    await click(btn('late-project|cad/rotor#$folder'));
    await click(btn('late-project|cad/rotor/frame.cadpad#frame'));
    assert.equal(document.querySelectorAll('.native-models [aria-current="true"]').length,1);
    assert.equal(document.querySelector('.native-models [aria-current="true"]').dataset.rowId,'late-project|cad/rotor/frame.cadpad#frame');
    // The first open resolves late: the newer selection stays highlighted.
    await act(async()=>root.render(React.createElement(NativeModelsTree,{...props,active:{file:'cad/frame.cadpad',entry:'frame'}})));
    assert.equal(document.querySelector('.native-models [aria-current="true"]').dataset.rowId,'late-project|cad/rotor/frame.cadpad#frame','a late response does not replace a newer selection');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{...props,active:{file:'cad/rotor/frame.cadpad',entry:'frame'}})));
    assert.equal(document.querySelector('.native-models [aria-current="true"]').dataset.rowId,'late-project|cad/rotor/frame.cadpad#frame');
    await act(async()=>root.render(React.createElement(NativeModelsTree,{...props,active:{file:'cad/frame.cadpad',entry:'frame'}})));
    assert.equal(document.querySelector('.native-models [aria-current="true"]').dataset.rowId,'late-project|cad/frame.cadpad#frame','a newer selection from elsewhere wins once nothing is pending');
  }finally{await act(async()=>root.unmount());}
});

test('search reveals matching descendants and restores expansion and scroll when cleared',async()=>{
  const root=createRoot(document.getElementById('root'));
  const mock=project('search-project');
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:()=>{}})));
    await click(btn('search-project|cad#$folder'));
    await click(btn('search-project|cad/rotor#$folder'));
    assert.ok(rowOf('search-project|cad/rotor/rotor.cadpad#$file'));
    const scroller=document.querySelector('.native-models-scroll');
    const search=document.querySelector('[aria-label="Search native models"]');
    await click(btn('search-project|cad#$folder'));
    await click(btn('search-project|cad#$folder'));
    scroller.scrollTop=140;
    await typeInto(search,'blade');
    assert.ok(rowOf('#blade'),'the matching output is listed');
    assert.ok(rowOf('search-project|cad#$folder')&&rowOf('search-project|cad/rotor#$folder'),'ancestors are revealed while filtering');
    assert.equal(rowOf('search-project|cad/frame.cadpad#$file'),null,'unrelated rows are hidden while filtering');
    const filteredScroll=scroller.scrollTop;
    await typeInto(search,'zzzz');
    assert.match(document.querySelector('.native-models [role="status"]').textContent,/No matching models/);
    await click(document.querySelector('[aria-label="Clear native model search"]'));
    assert.ok(rowOf('search-project|cad/rotor/rotor.cadpad#$file'),'clearing restores the previous expansion');
    assert.equal(scroller.scrollTop,140,'clearing restores the previous scroll position');
    assert.ok(filteredScroll>=0);
    await typeInto(search,'rotor.cadpad');
    assert.ok(rowOf('search-project|out/rotor-print.stl#'),'exports are found through their provenance');
    await typeInto(search,'');
    assert.equal(scroller.scrollTop,140);
  }finally{await act(async()=>root.unmount());}
});

test('expansion and selection persist per project',async()=>{
  const root=createRoot(document.getElementById('root'));
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-a'),onOpen:()=>{}})));
    await click(btn('persist-a|cad#$folder'));
    await click(btn('persist-a|cad/rotor#$folder'));
    await click(btn('persist-a|cad/rotor/rotor.cadpad#$file'));
    await click(btn('persist-a|cad/rotor/rotor.cadpad#blade'));
    const saved=JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:persist-a'));
    assert.deepEqual(saved.selected,{file:'cad/rotor/rotor.cadpad',entry:'blade'});
    assert.ok(saved.openRows.includes('persist-a|cad/rotor#$folder'));
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-b'),onOpen:()=>{}})));
    assert.equal(rowOf('persist-b|cad/rotor#$folder'),null,'another project starts with its own layout');
    assert.notEqual(window.localStorage.getItem('cadpad.native-project.v1:persist-b'),null,'the second project saves its own state');
    await act(async()=>root.render(null));
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-a'),onOpen:()=>{}})));
    assert.ok(rowOf('persist-a|cad/rotor/rotor.cadpad#blade'),'reopening a project restores its expansion');
    // A closed group stays closed across reloads.
    await click(document.querySelector('.native-models .export-toggle[aria-label="Hide contents of Rotor"]'));
    assert.equal(rowOf('persist-a|out/rotor-print.stl#'),null,'the closed group hides its exported files');
    await act(async()=>root.render(null));
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('persist-a'),onOpen:()=>{}})));
    assert.equal(rowOf('persist-a|out/rotor-print.stl#'),null,'a closed group is remembered');
    const reloaded=JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:persist-a'));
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

test('the open model names the file it was remade from and labels its exports',async()=>{
  const root=createRoot(document.getElementById('root'));
  const opened=[];
  const remade=(id,basedOn)=>({
    project:{id,name:id},
    models:[{path:'box.cadpad',outputs:[{id:'box',name:'Box'}],basedOn}],
    exports:[{path:'box-let.stl',format:'stl',origin:{file:'box.cadpad',output:'box'}},{path:'orphan.stl',format:'stl'}],
    imports:[{path:'box.stl',format:'stl'}],
  });
  const render=(mock,active={file:'box.cadpad',entry:'box'})=>act(async()=>root.render(React.createElement(NativeModelsTree,{mock,active,onOpen:(file,entry)=>opened.push([file,entry])})));
  const line=()=>document.querySelector('.native-based-on');
  const hint=needle=>rowOf(needle).querySelector('.export-hint');
  try{
    await render(remade('based-present','box.stl'));
    assert.equal(hint('box-let.stl#').textContent,'exported from this model');
    assert.equal(hint('box-let.stl#').title,'exported from this model');
    assert.equal(hint('orphan.stl#').textContent,'exported');
    assert.equal(line().textContent,'based on box.stl');
    assert.equal(line().querySelector('button').title,'box.stl');
    assert.ok(line().previousElementSibling.dataset.rowId.endsWith('box.cadpad#box'),'the line sits under the model, before its exports');
    await click(line().querySelector('button'));
    assert.deepEqual(opened,[['box.stl','$file']]);

    await render(remade('based-absent','old/gone.stl'));
    assert.equal(line().textContent,'based on gone.stl (not in Models)');
    assert.equal(line().querySelector('button'),null);

    await render(remade('based-closed','box.stl'),null);
    assert.equal(line(),null,'only the open model shows it');
  }finally{await act(async()=>root.unmount());}
});

test('exported and imported files preview, open and relink without running a generator',async()=>{
  const root=createRoot(document.getElementById('root'));
  const events=[];
  calls.length=0;
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,{
      mock:project('asset-project'),
      active:{file:'cad/rotor/rotor.cadpad',entry:'rotor'},
      onOpen:(...args)=>events.push(['open',...args]),
      onRelink:item=>events.push(['relink',item.path]),
      onPreview:item=>events.push(['preview',item.kind,item.path]),
    })));
    await click(btn('asset-project|out/rotor-print.stl#'));
    const preview=document.querySelector('.native-asset-preview');
    assert.ok(preview,'an exported file opens a preview');
    assert.equal(preview.querySelector('strong').textContent,'rotor-print.stl');
    assert.match(preview.textContent,/Exported STL/);
    assert.match(preview.textContent,/Exported from cad\/rotor\/rotor\.cadpad/,'the preview names its provenance');
    assert.match(preview.textContent,/Out of date/,'a stale export says so in the preview');
    assert.equal(events.filter(([kind])=>kind==='preview').length,1);
    assert.deepEqual(events.filter(([kind])=>kind==='open'),[],'previewing does not open or rebuild anything');
    assert.deepEqual(calls,[],'no generator or command runs for a preview');
    await click([...preview.querySelectorAll('button')].find(button=>button.textContent==='Open'));
    assert.deepEqual(events.at(-1),['open','out/rotor-print.stl','$file'],'Open hands the exported file to a tab');

    await click(btn('asset-project|out/broken.stl#'));
    const missing=document.querySelector('.native-asset-preview');
    assert.match(missing.textContent,/File is missing/);
    await click([...missing.querySelectorAll('button')].find(button=>button.textContent==='Relink…'));
    assert.deepEqual(events.at(-1),['relink','out/broken.stl'],'a missing export can be relinked');

    await click(btn('asset-project|assets#$folder'));
    await click(btn('asset-project|assets/bracket.step#$file'));
    assert.deepEqual(events.at(-1),['open','assets/bracket.step','$file',false],'an imported file opens on click like a model');
    assert.equal(document.querySelector('.native-asset-preview'),null,'opening a model closes the details card');
    const imported=btn('asset-project|assets/bracket.step#$file');
    assert.equal(imported.getAttribute('aria-current'),'true','the open import is marked in the tree');
    assert.equal(imported.textContent,'bracket.step','the row carries no import badge');
    assert.equal(imported.closest('.native-row').querySelector('.native-row-action'),null,'the row itself opens the file');
    assert.deepEqual(calls,[]);
  }finally{await act(async()=>root.unmount());}
});

test('git marks, repair prompts, large trees and keyboard navigation',async()=>{
  const root=createRoot(document.getElementById('root'));
  const events=[];
  const mock=project('shell-project');
  try{
    const git=indexGit([{path:'cad/frame.cadpad',change:'modified',directory:false},{path:'cad/rotor',change:'untracked',directory:true}]);
    await act(async()=>root.render(React.createElement(NativeModelsTree,{
      mock,git,onOpen:()=>{},
      repairs:[{id:'model:cad/gone.cadpad',missing:'cad/gone.cadpad',reason:'gone.cadpad was moved or deleted outside Cadpad.',options:['Relink to another model file','Remove it from the project']}],
      onRepair:repair=>events.push(['repair',repair.id]),
    })));
    await click(btn('shell-project|cad#$folder'));
    assert.ok(rowOf('shell-project|cad#$folder').querySelector('.git-dot'),'a folder holding a changed file is marked');
    assert.match(btn('shell-project|cad#$folder').getAttribute('aria-label'),/Changed/);
    assert.ok(btn('shell-project|cad/rotor#$folder').classList.contains('git-new'),'an untracked folder is marked new');
    const repair=document.querySelector('.native-repairs [role="alert"]');
    assert.match(repair.textContent,/moved or deleted outside Cadpad/);
    await click([...repair.querySelectorAll('button')].find(button=>button.textContent==='Relink to another model file'));
    assert.deepEqual(events.at(-1),['repair','model:cad/gone.cadpad'],'repair prompts are actionable');

    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,rowLimit:2,onOpen:()=>{}})));
    assert.equal(document.querySelectorAll('.native-models .native-row').length,2,'large trees render a bounded list');
    assert.match(document.querySelector('.native-show-more').textContent,/Show 2 more/);
    await click(document.querySelector('.native-show-more'));
    assert.equal(document.querySelectorAll('.native-models .native-row').length,4,'Show more reveals the next rows');

    const rows=[...document.querySelectorAll('.native-models [data-native-row]')];
    rows[0].focus();
    assert.equal(document.activeElement,rows[0]);
    await act(async()=>{rows[0].dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true}));});
    assert.equal(document.activeElement,rows[1],'ArrowDown moves to the next row');
    await act(async()=>{rows[1].dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'End',bubbles:true}));});
    assert.equal(document.activeElement,rows.at(-1),'End jumps to the last row');
  }finally{await act(async()=>root.unmount());}
});

test('quick open finds files, folders, models and outputs and reveals them in Models',async()=>{
  const root=createRoot(document.getElementById('root'));
  const events=[];
  const props={mock:project('quick-project'),open:true,onClose:()=>events.push(['close']),onOpen:(...args)=>events.push(['open',...args]),onReveal:id=>events.push(['reveal',id])};
  try{
    await act(async()=>root.render(React.createElement(NativeQuickOpen,props)));
    const dialog=document.querySelector('[aria-label="Quick open in project"]');
    assert.equal(dialog.getAttribute('role'),'dialog');
    const search=document.querySelector('[aria-label="Search native project"]');
    const names=()=>[...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent);
    assert.ok(names().includes('rotor.cadpad')&&names().includes('Rotor')&&names().includes('Blade')&&names().includes('rotor'),'files, models, outputs and folders are all listed');
    await typeInto(search,'blade');
    assert.equal(names()[0],'Blade');
    await act(async()=>search.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
    assert.deepEqual(events.filter(([kind])=>kind!=='close').map(([kind,value])=>[kind,value]),[['open','cad/rotor/rotor.cadpad'],['reveal','quick-project|cad/rotor/rotor.cadpad#blade']],'Enter opens the output and reveals it in Models');
    assert.ok(events.some(([kind])=>kind==='close'));
    await act(async()=>root.render(React.createElement(NativeQuickOpen,{...props,open:true})));
    const fresh=document.querySelector('[aria-label="Search native project"]');
    await typeInto(fresh,'cad/rotor');
    await act(async()=>fresh.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true})));
    assert.ok(document.querySelector('.quick-model-row.highlighted'));
    await typeInto(fresh,'zzzz');
    assert.match(document.querySelector('[role="status"]').textContent,/No matching models/);
    await act(async()=>document.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true})));
    assert.ok(events.filter(([kind])=>kind==='close').length>=2,'Escape closes quick open');
  }finally{await act(async()=>root.unmount());}
});

test('New Model derives the file name from the name, and Delete Model names the file',async()=>{
  const root=createRoot(document.getElementById('root'));
  const deleted=[],renamed=[],mock=project('naming');
  try{
    calls.length=0;
    const props={mock,workspace:'ws',onOpen:()=>{},onNewModel:()=>{},onRenameModel:async(file,name)=>{renamed.push([file,name]);},onDeleteModel:(file,name)=>deleted.push([file,name])};
    await act(async()=>root.render(React.createElement(NativeModelsTree,props)));
    await act(async()=>root.render(React.createElement(NativeModelsTree,{...props,newItem:{kind:'model',token:1}})));
    const input=document.querySelector('[aria-label="New model name"]');
    assert.equal(input.value,'Untitled');
    const enter=()=>act(async()=>input.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
    await typeInto(input,'///');
    await enter();
    assert.equal(calls.some(call=>call[0]==='create_project_model'),false,'a name without letters is refused');
    await typeInto(input,'String_clamp_alternative.cadpad');
    assert.equal(document.querySelector('.draft-file-name').textContent,'string_clamp_alternative.cadpad');
    await enter();
    assert.deepEqual(calls.find(call=>call[0]==='create_project_model')[1],{workspace:'ws',path:'string_clamp_alternative.cadpad',name:'String clamp alternative'});
    const rightClick=needle=>act(async()=>rowOf(needle).dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true})));
    const item=()=>[...document.querySelectorAll('.explorer-menu [role=menuitem]')].find(node=>node.textContent==='Delete Model');
    await click(rowOf('|cad').querySelector('[data-native-row]'));
    await rightClick('cad/frame.cadpad');
    await click(item());
    assert.deepEqual(deleted,[['cad/frame.cadpad','Frame']]);
    assert.equal(document.querySelector('.explorer-menu'),null);
    await rightClick('cad/frame.cadpad');
    await click([...document.querySelectorAll('.explorer-menu [role=menuitem]')].find(node=>node.textContent==='Rename…'));
    const rename=document.querySelector('[aria-label="New name for Frame"]');
    await typeInto(rename,'Main frame');
    await act(async()=>rename.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
    assert.deepEqual(renamed,[['cad/frame.cadpad','Main frame']],'renaming keeps the file path');
    assert.equal(document.querySelector('[aria-label="New name for Frame"]'),null);
    await rightClick('cad/rotor');
    assert.equal(item(),undefined,'folders have no Delete Model');
  }finally{await act(async()=>root.unmount());}
});

test('Explorer keeps saved section sizes while the source index loads',async()=>{
  const root=createRoot(document.getElementById('root'));
  const invoke=globalThis.__nativeModelsInvoke,key='cadpad.native-project.v1:live-ws',saved={components:1.7,objects:.6};
  let resolve;
  const index=new Promise(done=>{resolve=done;});
  globalThis.__nativeModelsInvoke=(command,...rest)=>command==='project_source_index'?index:invoke(command,...rest);
  const shown=()=>[...document.querySelectorAll('.project-explorer>.sidebar-content-sections>.sidebar-section')].map(section=>Number(section.style.getPropertyValue('--section-weight')));
  try{
    localStorage.setItem(key,JSON.stringify({weights:saved}));
    await act(async()=>root.render(React.createElement(ProjectExplorer,{workspace:'live-ws',revision:'r1',parts:[],hidden:new Set(),onChooseBuilder:()=>{},onSelect:()=>{},onToggleVisibility:()=>{},onShowAll:()=>{}})));
    assert.deepEqual(shown(),[1.7,.6]);
    await act(async()=>resolve({files:[{path:'gear.cadpad',description:'',builders:[],diagnostic:null,native:{name:'Gear'}}]}));
    assert.ok(document.querySelector('[aria-label="Native models"]'),'the index loaded');
    assert.deepEqual(JSON.parse(localStorage.getItem(key)).weights,saved);
    assert.deepEqual(shown(),[1.7,.6]);
  }finally{await act(async()=>root.unmount());globalThis.__nativeModelsInvoke=invoke;}
});

test('Explorer renders the native catalog under Models and persists section state per project',async()=>{
  const root=createRoot(document.getElementById('root'));
  const opened=[];
  const explorer={workspace:'native-ws',revision:'r1',parts:[],hidden:new Set(),onChooseBuilder:(file,entry)=>opened.push([file,entry]),onSelect:()=>{},onToggleVisibility:()=>{},onShowAll:()=>{}};
  try{
    // A saved project opens every section, so the Models/Parts resizer exists.
    localStorage.setItem('cadpad.native-project.v1:drone','{}');
    await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,nativeCatalog:drone,nativeModel:React.createElement('p',{className:'native-model-steps'},'Steps')})));
    assert.ok(document.querySelector('[aria-label="Native models"]'),'the Models section renders the native catalog');
    assert.equal(document.querySelector('[aria-label="Indexed models"]'),null,'the source index is not mounted for a native project');
    assert.ok(document.querySelector('.native-model-steps'),'ordered steps and occurrences render under Parts');
    await click(btn('drone|cad#$folder'));
    await click(btn('drone|cad/frame.cadpad#frame'));
    assert.deepEqual(opened,[['cad/frame.cadpad','frame']]);
    const sections=document.querySelectorAll('.project-explorer>.sidebar-content-sections>.sidebar-section');
    assert.ok(sections.length>=2);
    const resizer=document.querySelector('.sidebar-content-sections [aria-label="Resize Models and Parts"]');
    const before=JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:drone')??'{}');
    assert.ok(Array.isArray(before.openRows),'native project state records the open rows');
    await act(async()=>resizer.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true})));
    const sized=JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:drone'));
    assert.ok(Object.values(sized.weights??{}).some(value=>value>0),'section sizes persist in the native project state');
    await click(btn('drone|cad/rotor#$folder'));
    assert.deepEqual(JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:drone')).weights,sized.weights,'opening a row leaves the section sizes alone');
    const shown=()=>[...document.querySelectorAll('.project-explorer>.sidebar-content-sections>.sidebar-section')].map(section=>section.style.getPropertyValue('--section-weight'));
    const dragged=shown();
    await act(async()=>root.render(null));
    await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,nativeCatalog:drone})));
    assert.deepEqual(shown(),dragged,'a remount shows the dragged sizes');
    await act(async()=>document.querySelector('.project-explorer>.sidebar-content-sections>.sidebar-section .sidebar-section-heading button').click());
    const collapsed=JSON.parse(window.localStorage.getItem('cadpad.native-project.v1:drone'));
    assert.ok(collapsed.collapsedSections.includes('components'),'collapsed sections persist per project');
    assert.deepEqual(collapsed.selected,{file:'cad/frame.cadpad',entry:'frame'},'the selection is kept with the project layout');
    await act(async()=>root.render(null));
    await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,nativeCatalog:drone,nativeModel:React.createElement('p',{className:'native-model-steps'},'Steps')})));
    assert.ok(rowOf('drone|cad/frame.cadpad#frame'),'the reopened project keeps its expansion and selection');
    assert.equal(document.querySelector('.project-explorer>.sidebar-content-sections>.sidebar-section>div[id]').hidden,true,'a collapsed section stays collapsed');
    for(const [label,field] of [['New Model','New model name'],['New Folder','New folder name']]){
      await click(document.querySelector('[aria-label="New model or folder"]'));
      await click([...document.querySelectorAll('[role="menuitem"]')].find(item=>item.textContent===label));
      assert.ok(document.querySelector(`[aria-label="${field}"]`),`${label} starts naming at the top of the project`);
      assert.equal(document.querySelector('.project-explorer>.sidebar-content-sections>.sidebar-section>div[id]').hidden,false,'the Models section opens to show the name field');
    }
  }finally{await act(async()=>root.unmount());dom.window.close();await rm(directory,{recursive:true,force:true});delete globalThis.__nativeModelsInvoke;}
});

test('a model that cannot be built stays clickable and explains why instead of opening',async()=>{
  const root=createRoot(document.getElementById('root'));
  const opened=[];
  const mock={project:{id:'broken-project',name:'Broken'},folders:[],models:[{path:'gear.cadpad',outputs:[{id:'$native',name:'Gear'}],readOnlyReason:'INVALID_PROFILE: polygon profile needs 3 to 256 points'}]};
  try{
    await act(async()=>root.render(React.createElement(NativeModelsTree,{mock,onOpen:(file,entry)=>opened.push([file,entry])})));
    assert.deepEqual(labels(),['Gear'],'a single-model file shows the model without a file row');
    const row=btn('broken-project|gear.cadpad#$native');
    assert.equal(row.disabled,false,'the row is not silently disabled');
    assert.ok(rowOf('broken-project|gear.cadpad#$native').querySelector('.native-broken'),'the row is marked as failing');
    await click(row);
    assert.deepEqual(opened,[],'a model that cannot be built is not opened');
    const preview=document.querySelector('.native-asset-preview');
    assert.match(preview.textContent,/can’t be built/);
    assert.match(preview.textContent,/polygon profile needs 3 to 256 points/);
  }finally{await act(async()=>root.unmount());}
});

test('other open models with a canvas selection are marked, through closed folders',async()=>{
  localStorage.clear();
  const root=createRoot(document.getElementById('root'));
  const marked=()=>[...document.querySelectorAll('.native-row.has-selection')].map(item=>item.dataset.rowId.split('|')[1]);
  const render=selectedModels=>act(async()=>root.render(React.createElement(NativeModelsTree,{mock:project('marks'),selectedModels,onOpen:()=>{}})));
  try{
    await render([{file:'cad/frame.cadpad',entry:'frame'}]);
    assert.equal(marked().length,1);
    assert.ok(marked()[0].startsWith('cad#'),'the closed folder is marked');
    await click(rowOf('|cad').querySelector('[data-native-row]'));
    assert.deepEqual(marked(),['cad/frame.cadpad#frame']);
    await render([]);
    assert.deepEqual(marked(),[]);
  }finally{
    await act(async()=>root.unmount());
  }
});
