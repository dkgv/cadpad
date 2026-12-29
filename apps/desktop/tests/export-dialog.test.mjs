import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const builder=id=>({id,label:id,kind:'part',available:true,reason:'',line:1});
const files=[
  {path:'parts/rail.py',description:'',diagnostic:null,builders:[builder('rail')]},
  {path:'parts/nested/carriage.py',description:'',diagnostic:null,builders:[builder('carriage')]},
  {path:'zoo/yoke.py',description:'',diagnostic:null,builders:[builder('yoke')]},
  {path:'root.py',description:'',diagnostic:null,builders:[builder('root')]},
];

test('export tree expands only the path to the open model',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog,scrollExportList} from './export-dialog';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 const scrolled=[];
 dom.window.HTMLElement.prototype.scrollIntoView=function(){scrolled.push(this);};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 const calls=[];
 globalThis.__exportInvoke=async(...args)=>{calls.push(args);if(args[0]==='project_source_index')return {files};return {};};
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog,scrollExportList}=await import(pathToFileURL(file));
 const root=createRoot(document.getElementById('root'));
 const names=()=>[...document.querySelectorAll('.export-tree .quick-model-copy strong')].map(node=>node.textContent);
 const folders=()=>Object.fromEntries([...document.querySelectorAll('.export-tree details')].map(node=>[node.querySelector(':scope > summary').textContent,node.open]));
 const rowThumbs=()=>calls.filter(([command,args])=>command==='connect_mesh_thumbnail'&&args.size===80).map(([,args])=>args.path);
 const previewThumbs=()=>calls.filter(([command,args])=>command==='connect_mesh_thumbnail'&&args.size===256).map(([,args])=>args.path);
 const dialog=props=>React.createElement(ExportDialog,{open:true,workspace:'ws',revision:'r1',onClose(){},onExport(){},...props});
 const openDialog=async props=>{
  await act(async()=>root.render(React.createElement(ExportDialog,{open:false,workspace:'ws',revision:'r1',onClose(){},onExport(){}})));
  const start=rowThumbs().length;
  await act(async()=>root.render(dialog(props)));
  await act(async()=>undefined);
  return start;
 };
 try{
  let start=await openDialog({currentEntry:'parts/nested/carriage.py',currentBuilder:'carriage'});
  assert.deepEqual(folders(),{parts:true,nested:true,zoo:false},'only ancestors of the open model start expanded');
  assert.deepEqual(names(),['Carriage','Rail','Root']);
  assert.deepEqual(rowThumbs().slice(start).sort(),['parts/rail.py#rail','root.py#root']);
  assert.deepEqual(previewThumbs(),['parts/nested/carriage.py#carriage'],'the focused row shares the preview request');
  assert.equal(rowThumbs().slice(start).includes('zoo/yoke.py#yoke'),false,'a collapsed folder does not render its thumbnails');
  assert.equal(scrolled.at(-1)?.querySelector('strong')?.textContent,'Carriage','the open model is scrolled into view once the list exists');
  const list=document.querySelector('.export-list');
  list.getBoundingClientRect=()=>({top:0,bottom:120,left:0,right:200,height:120,width:200});
  Object.defineProperty(list,'clientHeight',{configurable:true,value:120});
  Object.defineProperty(list,'clientTop',{configurable:true,value:0});
  const carriage=document.querySelector('[data-export-focused="true"]');
  carriage.getBoundingClientRect=()=>({top:500,bottom:544,left:0,right:200,height:44,width:200});
  assert.equal(scrollExportList(list),true);
  assert.equal(list.scrollTop,462,'a row below the pane is centered in the list');
  carriage.getBoundingClientRect=()=>({top:40,bottom:84,left:0,right:200,height:44,width:200});
  assert.equal(scrollExportList(list),true);
  assert.equal(list.scrollTop,462,'a row already inside the pane stays put');

  start=await openDialog({currentEntry:'parts/rail.py',currentBuilder:'rail'});
  assert.deepEqual(folders(),{parts:true,nested:false,zoo:false});
  assert.deepEqual(names(),['Rail','Root']);
  assert.equal(rowThumbs().slice(start).includes('parts/nested/carriage.py#carriage'),false);
  const before=rowThumbs().length;
  await act(async()=>[...document.querySelectorAll('.export-tree summary')].find(node=>node.textContent==='zoo').click());
  assert.equal(folders().zoo,true);
  assert.deepEqual(names(),['Rail','Yoke','Root']);
  assert.ok(rowThumbs().slice(before).includes('zoo/yoke.py#yoke'),'opening a folder renders that folder’s thumbnails');
  assert.equal(names().includes('Carriage'),false,'a collapsed nested folder stays unrendered');

  const scrolledBeforeEmpty=scrolled.length;
  start=await openDialog({});
  assert.equal(scrolled.length,scrolledBeforeEmpty,'nothing is scrolled when no model is open');
  assert.deepEqual(folders(),{parts:false,zoo:false},'nothing expands when no model is open');
  assert.equal([...document.querySelectorAll('.export-tree summary')].some(node=>node.textContent==='nested'),false);
  assert.deepEqual(names(),['Root']);
  assert.deepEqual([...new Set(rowThumbs().slice(start))],['root.py#root']);

  const exported=[],loaded=[];
  const parts=new Map([
    ['root.py\nroot',[{instanceId:'base',name:'Base'},{instanceId:'lid',name:''}]],
    ['parts/rail.py\nrail',[{instanceId:'rail',name:'Rail'}]],
  ]);
  let failing=true;
  const loadParts=async model=>{
    loaded.push(model.name);
    if(model.name==='Rail'&&failing){failing=false;throw new Error('Could not build Rail');}
    return parts.get(`${model.entry}\n${model.builder}`)??[];
  };
  const onExport=(models,format,picks)=>{exported.push({format,picks,names:models.map(model=>model.name).sort()});};
  const settle=()=>act(async()=>{await new Promise(resolve=>nativeTimeout(resolve,0));});
  const click=async selector=>{await act(async()=>document.querySelector(selector).click());await settle();};
  const box=label=>document.querySelector(`input[aria-label="${label}"]`);
  const state=label=>[box(label).checked,box(label).indeterminate];
  await openDialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'STEP',loadParts,onExport});
  await settle();
  assert.deepEqual(loaded,[],'listing a row does not load its parts');
  await click('[aria-label="Show parts of Root"]');
  assert.deepEqual(loaded,['Root']);
  assert.equal(document.querySelector('[aria-label="Hide parts of Root"]').getAttribute('aria-expanded'),'true');
  assert.deepEqual([...document.querySelectorAll('.export-parts input')].map(node=>node.getAttribute('aria-label')),['Include Base from Root','Include lid from Root']);
  // Clicking a part row selects and previews it without toggling its checkbox.
  const previewStart=previewThumbs().length;
  await click('.export-part-main');
  assert.ok(document.querySelector('.export-part-row.is-focused'),'clicking a part focuses its row');
  assert.equal(document.querySelector('.export-part-main').getAttribute('data-export-focused'),'true');
  assert.equal(document.querySelector('.export-row.is-focused'),null,'parent model row is no longer focused');
  assert.deepEqual(state('Include Root'),[true,false],'clicking a part label does not toggle its checkbox');
  assert.equal(document.querySelector('.export-preview > strong').textContent,'Base');
  assert.equal(document.querySelector('.export-preview > small').textContent,'Root · root.py');
  assert.equal(previewThumbs().slice(previewStart).at(-1),'root.py#root/base');
  // Clicking the parent model row switches focus and preview back to the full model.
  await click('.export-row-main');
  assert.ok(document.querySelector('.export-row.is-focused'));
  assert.equal(document.querySelector('.export-part-row.is-focused'),null);
  assert.equal(document.querySelector('.export-preview > strong').textContent,'Root');
  assert.equal(document.querySelector('.export-preview > small').textContent,'root.py');
  assert.equal(previewThumbs().slice(previewStart).at(-1),'root.py#root');
  await click('[aria-label="Include lid from Root"]');
  assert.deepEqual(state('Include Root'),[false,true],'a partial pick is indeterminate');
  assert.match(document.querySelector('.export-browser-tools span').textContent,/1 model, 1 part picked/);
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'STEP',picks:{'root.py\nroot':['base']},names:['Root']});
  await click('.export-formats [role="radio"]:last-of-type');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'3MF',picks:{'root.py\nroot':['base']},names:['Root']},'picks survive a format switch');

  await click('[aria-label="Include Root"]');
  assert.deepEqual(state('Include Root'),[true,false],'clicking a partial model selects all of it');
  await click('.primary-button');
  assert.deepEqual(exported.pop().picks,{},'a whole model is absent from the picks');
  await click('[aria-label="Include Root"]');
  assert.equal(document.querySelector('.primary-button').disabled,true);
  await click('[aria-label="Include Base from Root"]');
  assert.deepEqual(state('Include Root'),[false,true],'a part selects its model with only that part');
  await click('[aria-label="Include Base from Root"]');
  assert.deepEqual(state('Include Root'),[false,false],'removing the last part deselects the model');
  assert.equal(document.querySelector('.primary-button').disabled,true);

  await act(async()=>[...document.querySelectorAll('.export-tree summary')].find(node=>node.textContent==='parts').click());
  await click('[aria-label="Show parts of Rail"]');
  assert.match(document.querySelector('.export-parts [role="alert"]').textContent,/Could not build Rail/);
  await click('[aria-label="Hide parts of Rail"]');
  await click('[aria-label="Show parts of Rail"]');
  assert.ok(box('Include Rail from Rail'),'expanding again retries');
  assert.deepEqual(loaded,['Root','Rail','Rail']);

  let release;
  const slow=()=>new Promise(resolve=>{release=resolve;});
  await openDialog({currentEntry:'root.py',currentBuilder:'root',loadParts:slow});
  await settle();
  await click('[aria-label="Show parts of Root"]');
  assert.match(document.querySelector('.export-parts').textContent,/Loading parts/);
  await act(async()=>root.render(dialog({currentEntry:'root.py',currentBuilder:'root',loadParts:slow,revision:'r2'})));
  await settle();
  await act(async()=>release(parts.get('root.py\nroot')));
  await settle();
  assert.equal(document.querySelector('.export-parts'),null,'a load from an old revision is dropped');

  await openDialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'STEP',loadParts,onExport});
  await settle();
  await click('[aria-label="Show parts of Root"]');
  await click('[aria-label="Include lid from Root"]');
  await act(async()=>root.render(dialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'STEP',loadParts,onExport,revision:'r2'})));
  await settle();
  assert.deepEqual(state('Include Root'),[false,true]);
  await click('.primary-button');
  assert.deepEqual(exported.pop().picks,{'root.py\nroot':['base']},'a rebuild does not turn a partial export into a whole one');

  // Closing keeps the selection, partial picks included, even when another model is open by then.
  await openDialog({currentEntry:'zoo/yoke.py',currentBuilder:'yoke',initialFormat:'STEP',loadParts,onExport});
  await settle();
  assert.deepEqual(state('Include Root'),[false,true],'reopening restores a partial pick');
  assert.deepEqual([box('Include Base from Root').checked,box('Include lid from Root').checked],[true,false],'the picked parts are shown again');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'STEP',picks:{'root.py\nroot':['base']},names:['Root']});
  await openDialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'STEP',loadParts,onExport});
  await settle();
  assert.deepEqual(state('Include Root'),[false,true],'an unchanged restored selection survives another close');
  await openDialog({workspace:'other',currentEntry:'zoo/yoke.py',currentBuilder:'yoke',initialFormat:'STEP',loadParts,onExport});
  await settle();
  await click('.primary-button');
  assert.deepEqual(exported.pop().names,['Yoke'],'another project does not get the selection');
  await openDialog({currentEntry:'root.py',currentBuilder:'root',canvasParts:['lid'],loadParts,onExport});
  await settle();
  assert.deepEqual([box('Include Base from Root').checked,box('Include lid from Root').checked],[false,true],'canvas selection overrides saved picks');
  await click('.primary-button');
  assert.deepEqual(exported.pop().picks,{'root.py\nroot':['lid']});
  // An emptied selection is not kept: the next opening starts from the open model.
  await openDialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'STEP',loadParts,onExport});
  await settle();
  await click('[aria-label="Include Root"]');
  await click('[aria-label="Include Root"]');
  assert.equal(document.querySelector('.primary-button').disabled,true);

  const fresh={workspace:'completed',currentEntry:'root.py',currentBuilder:'root',loadParts};
  await openDialog({...fresh,onExport:(_models,_format,_picks,_grouping,success)=>success()});
  await click('[aria-label="Show parts of Root"]');
  await click('[aria-label="Include lid from Root"]');
  await click('.primary-button');
  await openDialog(fresh);
  assert.deepEqual(state('Include Root'),[false,false],'successful export clears picks and the whole-model default');
  assert.equal(document.querySelector('.primary-button').disabled,true);
  await openDialog({...fresh,canvasParts:['lid']});
  await settle();
  assert.ok(box('Include lid from Root').checked,'a new canvas selection still preselects parts');

  const plain=globalThis.__exportInvoke;
  const gitDiffCalls=[];
  const gitDiffHead={
    mode:'git',
    base:'HEAD',
    bases:[
      {id:'HEAD',label:'Uncommitted (HEAD)',group:'head',detail:'main'},
      {id:'refs/heads/design-v2',label:'design-v2',group:'branch'},
      {id:'abc123456789',label:'abc1234 · Taller lid',group:'commit',detail:'Taller lid'},
    ],
    models:{
      'root.py':{change:'changed',parts:[
        {instance_id:'base',name:'Base'},
        {instance_id:'lid',name:'Lid',change:'changed'},
        {instance_id:'knob',name:'Knob',change:'new'},
      ]},
      'parts/nested/carriage.py':{change:'new'},
    },
  };
  const gitDiffBranch={
    mode:'git',
    base:'refs/heads/design-v2',
    bases:gitDiffHead.bases,
    models:{
      'zoo/yoke.py':{change:'changed'},
    },
  };
  const historyDiff={
    mode:'history',
    base:'rev:open',
    bases:[
      {id:'rev:open',label:'Since opened',group:'history'},
      {id:'mtime:1h',label:'Last hour',group:'recent'},
    ],
    models:{
      'root.py':{change:'changed'},
    },
  };
  let activeDiff=gitDiffHead;
  globalThis.__exportInvoke=async(...args)=>{
    if(args[0]==='export_diff'){
      gitDiffCalls.push(args[1]);
      if(args[1]?.base==='refs/heads/design-v2')return gitDiffBranch;
      return activeDiff;
    }
    return plain(...args);
  };
  const checked=[];
  const loadCompared=async model=>{checked.push(model.name);return parts.get(`${model.entry}\n${model.builder}`)??[];};
  const filter=label=>[...document.querySelectorAll('.export-filter button')].find(node=>node.textContent.startsWith(label));
  const press=async label=>{await act(async()=>filter(label).click());await settle();await settle();};
  const partBoxes=()=>[...document.querySelectorAll('.export-parts input')].map(node=>node.getAttribute('aria-label'));
  await openDialog({currentEntry:'zoo/yoke.py',currentBuilder:'yoke',initialFormat:'STL',loadParts:loadCompared,onExport});
  await settle();
  const baseSelect=document.querySelector('select[aria-label="Compare changes against"]');
  assert.ok(baseSelect,'shows baseline selector dropdown');
  assert.equal(baseSelect.value,'HEAD');
  assert.deepEqual([...baseSelect.querySelectorAll('option')].map(opt=>opt.textContent),['Uncommitted (HEAD)','design-v2','abc1234 · Taller lid']);
  assert.equal(filter('Changed').textContent,'Changed (1)');
  assert.equal(filter('New').textContent,'New (2)');
  await press('Changed');
  assert.deepEqual(checked,[],'precomputed diff parts do not call loadParts');
  assert.deepEqual(names(),['Root']);
  assert.deepEqual(partBoxes(),['Include Lid from Root'],'partially changed model auto-expands to matching parts');
  assert.equal(document.querySelector('.primary-button').disabled,true,'the open model is hidden, so it is not exported');
  await click('.export-browser-tools button');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'STL',picks:{'root.py\nroot':['lid']},names:['Root']});
  await press('New');
  assert.deepEqual(names(),['Carriage','Root'],'folders of matching models are open');
  assert.deepEqual(partBoxes(),['Include Lid from Root','Include Knob from Root']);
  await click('.export-browser-tools button');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'STL',picks:{'root.py\nroot':['lid','knob']},names:['Carriage','Root']});
  await press('Changed');
  assert.deepEqual(partBoxes(),['Include Knob from Root'],'an added part of a changed model is new');
  await press('New');
  assert.deepEqual(partBoxes(),['Include Base from Root','Include Lid from Root','Include Knob from Root']);

  // Switching the baseline ref fetches export_diff with `{ workspace, base }` and updates counts/list.
  const domSetter=Object.getOwnPropertyDescriptor(window.HTMLSelectElement.prototype,'value').set;
  await act(async()=>{
    domSetter.call(baseSelect,'refs/heads/design-v2');
    baseSelect.dispatchEvent(new Event('change',{bubbles:true}));
  });
  await settle();
  assert.deepEqual(gitDiffCalls.at(-1),{workspace:'ws',base:'refs/heads/design-v2'});
  assert.equal(baseSelect.value,'refs/heads/design-v2');
  assert.equal(filter('Changed').textContent,'Changed (1)');
  assert.equal(filter('New').textContent,'New (0)');
  await press('Changed');
  assert.deepEqual(names(),['Yoke']);

  // Non-Git history mode: a changed model without per-part tags keeps all its parts selectable when expanded.
  activeDiff=historyDiff;
  await openDialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'STL',loadParts:loadCompared,onExport});
  await settle();
  const histSelect=document.querySelector('select[aria-label="Compare changes against"]');
  assert.deepEqual([...histSelect.querySelectorAll('option')].map(opt=>opt.textContent),['Since opened','Last hour']);
  await press('Changed');
  assert.deepEqual(names(),['Root']);
  await click('[aria-label="Show parts of Root"]');
  assert.deepEqual(partBoxes(),['Include Base from Root','Include lid from Root']);
  assert.deepEqual(checked,['Root']);
  globalThis.__exportInvoke=plain;
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});

test('export dialog shows progress and keeps Cancel available while busy',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export-busy.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLElement.prototype.scrollIntoView=function(){};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 globalThis.__exportInvoke=async(...args)=>{if(args[0]==='project_source_index')return {files};return {};};
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog}=await import(pathToFileURL(file));
 const root=createRoot(document.getElementById('root'));
 const cancelled=[];
 try{
  await act(async()=>root.render(React.createElement(ExportDialog,{open:true,workspace:'ws',revision:'r1',currentEntry:'root.py',currentBuilder:'root',busy:true,status:'Preparing Root…',progress:{done:1,total:3},onClose(){},onCancelExport:()=>cancelled.push(true),onExport(){}})));
  await act(async()=>undefined);
  const progress=document.querySelector('.export-progress');
  assert.ok(progress,'busy export shows a progress region');
  assert.match(progress.textContent,/Preparing Root/);
  assert.equal(document.querySelector('.export-progress-track > span.is-indeterminate'),null,'known totals use a determinate bar');
  assert.equal(document.querySelector('.export-progress-track > span').style.width,'33%');
  const cancel=[...document.querySelectorAll('.export-actions button')].find(button=>button.textContent==='Cancel');
  assert.ok(cancel);
  assert.equal(cancel.disabled,false,'Cancel stays available while exporting');
  await act(async()=>cancel.click());
  assert.deepEqual(cancelled,[true]);
  await act(async()=>root.render(React.createElement(ExportDialog,{open:true,workspace:'ws',revision:'r1',busy:true,cancelling:true,status:'Cancelling…',onClose(){},onCancelExport:()=>cancelled.push(true),onExport(){}})));
  assert.match(document.querySelector('.export-progress').textContent,/Cancelling/);
  assert.equal([...document.querySelectorAll('.export-actions button')].find(button=>/Cancelling/.test(button.textContent)).disabled,true);
  const longFailure='Rebuilding the committed inputs produced different geometry or publication metadata. The committed model is unchanged; create a new build revision to accept the new result';
  await act(async()=>root.render(React.createElement(ExportDialog,{open:true,workspace:'ws',revision:'r1',currentEntry:'root.py',currentBuilder:'root',failure:longFailure,onClose(){},onExport(){}})));
  const banner=document.querySelector('.export-failure-banner.export-failure[role="alert"]');
  assert.ok(banner,'export failure renders in a full-width banner');
  assert.equal(banner.querySelector('span').textContent,longFailure,'full error message is rendered');
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});

test('export preview shows cached 80px part thumbnail immediately while 256px loads',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export-preview-fallback.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLElement.prototype.scrollIntoView=function(){};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 const thumbChannels=[];
 globalThis.__exportInvoke=async(command,args)=>{
  if(command==='project_source_index')return {files:[{path:'root.py',description:'',diagnostic:null,builders:[builder('root')]}]};
  if(command==='export_diff')return {mode:'git',base:'HEAD',bases:[{id:'HEAD',label:'Uncommitted (HEAD)',group:'head'}],models:{'root.py':{change:'changed',parts:[{instance_id:'lid',name:'Lid',change:'changed'},{instance_id:'base',name:'Base'}]}}};
  if(command==='connect_mesh_thumbnail')thumbChannels.push(args);
  return {};
 };
 const fakePixels=size=>Buffer.alloc(size*size*2,128).toString('base64');
 const settle=()=>act(async()=>{await new Promise(resolve=>nativeTimeout(resolve,0));});
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog}=await import(pathToFileURL(file));
 const root=createRoot(document.getElementById('root'));
 try{
  await act(async()=>root.render(React.createElement(ExportDialog,{open:true,workspace:'ws',revision:'r1',currentEntry:'root.py',currentBuilder:'root',onClose(){},onExport(){}})));
  await settle();
  const initial=thumbChannels.find(args=>args.path==='root.py#root'&&args.size===256);
  assert.ok(initial);
  await act(async()=>initial.channel.onmessage({partial:true,size:80,pixels:fakePixels(80)}));
  assert.equal(document.querySelector('.export-preview-stage canvas')?.width,80);
  assert.equal(document.querySelector('.export-tree .mention-thumb canvas')?.width,80);
  await act(async()=>initial.channel.onmessage({size:256,pixels:fakePixels(256)}));
  assert.equal(document.querySelector('.export-preview-stage canvas')?.width,256);
  await act(async()=>[...document.querySelectorAll('.export-filter button')].find(node=>node.textContent.startsWith('Changed')).click());
  await settle();
  const lidRowThumb=thumbChannels.find(args=>args.path==='root.py#root/lid'&&args.size===80);
  assert.ok(lidRowThumb,'expanded part row requests 80px thumbnail');
  await act(async()=>lidRowThumb.channel.onmessage({size:80,pixels:fakePixels(80)}));
  await settle();
  await act(async()=>document.querySelector('.export-part-main').click());
  await settle();
  const previewCanvas=()=>document.querySelector('.export-preview-stage canvas');
  assert.ok(previewCanvas(),'preview immediately renders a canvas instead of a spinner');
  assert.equal(previewCanvas().getAttribute('width'),'80','starts with the cached 80px thumbnail');
  assert.equal(document.querySelector('.export-preview-stage .model-opening-spinner'),null);
  const lidBigThumb=thumbChannels.find(args=>args.path==='root.py#root/lid'&&args.size===256);
  assert.ok(lidBigThumb,'still requests the 256px thumbnail');
  await act(async()=>lidBigThumb.channel.onmessage({size:256,pixels:fakePixels(256)}));
  await settle();
  assert.equal(previewCanvas().getAttribute('width'),'256','upgrades to 256px once loaded');
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});

test('export dialog shows cached models immediately without waiting for export_diff',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';export {loadSourceIndex} from './source-catalog';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export-cached-index.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLElement.prototype.scrollIntoView=function(){};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 let resolveDiff;
 globalThis.__exportInvoke=async command=>{
  if(command==='project_source_index')return {files:[{path:'root.py',description:'',diagnostic:null,builders:[builder('root')]}]};
  if(command==='export_diff')return new Promise(resolve=>{resolveDiff=resolve;});
  return {};
 };
 const settle=()=>act(async()=>{await new Promise(resolve=>nativeTimeout(resolve,0));});
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog,loadSourceIndex}=await import(pathToFileURL(file));
 const root=createRoot(document.getElementById('root'));
 try{
  // Warm the shared source index cache as Explorer does when a project is open.
  await loadSourceIndex(undefined,'ws','r1');
  await act(async()=>root.render(React.createElement(ExportDialog,{open:true,workspace:'ws',revision:'r1',currentEntry:'root.py',currentBuilder:'root',onClose(){},onExport(){}})));
  assert.doesNotMatch(document.body.textContent,/Indexing project models/,'cached index skips the indexing state');
  assert.deepEqual([...document.querySelectorAll('.export-tree .quick-model-copy strong')].map(node=>node.textContent),['Root']);
  assert.equal(document.querySelector('.export-filter'),null,'filter bar waits for export_diff');
  assert.ok(resolveDiff,'export_diff started independently');
  await act(async()=>resolveDiff({mode:'git',base:'HEAD',bases:[{id:'HEAD',label:'Uncommitted (HEAD)',group:'head'}],models:{'root.py':{change:'changed'}}}));
  await settle();
  assert.ok(document.querySelector('.export-filter'),'filter bar appears once export_diff resolves');
  assert.equal(document.querySelector('.export-change').textContent,'Changed');
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});

test('export dialog applies assistant seed, expands folders, loads parts and re-seeds while open',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export-seed.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLElement.prototype.scrollIntoView=function(){};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 globalThis.__exportInvoke=async command=>{
  if(command==='project_source_index')return {files};
  if(command==='export_diff')return {mode:'none',base:null,bases:[],models:{}};
  return {};
 };
 const loaded=[],exported=[];
 const loadParts=async model=>{
  loaded.push(model.entry);
  if(model.entry==='parts/nested/carriage.py')return [{instanceId:'body',name:'Body'},{instanceId:'clip',name:'Clip'},{instanceId:'bolt',name:'Bolt'}];
  return [];
 };
 const onExport=(models,format,picks)=>{exported.push({format,picks,entries:models.map(m=>m.entry).sort()});};
 const settle=()=>act(async()=>{await new Promise(resolve=>nativeTimeout(resolve,0));});
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog}=await import(pathToFileURL(file));
 const root=createRoot(document.getElementById('root'));
 const folders=()=>Object.fromEntries([...document.querySelectorAll('.export-tree details')].map(node=>[node.querySelector(':scope > summary').textContent,node.open]));
 try{
  await act(async()=>root.render(React.createElement(ExportDialog,{
   open:true,workspace:'ws',revision:'r1',currentEntry:'root.py',currentBuilder:'root',
   seed:{token:1,format:'3MF',items:[
    {entry:'parts/nested/carriage.py',builder:'carriage',parts:['body','clip']},
    {entry:'zoo/yoke.py',builder:'yoke'},
   ]},
   loadParts,onClose(){},onExport,
  })));
  await settle();
  await settle();
  assert.deepEqual(folders(),{parts:true,nested:true,zoo:true},'expands folders for every seeded item');
  assert.deepEqual(loaded,['parts/nested/carriage.py'],'auto-loads parts for partial seeded item');
  assert.equal(document.querySelector('input[aria-label="Include Carriage"]').indeterminate,true);
  assert.equal(document.querySelector('input[aria-label="Include Body from Carriage"]').checked,true);
  assert.equal(document.querySelector('input[aria-label="Include Clip from Carriage"]').checked,true);
  assert.equal(document.querySelector('input[aria-label="Include Bolt from Carriage"]').checked,false);
  assert.equal(document.querySelector('input[aria-label="Include Yoke"]').checked,true);
  assert.equal(document.querySelector('.export-preview > strong').textContent,'Body');
  await act(async()=>document.querySelector('.primary-button').click());
  assert.deepEqual(exported.pop(),{format:'3MF',picks:{'parts/nested/carriage.py\ncarriage':['body','clip']},entries:['parts/nested/carriage.py','zoo/yoke.py']});

  // Search query is cleared and selection/format updates immediately when re-seeded while open.
  const search=document.querySelector('input[type="search"]');
  await act(async()=>{Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(search,'no-match');search.dispatchEvent(new dom.window.Event('input',{bubbles:true}));});
  await act(async()=>root.render(React.createElement(ExportDialog,{
   open:true,workspace:'ws',revision:'r1',currentEntry:'root.py',currentBuilder:'root',
   seed:{token:2,format:'STL',items:[{entry:'root.py',builder:'root'}]},
   loadParts,onClose(){},onExport,
  })));
  await settle();
  assert.equal(document.querySelector('input[type="search"]').value,'');
  assert.equal(document.querySelector('input[aria-label="Include Root"]').checked,true);
  assert.match(document.querySelector('.export-browser-tools span').textContent,/1 model$/);
  await act(async()=>document.querySelector('.primary-button').click());
  assert.deepEqual(exported.pop(),{format:'STL',picks:{},entries:['root.py']});
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});

test('export dialog toggles separate vs combined grouping for STL and 3MF',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export-grouping.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLElement.prototype.scrollIntoView=function(){};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 globalThis.__exportInvoke=async command=>{
  if(command==='project_source_index')return {files};
  if(command==='export_diff')return {mode:'none',base:null,bases:[],models:{}};
  return {};
 };
 const exported=[];
 const onExport=(models,format,picks,grouping)=>{exported.push({format,grouping,names:models.map(m=>m.name).sort()});};
 const settle=()=>act(async()=>{await new Promise(resolve=>nativeTimeout(resolve,0));});
 const click=async selector=>{await act(async()=>document.querySelector(selector).click());await settle();};
 const formatButton=label=>[...document.querySelectorAll('.export-formats [role="radio"]')].find(node=>node.textContent===label);
 const groupingButton=label=>[...document.querySelectorAll('.export-grouping [role="radio"]')].find(node=>node.textContent===label);
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog}=await import(pathToFileURL(file));
 const root=createRoot(document.getElementById('root'));
 try{
  await act(async()=>root.render(React.createElement(ExportDialog,{
   open:true,workspace:'ws',revision:'r1',currentEntry:'parts/rail.py',currentBuilder:'rail',initialFormat:'STEP',onClose(){},onExport,
  })));
  await settle();
  assert.equal(document.querySelector('.export-grouping'),null,'STEP does not show grouping toggle');

  await click('input[aria-label="Include Root"]');
  await act(async()=>formatButton('STL').click());
  await settle();
  assert.ok(document.querySelector('.export-grouping'),'STL shows grouping toggle');
  assert.equal(groupingButton('Separate files').getAttribute('aria-checked'),'true','STL defaults to separate files');
  assert.equal(document.querySelector('.primary-button').textContent,'Export 2');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'STL',grouping:'separate',names:['Rail','Root']});

  await act(async()=>groupingButton('Combined file').click());
  await settle();
  assert.equal(groupingButton('Combined file').getAttribute('aria-checked'),'true');
  assert.equal(document.querySelector('.primary-button').textContent,'Export');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'STL',grouping:'combined',names:['Rail','Root']});

  await act(async()=>formatButton('3MF').click());
  await settle();
  assert.equal(groupingButton('Combined object').getAttribute('aria-checked'),'true','grouping choice persists across STL/3MF toggle');
  assert.equal(document.querySelector('.primary-button').textContent,'Export');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'3MF',grouping:'combined',names:['Rail','Root']});

  // Closing and reopening resets grouping back to separate and keeps the selected models.
  await act(async()=>root.render(React.createElement(ExportDialog,{
   open:false,workspace:'ws',revision:'r1',currentEntry:'parts/rail.py',currentBuilder:'rail',initialFormat:'3MF',onClose(){},onExport,
  })));
  await settle();
  await act(async()=>root.render(React.createElement(ExportDialog,{
   open:true,workspace:'ws',revision:'r1',currentEntry:'parts/rail.py',currentBuilder:'rail',initialFormat:'3MF',onClose(){},onExport,
  })));
  await settle();
  assert.equal(groupingButton('Separate objects').getAttribute('aria-checked'),'true','reopening resets grouping to separate');
  assert.equal(document.querySelector('.primary-button').textContent,'Export');
  await click('.primary-button');
  assert.deepEqual(exported.pop(),{format:'3MF',grouping:'separate',names:['Rail','Root']});
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});

test('export search matches models when only a part matches',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export-part-search.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLElement.prototype.scrollIntoView=function(){};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 const searchFiles=[
  {
   path:'enclosure.cadpad',description:'Native CAD model',diagnostic:null,
   builders:[{id:'$native',label:'Enclosure',kind:'model_file',available:true,reason:'',line:1}],
   native:{
    name:'Enclosure',
    part_list:[{id:'base',name:'Base'},{id:'gasket',name:'Silicone Gasket'}],
    occurrences:[{id:'occ_1',name:'Top Cover',part:'base'},{id:'occ_2',name:'Silicone Gasket',part:'gasket'}],
   },
  },
  {
   path:'gearbox.py',description:'',diagnostic:null,
   builders:[builder('gearbox')],
  },
  {
   path:'gasket_jig.py',description:'',diagnostic:null,
   builders:[builder('gasket_jig')],
  },
 ];
 globalThis.__exportInvoke=async command=>{
  if(command==='project_source_index')return {files:searchFiles};
  if(command==='export_diff')return {
   mode:'git',
   base:'HEAD',
   bases:[{id:'HEAD',label:'Uncommitted (HEAD)',group:'head'}],
   models:{
    'gearbox.py':{
     change:'changed',
     parts:[
      {instance_id:'housing',name:'Housing'},
      {instance_id:'pinion',name:'Pinion Gear',change:'changed'},
      {instance_id:'spacer',name:'Brass Spacer',change:'new'},
     ],
    },
   },
  };
  return {};
 };
 const loaded=[],exported=[];
 const loadParts=async model=>{
  loaded.push(model.entry);
  if(model.entry==='enclosure.cadpad')return [{instanceId:'top_cover',name:'Top Cover'},{instanceId:'silicone_gasket',name:'Silicone Gasket'}];
  return [];
 };
 const onExport=(models,format,picks)=>{exported.push({format,picks,entries:models.map(m=>m.entry).sort()});};
 const settle=()=>act(async()=>{await new Promise(resolve=>nativeTimeout(resolve,0));});
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog}=await import(pathToFileURL(file));
 const root=createRoot(document.getElementById('root'));
 const names=()=>[...document.querySelectorAll('.export-tree .quick-model-copy strong')].map(node=>node.textContent);
 const partBoxes=()=>[...document.querySelectorAll('.export-parts input')].map(node=>node.getAttribute('aria-label'));
 const setSearch=async value=>{
  const input=document.querySelector('input[type="search"]');
  await act(async()=>{
   Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(input,value);
   input.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
  });
  await settle();
 };
 try{
  await act(async()=>root.render(React.createElement(ExportDialog,{
   open:true,workspace:'ws',revision:'r1',currentEntry:'gearbox.py',currentBuilder:'gearbox',loadParts,onClose(){},onExport,
  })));
  await settle();

  // 1. Precomputed diff parts match search and auto-expand to only the matching part.
  await setSearch('pinion');
  assert.deepEqual(names(),['Gearbox'],'matches a model whose diff part matches');
  assert.deepEqual(partBoxes(),['Include Pinion Gear from Gearbox'],'auto-expands to the matching part');

  // 2. Indexed native parts match search without eagerly calling loadParts, and rank after direct model matches.
  await setSearch('gasket');
  assert.deepEqual(names(),['Gasket jig','Enclosure'],'direct model match ranks ahead of part-only match');
  assert.deepEqual(loaded,[],'searching indexed native parts does not eagerly call loadParts');
  assert.equal(document.querySelector('.library-part-match')?.textContent,'Silicone Gasket','shows matching part badge before expanding');

  // Expanding loads parts and filters the expanded list to the matching part, allowing partial export.
  await act(async()=>document.querySelector('[aria-label="Show parts of Enclosure"]').click());
  await settle();
  assert.deepEqual(loaded,['enclosure.cadpad']);
  assert.deepEqual(partBoxes(),['Include Silicone Gasket from Enclosure']);
  await act(async()=>document.querySelector('[aria-label="Include Silicone Gasket from Enclosure"]').click());
  await settle();
  await act(async()=>document.querySelector('.primary-button').click());
  await settle();
  assert.deepEqual(exported.pop(),{format:'STEP',picks:{'enclosure.cadpad\n$native':['silicone_gasket']},entries:['enclosure.cadpad','gearbox.py']});

  // 3. Combined model + part query matches the right model and part.
  await setSearch('enclosure cover');
  assert.deepEqual(names(),['Enclosure']);
  assert.deepEqual(partBoxes(),['Include Top Cover from Enclosure']);

  // 4. Active change filter hides parts that do not match the filter from search too.
  await setSearch('');
  await act(async()=>[...document.querySelectorAll('.export-filter button')].find(node=>node.textContent.startsWith('Changed')).click());
  await settle();
  await setSearch('spacer');
  assert.deepEqual(names(),[],'new-only part does not match under Changed filter');
  await setSearch('pinion');
  assert.deepEqual(names(),['Gearbox'],'changed part still matches under Changed filter');
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});
