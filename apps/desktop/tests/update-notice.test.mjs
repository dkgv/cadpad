import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

test('an update is offered, downloaded, and installed only when the user restarts',async()=>{
 await mkdir(path.join(process.cwd(),'target'),{recursive:true});
 const directory=await mkdtemp(path.join(process.cwd(),'target/update-ui-'));
 const fixture={name:'native',setup(builder){
  builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));
  builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__updateInvoke(...args);export class Channel{onmessage=()=>{};}',loader:'js'}));
 }};
 const result=await build({stdin:{contents:"export {UpdateNotice} from './update-notice';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[fixture]});
 const file=path.join(directory,'update.mjs');
 await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLDialogElement.prototype.showModal=function(){this.open=true;};
 dom.window.HTMLDialogElement.prototype.close=function(){this.open=false;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 // The component's own timers: the first check and the daily one.
 const timers=[],nativeTimeout=globalThis.setTimeout,nativeInterval=globalThis.setInterval;
 globalThis.setTimeout=(fn,ms,...args)=>ms===10_000?(timers.push(fn),0):nativeTimeout(fn,ms,...args);
 globalThis.setInterval=()=>0;
 let answers={},calls=[];
 globalThis.__updateInvoke=async(command,args)=>{
  calls.push(command);
  const answer=answers[command];
  if(answer instanceof Error)throw answer;
  return typeof answer==='function'?answer(args):answer;
 };
 const {createRoot}=await import('react-dom/client');
 const {UpdateNotice}=await import(pathToFileURL(file));
 let root=createRoot(document.getElementById('root')),asked=0;
 const render=()=>act(async()=>root.render(React.createElement(UpdateNotice,{asked})));
 const ask=()=>{asked++;return render();};
 const firstCheck=()=>act(async()=>timers[0]());
 const text=()=>document.querySelector('.update-notice>p')?.textContent;
 const press=label=>act(async()=>{const button=[...document.querySelectorAll('button')].find(node=>node.textContent===label);assert.ok(button,`no ${label} button`);button.click();});
 try{
  await render();
  answers={check_for_update:new Error('offline')};
  await firstCheck();
  assert.equal(document.querySelector('.update-notice'),null,'a failed check in the background stays quiet');
  await ask();
  assert.match(text(),/Could not check for updates\. offline/);
  answers={check_for_update:null};
  await ask();
  assert.match(document.querySelector('.app-toast').textContent,/up to date/);

  answers={check_for_update:{version:'0.3.0',installs:true}};
  await ask();
  assert.equal(text(),'Cadpad 0.3.0 is available');
  await press('Later');
  assert.equal(document.querySelector('.update-notice'),null);

  let finish;
  answers.download_update=({progress})=>{progress.onmessage(40);return new Promise(resolve=>{finish=resolve;});};
  answers.update_would_interrupt=true;
  await ask();
  await press('Update');
  assert.equal(text(),'Downloading Cadpad 0.3.0… 40%');
  await act(async()=>finish());
  assert.equal(text(),'Cadpad 0.3.0 is ready to install');
  assert.ok(!calls.includes('install_update'),'nothing is installed without asking');
  await press('Restart to update');
  await press('Not yet');
  assert.ok(!calls.includes('install_update'),'running work is not interrupted without asking');
  await press('Restart to update');
  await press('Restart anyway');
  assert.equal(calls.filter(command=>command==='install_update').length,1);

  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));asked=0;calls=[];
  answers={check_for_update:{version:'0.3.0',installs:false}};
  await ask();
  await press('Download');
  assert.deepEqual(calls,['check_for_update','open_update_page'],'on Linux the package manager installs it');
 }finally{
  await act(async()=>root.unmount());
  globalThis.setTimeout=nativeTimeout;globalThis.setInterval=nativeInterval;
  await rm(directory,{recursive:true,force:true});
 }
});
