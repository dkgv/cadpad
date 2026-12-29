// Managed generator files in Git and hidden from the tree (S04/U02/U03): pure logic, no kernel.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-managed-'));
const result=await build({
  stdin:{contents:"export * from './native-managed-files';export * from './native-catalog';export * from './native-ui-state';",
    resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'ts'},
  bundle:true,format:'esm',platform:'node',write:false,
});
const file=path.join(directory,'native-managed.mjs');
await writeFile(file,result.outputFiles[0].text);
const managed=await import(pathToFileURL(file));

const allIds=(roots,out=[])=>{for(const row of roots){out.push(row.id);allIds(row.children,out);}return out;};
const fakeStorage=()=>{const map=new Map();return {map,getItem:key=>map.has(key)?map.get(key):null,setItem:(key,value)=>map.set(key,String(value)),removeItem:key=>map.delete(key)};};
const digestA='a'.repeat(64),digestB='b'.repeat(64);
const owners=[
  {digest:digestA,model:'cad/rotor/rotor.cadpad',feature:'Blades'},
  {digest:digestB,model:'cad/rotor/rotor.cadpad',feature:'Hub'},
];

test('managed store paths are never rows, search hits, quick-open entries or saved selections',()=>{
  assert.equal(managed.isManagedNativePath('.cadpad/generators/x.js'),true);
  assert.equal(managed.isManagedNativePath('cad/rotor/rotor.cadpad'),false,'a model file ends in .cadpad; the store is a folder named .cadpad');
  assert.equal(managed.managedPathFor(digestA),`.cadpad/generators/${digestA}.js`);
  assert.equal(managed.managedDigestOf(managed.managedPathFor(digestA)),digestA);
  assert.equal(managed.managedDigestOf('cad/rotor/rotor.cadpad'),null);
  assert.deepEqual(managed.withoutManagedPaths([
    {path:'.cadpad/generators/a.js'},{path:'cad/rotor.cadpad'},
  ]).map(entry=>entry.path),['cad/rotor.cadpad']);

  const mock={
    project:{id:'drone',name:'Drone'},
    folders:['cad','.cadpad/generators'],
    models:[
      {path:'cad/rotor.cadpad',outputs:[{id:'rotor',name:'Rotor'}]},
      {path:'.cadpad/generators/hidden.cadpad',outputs:[{id:'leak',name:'Leak'}]},
    ],
    exports:[{path:'.cadpad/generators/hidden.step',format:'step'}],
    internal:[managed.managedPathFor(digestA)],
  };
  const roots=managed.buildNativeCatalog(mock);
  const flat=managed.flattenNativeCatalog(roots,new Set(allIds(roots)));
  assert.deepEqual(flat.map(row=>row.label),['cad','Rotor'],'the hidden store never becomes a folder or a row');
  assert.equal(flat.some(row=>row.path.startsWith('.cadpad')),false);
  assert.equal(managed.searchNativeCatalog(roots,'generators').matches.length,0,'nothing in the hidden store is searchable');
  assert.equal(managed.searchNativeCatalog(roots,digestA).matches.length,0,'a digest is not searchable either');
  assert.equal(managed.nativeQuickOpenRows(roots).some(row=>row.path.startsWith('.cadpad')),false,'quick open never lists the hidden store');

  const storage=fakeStorage();
  managed.writeNativeProjectState('drone',{
    openRows:[],collapsedRows:[],collapsedSections:[],weights:{},
    selected:{file:managed.managedPathFor(digestA),entry:'$file'},
  },storage);
  assert.equal(managed.readNativeProjectState('drone',storage).selected,null,'a saved selection never points at a managed file');
  managed.writeNativeProjectState('drone',{
    openRows:[],collapsedRows:[],collapsedSections:[],weights:{},selected:{file:'cad/rotor.cadpad',entry:'rotor'},
  },storage);
  assert.deepEqual(managed.readNativeProjectState('drone',storage).selected,{file:'cad/rotor.cadpad',entry:'rotor'});
});

test('git tracks managed files with their models and files changes under the owning model',()=>{
  assert.deepEqual(managed.trackedManagedFiles(owners),[`.cadpad/generators/${digestA}.js`,`.cadpad/generators/${digestB}.js`]);
  assert.deepEqual(managed.trackedManagedFiles([{digest:'not-a-digest',model:'cad/x.cadpad',feature:'X'}]),[],'only store-shaped digests are tracked');

  const rows=managed.managedFileRows(owners,[{digest:digestA,present:true},{digest:digestB,present:true}]);
  assert.deepEqual(rows.map(row=>row.state),['ok','ok']);
  assert.deepEqual(rows.map(row=>row.path),[`.cadpad/generators/${digestA}.js`,`.cadpad/generators/${digestB}.js`],'rows sort by digest');
  assert.deepEqual(managed.cloneRebuild(rows),{rebuilds:true,blockedBy:[]},'a fresh clone rebuilds once nothing is missing');
  assert.equal(managed.managedFileGitIndex(rows).files.size,0,'a clean store adds no Git marks');

  const missing=managed.managedFileRows(owners,[{digest:digestA,present:false},{digest:digestB,present:true}]);
  const missingRow=missing.find(row=>row.digest===digestA);
  assert.equal(missingRow.state,'missing');
  assert.match(missingRow.message,/Blades in cad\/rotor\/rotor\.cadpad needs generated logic that is missing/);
  assert.deepEqual(missingRow.actions,['restore','retry']);
  assert.deepEqual(missingRow.actions.map(action=>managed.MANAGED_ACTION_LABEL[action]),['Restore','Retry'],'the only actions are Restore and Retry');
  assert.equal(/locat|browse|choose a file|\.js\b/i.test(`${missingRow.message} ${missingRow.actions.map(action=>managed.MANAGED_ACTION_LABEL[action]).join(' ')}`),false,
    'nothing asks the user to locate a script file');

  const missingIndex=managed.managedFileGitIndex(missing);
  assert.equal(missingIndex.files.get('cad/rotor/rotor.cadpad'),'deleted','the change is filed under the model that owns it');
  assert.equal(missingIndex.folders.get('cad/rotor'),'deleted');
  assert.equal([...missingIndex.files.keys()].some(key=>key.startsWith('.cadpad')),false,'the store path never becomes a change row');
  const clone=managed.cloneRebuild(missing);
  assert.equal(clone.rebuilds,false);
  assert.equal(clone.blockedBy.length,1);

  const modified=managed.managedFileRows(owners,[{digest:digestA,present:true,modified:true},{digest:digestB,present:true}]);
  assert.equal(modified[0].state,'modified');
  assert.match(modified[0].message,/changed after it was allowed/);
  assert.equal(managed.managedFileGitIndex(modified).files.get('cad/rotor/rotor.cadpad'),'modified');

  const conflict=managed.managedFileRows(owners,[{digest:digestA,present:true,modified:true,conflict:true},{digest:digestB,present:true}]);
  assert.equal(conflict[0].state,'conflict','a conflict outranks a modification');
  assert.equal(managed.managedFileGitIndex(conflict).files.get('cad/rotor/rotor.cadpad'),'conflict');

  const shared=managed.managedFileRows([...owners,{digest:digestA,model:'cad/rotor/blade.cadpad',feature:'Blades'}],[{digest:digestA,present:false}]);
  assert.equal(shared[0].owners.length,2,'one managed file can serve several models');
  assert.match(shared[0].message,/Blades in cad\/rotor\/rotor\.cadpad and 1 other feature/);
  assert.equal(managed.managedFileGitIndex(shared).files.get('cad/rotor/blade.cadpad'),'deleted','every owning model carries the mark');
});

test('a file no observation covers counts as missing instead of silently passing',async()=>{
  const rows=managed.managedFileRows(owners,[]);
  assert.deepEqual(rows.map(row=>row.state),['missing','missing']);
  assert.equal(managed.cloneRebuild(rows).rebuilds,false);
  assert.deepEqual(managed.managedFileRows([],[]),[],'an unowned digest is not reported');
  assert.equal(managed.managedFileRows(owners,[{digest:digestB,present:true}]).find(row=>row.digest===digestA).state,'missing');
  await rm(directory,{recursive:true,force:true});
});
