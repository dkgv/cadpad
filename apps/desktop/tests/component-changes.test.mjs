// Component change wording: pure logic, no browser or kernel.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdir,mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {pathToFileURL} from 'node:url';

await mkdir(path.join(process.cwd(),'target'),{recursive:true});
const directory=await mkdtemp(path.join(process.cwd(),'target/component-changes-'));
const result=await build({
  stdin:{contents:"export * from './component-changes';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'ts'},
  bundle:true,format:'esm',platform:'node',write:false,
});
const file=path.join(directory,'component-changes.mjs');
await writeFile(file,result.outputFiles[0].text);
const changes=await import(pathToFileURL(file));
test.after(()=>rm(directory,{recursive:true,force:true}));

const user=path=>({role:'user',component_changes:[{workspace:path,path,before:'a',after:'b'}]});
const reply={role:'assistant'};

test('a reply shows its own turn and dialogs name every later file once',()=>{
  const messages=[user('b.cadpad'),reply,user('a.cadpad'),reply,user('b.cadpad'),reply,{role:'user'},reply];
  assert.deepEqual(changes.replyComponentChanges(messages,3).map(item=>item.path),['a.cadpad']);
  assert.deepEqual(changes.replyComponentChanges(messages,7),[]);
  assert.deepEqual(changes.componentPathsFrom(messages,0),['a.cadpad','b.cadpad']);
  assert.deepEqual(changes.componentPathsFrom(messages,6),[]);
  assert.equal(changes.componentNote('reverts',[]),'');
  assert.equal(changes.componentNote('restores',['a.cadpad']),' This also restores a.cadpad.');
});

test('other users and broken pins are worded apart and the bound is counted',()=>{
  const file=(path,pin_breaks)=>({path,direct:true,pinned:pin_breaks,pin_breaks});
  const change=used_by=>({workspace:'w',path:'pin.cadpad',before:'a',after:'b',used_by});
  assert.deepEqual(changes.usedByText(change(undefined)),{also:null,breaks:null});
  const both=changes.usedByText(change({files:[file('a.cadpad',false),file('b.cadpad',true)],total:5}));
  assert.equal(both.also,'Also used by a.cadpad, 3 more');
  assert.equal(both.breaks,'Pinned link no longer matches: b.cadpad. Relink to build again.');
  assert.equal(changes.usedByText(change({files:[file('b.cadpad',true)],total:1})).also,null);
});
