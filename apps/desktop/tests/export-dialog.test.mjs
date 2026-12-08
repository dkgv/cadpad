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
 const result=await build({stdin:{contents:"export {ExportDialog} from './export-dialog';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__exportInvoke(...args);export class Channel{id=++globalThis.__exportChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'export.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLElement.prototype.scrollIntoView=()=>{};
 globalThis.IntersectionObserver=class{constructor(callback){this.callback=callback;}observe(target){this.callback([{target,isIntersecting:true}]);}unobserve(){}disconnect(){}takeRecords(){return [];}};
 const nativeTimeout=globalThis.setTimeout.bind(globalThis);
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__exportChannels=0;
 const calls=[];
 globalThis.__exportInvoke=async(...args)=>{calls.push(args);if(args[0]==='project_source_index')return {files};return {};};
 const {createRoot}=await import('react-dom/client');
 const {ExportDialog}=await import(pathToFileURL(file));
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

  start=await openDialog({});
  assert.deepEqual(folders(),{parts:false,zoo:false},'nothing expands when no model is open');
  assert.equal([...document.querySelectorAll('.export-tree summary')].some(node=>node.textContent==='nested'),false);
  assert.deepEqual(names(),['Root']);
  assert.deepEqual([...new Set(rowThumbs().slice(start))],['root.py#root']);
 }finally{
  await act(async()=>root.unmount());
  await rm(directory,{recursive:true,force:true});
 }
});
