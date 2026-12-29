// CPU DOM test for the header menu on Windows and Linux; no browser or native app.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const item=(id,text,more)=>({id,text,enabled:true,...more});
const MENUS=[
 item('','&File',{items:[item('save','&Save'),item('','',{enabled:false}),item('','&Export',{items:[item('export-stl','S&TL…')]}),item('undo','&Undo',{enabled:false})]}),
 item('','&View',{items:[item('grid','Show &Grid',{checked:true}),item('workspace:1','R&D',{checked:false})]}),
];

test('the header menu opens by mouse and keyboard, and gives focus back before a command runs',async()=>{
 await mkdir(path.join(process.cwd(),'target'),{recursive:true});
 const directory=await mkdtemp(path.join(process.cwd(),'target/menu-unit-'));
 const dom=new JSDOM('<input id="field"><div id="root"></div>',{url:'http://localhost',pretendToBeVisual:true});
 const {window}=dom,{document}=window;
 const saved={};
 const chosen=[];
 window.__TAURI_INTERNALS__={invoke:async(command,args)=>{
  if(command==='header_menu')return MENUS;
  if(command==='choose_menu_item')chosen.push([args.id,document.activeElement?.id]);
 }};
 for(const [key,value] of Object.entries({window,document,navigator:{platform:'Win32',userAgent:'test'},HTMLElement:window.HTMLElement,Node:window.Node,IS_REACT_ACT_ENVIRONMENT:true})){
  saved[key]=Object.getOwnPropertyDescriptor(globalThis,key);
  Object.defineProperty(globalThis,key,{value,configurable:true,writable:true});
 }
 let root;
 try{
  const bundle=await build({entryPoints:[fileURLToPath(new URL('../src/menu-bar.tsx',import.meta.url))],bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom']});
  const file=path.join(directory,'module.mjs');await writeFile(file,bundle.outputFiles[0].text);
  const {MenuBar,parseLabel}=await import(pathToFileURL(file));
  const {createRoot}=await import('react-dom/client');
  root=createRoot(document.getElementById('root'));
  await act(async()=>root.render(React.createElement(MenuBar,{onError:error=>{throw error;}})));
  const press=(key,more={})=>act(async()=>{document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown',{key,bubbles:true,cancelable:true,...more}));});
  const focused=()=>document.activeElement.querySelector('span')?.textContent;
  const field=document.getElementById('field');

  field.focus();
  await press('f',{altKey:true,code:'KeyF'});
  assert.equal(focused(),'Save');
  await press('ArrowDown');assert.equal(focused(),'Export');
  await press('ArrowRight');assert.equal(focused(),'STL…');
  await press('ArrowLeft');assert.equal(focused(),'Export');
  await press('ArrowRight');await press('t');
  assert.deepEqual(chosen,[['export-stl','field']]);
  assert.equal(document.querySelector('[role=menu]'),null);

  await press('f',{altKey:true,code:'KeyF'});
  await press('u');
  assert.equal(chosen.length,1,'a disabled item does nothing');
  await press('ArrowRight');
  assert.equal(focused(),'Show Grid');
  assert.equal(document.activeElement.getAttribute('aria-checked'),'true');
  await press('Escape');await press('Escape');
  assert.equal(document.activeElement,field);

  const view=[...document.querySelectorAll('[role=menubar]>div>button')][1];
  await act(async()=>{view.dispatchEvent(new window.MouseEvent('pointerdown',{button:0,bubbles:true,cancelable:true}));});
  await act(async()=>{document.querySelector('[role=menu] button').click();});
  assert.deepEqual(chosen[1],['grid','field']);

  assert.deepEqual(parseLabel(MENUS[1].items[1]),{before:'R&D',key:'',after:''},'project names keep their &');
 }finally{
  await act(async()=>root?.unmount());
  for(const [key,descriptor] of Object.entries(saved))if(descriptor)Object.defineProperty(globalThis,key,descriptor);else delete globalThis[key];
  dom.window.close();
  await rm(directory,{recursive:true,force:true});
 }
});
