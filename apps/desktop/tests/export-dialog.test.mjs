import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {pathToFileURL} from 'node:url';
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
 const result=await build({stdin:{contents:"export {ExportDialog,scrollExportList} from './export-dialog';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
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
  assert.deepEqual([...new Set(rowThumbs().slice(start))].sort(),['parts/nested/carriage.py#carriage','parts/rail.py#rail','root.py#root']);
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

  const exported=[];
  const parts=new Map([
    ['root.py\nroot',[{instanceId:'base',name:'Base'},{instanceId:'lid',name:'Lid'}]],
    ['parts/rail.py\nrail',[{instanceId:'rail',name:'Rail'}]],
  ]);
  await openDialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'3MF',loadParts:model=>Promise.resolve(parts.get(`${model.entry}\n${model.builder}`)??[]),onExport:(models,format,plates)=>{exported.push({count:models.length,format,plates,names:models.map(model=>model.name)});}});
  await act(async()=>{await Promise.resolve();});
  assert.equal(document.querySelector('.export-formats [aria-checked="true"]').textContent,'3MF');
  assert.deepEqual([...document.querySelectorAll('.export-plate input')].map(node=>node.getAttribute('aria-label')),['Include Base on the plate','Include Lid on the plate']);
  await act(async()=>document.querySelector('.export-plate input[aria-label="Include Lid on the plate"]').click());
  await act(async()=>document.querySelector('.primary-button').click());
  assert.equal(exported.length,1);
  assert.equal(exported[0].format,'3MF');
  assert.equal(exported[0].count,1);
  assert.deepEqual(exported[0].plates['root.py\nroot'],['base']);

  exported.length=0;
  await openDialog({currentEntry:'root.py',currentBuilder:'root',initialFormat:'3MF',loadParts:model=>Promise.resolve(parts.get(`${model.entry}\n${model.builder}`)??[]),onExport:(models,format,plates)=>{exported.push({count:models.length,format,plates,names:models.map(model=>model.name)});}});
  await act(async()=>{await Promise.resolve();});
  await act(async()=>[...document.querySelectorAll('.export-tree summary')].find(node=>node.textContent==='parts').click());
  await act(async()=>document.querySelector('[aria-label="Include Rail"]').click());
  await act(async()=>{await Promise.resolve();await Promise.resolve();});
  assert.match(document.querySelector('.export-plate-tools span').textContent,/3 of 3 on the plate/);
  assert.deepEqual([...document.querySelectorAll('.export-plate input')].map(node=>node.getAttribute('aria-label')),[
    'Include Rail · Rail on the plate',
    'Include Root · Base on the plate',
    'Include Root · Lid on the plate',
  ]);
  assert.equal(document.querySelector('.primary-button').textContent.replace(/\s+/g,' ').trim(),'Export');
  await act(async()=>document.querySelector('.primary-button').click());
  assert.equal(exported.length,1);
  assert.equal(exported[0].format,'3MF');
  assert.equal(exported[0].count,2);
  assert.deepEqual(exported[0].names.sort(),['Rail','Root']);
  assert.deepEqual(exported[0].plates['root.py\nroot'],['base','lid']);
  assert.deepEqual(exported[0].plates['parts/rail.py\nrail'],['rail']);
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});

test('export dialog shows progress and keeps Cancel available while busy',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/export-ui-'));
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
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
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});
