// Native Explorer catalog and project links: pure logic, no browser or kernel.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-catalog-'));
const result=await build({
  stdin:{contents:"export * from './native-catalog';export * from './native-project-links';export * from './native-ui-state';export * from './native-shell-state';export * from './native-keyboard';",
    resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'ts'},
  bundle:true,format:'esm',platform:'node',write:false,
});
const file=path.join(directory,'native.mjs');
await writeFile(file,result.outputFiles[0].text);
const catalog=await import(pathToFileURL(file));

const allIds=(roots,out=[])=>{for(const row of roots){out.push(row.id);allIds(row.children,out);}return out;};
const fakeStorage=()=>{const map=new Map();return {map,getItem:key=>map.has(key)?map.get(key):null,setItem:(key,value)=>map.set(key,String(value)),removeItem:key=>map.delete(key)};};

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
    {path:'out/orphan.step',format:'step',origin:{file:'cad/gone.cadpad',output:'gone'}},
    {path:'out/broken.stl',format:'stl',origin:{file:'cad/rotor/rotor.cadpad',output:'blade'},missing:true},
  ],
  imports:[{path:'assets/bracket.step',format:'step'},{path:'assets/damaged.stl',format:'stl',missing:true}],
  legacy:[{path:'legacy/twisted.py'}],
  internal:['cad/rotor/rotor.cadpad.js','cad/rotor/rotor.gen.js'],
};

test('catalog rows map folders, files, builders and exports with project+file+entry ids',async()=>{
  try{
    assert.equal(catalog.nativeRowId('drone','cad/rotor.cadpad','rotor'),'drone|cad/rotor.cadpad#rotor');
    assert.notEqual(
      catalog.nativeRowId('drone','cad/frame.cadpad','frame'),
      catalog.nativeRowId('drone','cad/rotor/frame.cadpad','frame'),
      'two same-named files never share a row id');
    assert.notEqual(catalog.nativeRowId('drone','a.cadpad','x'),catalog.nativeRowId('other','a.cadpad','x'),'project is part of the row id');

    const roots=catalog.buildNativeCatalog(drone);
    assert.deepEqual(roots.map(row=>row.label),['assets','cad','legacy','out'],'folders sort alphabetically');
    assert.ok(roots.every(row=>row.kind==='folder'));
    assert.equal(roots[0].id,'drone|assets#$folder');

    const flat=catalog.flattenNativeCatalog(roots,new Set(allIds(roots)));
    assert.equal(flat.some(row=>row.label.endsWith('.js')),false,'internal generator scripts are never rows');
    const rotorFile=flat.find(row=>row.kind==='modelFile'&&row.path==='cad/rotor/rotor.cadpad');
    assert.ok(rotorFile,'a .cadpad file is one row');
    assert.equal(rotorFile.id,'drone|cad/rotor/rotor.cadpad#$file');
    assert.equal(rotorFile.depth,2,'cad/rotor/rotor.cadpad sits two folders deep');
    const rotor=flat.find(row=>row.id==='drone|cad/rotor/rotor.cadpad#rotor');
    assert.equal(rotor.kind,'model');
    assert.equal(rotor.label,'Rotor');
    const blade=flat.find(row=>row.id==='drone|cad/rotor/rotor.cadpad#blade');
    assert.equal(blade.kind,'output','a builder that is not the model is an output');
    assert.deepEqual(rotorFile.children.map(row=>row.label),['Rotor','Blade'],'outputs sort by name');

    const stl=flat.find(row=>row.kind==='export'&&row.label==='rotor-print.stl');
    assert.ok(stl,'an exported file is a row');
    assert.equal(stl.depth,rotor.depth+1,'the export is a child of the model it came from');
    assert.ok(rotor.children.some(row=>row.id===stl.id));
    assert.equal(stl.stale,true);
    assert.equal(stl.format,'stl');

    const orphan=flat.find(row=>row.label==='orphan.step');
    assert.equal(orphan.depth,1,'an export whose source is gone stays a top-level entry');
    assert.match(orphan.note,/cad\/gone.cadpad is missing/);

    const bracket=flat.find(row=>row.label==='bracket.step');
    assert.equal(bracket.kind,'import');
    assert.equal(bracket.badge,'imported');
    assert.equal(flat.find(row=>row.label==='damaged.stl').missing,true,'a missing import stays visible');

    const legacy=flat.find(row=>row.kind==='legacy');
    assert.equal(legacy.label,'twisted.py');
    assert.equal(catalog.isEditableNativeRow(legacy),false,'legacy Python is never an editable document');
    assert.match(catalog.nativeRowName(legacy),/read-only/);
    assert.equal(catalog.isEditableNativeRow(rotor),true);
    assert.equal(catalog.isEditableNativeRow(stl),false,'exported files are not editable documents');

    const sameName=flat.filter(row=>row.label==='Frame');
    assert.equal(sameName.length,2);
    assert.ok(sameName.every(row=>row.kind==='model'),'a file with one model shows the model in place of a file row');
    assert.notEqual(sameName[0].id,sameName[1].id);
    assert.match(catalog.nativeRowName(rotor),/Rotor, model, in cad\/rotor\/rotor.cadpad/);
    assert.match(catalog.nativeRowName(roots[0]),/folder/);
  }finally{await rm(directory,{recursive:true,force:true});}
});

test('source index mapping turns Python entries into native rows',()=>{
  const mapped=catalog.nativeCatalogFromSource({project:{id:'drone',name:'Drone'},files:[
    {path:'cad/rotor.py',builders:[{id:'rotor_body',label:'rotor_body()',kind:'geometry_candidate',available:true},{id:'blade',label:'blade()',kind:'part',available:true}]},
    {path:'cad/legacy_widget.py',builders:[]},
    {path:'assets/bracket.step',description:'Bracket',builders:[{id:'$file',label:'bracket.step',kind:'model_file',available:true}]},
    {path:'out/rotor-print.stl',builders:[{id:'file',label:'rotor-print.stl',kind:'model_file',available:true}],exported_from:{source:'cad/rotor.py',builder:'rotor_body'}},
  ]});
  assert.deepEqual(mapped.models.map(model=>model.path),['cad/rotor.cadpad'],'a Python file becomes a .cadpad row');
  assert.deepEqual(mapped.models[0].outputs.map(output=>output.name),['Rotor body','Blade'],'builders become named models or outputs');
  assert.deepEqual(mapped.exports,[{path:'out/rotor-print.stl',format:'stl',origin:{file:'cad/rotor.cadpad',output:'rotor_body'}}],'the export points at its originating model');
  assert.deepEqual(mapped.legacy.map(row=>row.path),['cad/legacy_widget.py'],'a Python file that cannot build stays a discoverable legacy row');
  assert.deepEqual(mapped.imports.map(row=>row.path),['assets/bracket.step']);

  const roots=catalog.buildNativeCatalog(mapped);
  const flat=catalog.flattenNativeCatalog(roots,new Set(allIds(roots)));
  const exportRow=flat.find(row=>row.label==='rotor-print.stl');
  assert.equal(exportRow.depth,3,'the export nests under the model it was exported from');
});

test('a model file without declared outputs is one row that opens, with its parts searchable',()=>{
  const roots=catalog.buildNativeCatalog(catalog.nativeCatalogFromSource({project:{id:'p',name:'P'},files:[
    {path:'clamp.cadpad',builders:[{id:'$native',label:'Clamp v5',kind:'model_file',available:true}],
      native:{name:'Clamp v5',available:true,outputs:[],part_list:[{id:'part:post',name:'post'},{id:'part:lever',name:'lever'}],
        occurrences:[{id:'occ:post',name:'post',part:'part:post'},{id:'occ:lever',name:'lever',part:'part:lever'}]}},
  ]}));
  assert.deepEqual(roots.map(row=>[row.kind,row.label,row.entry,row.children.length]),[['model','Clamp v5','$native',0]]);
  assert.deepEqual(roots[0].parts.map(part=>part.name),['post','lever']);
});

test('exports are labelled by nesting and a model keeps the file it was remade from',()=>{
  const mapped=catalog.nativeCatalogFromSource({project:{id:'remade',name:'Remade'},files:[
    {path:'box.cadpad',builders:[],native:{name:'Box',based_on:'mesh/box.stl'}},
    {path:'plain.cadpad',builders:[],native:{name:'Plain',based_on:null}},
    {path:'box.stl',builders:[],exported_from:{source:'box.cadpad',builder:'$native'}},
    {path:'orphan.stl',builders:[],exported_from:{source:'gone.cadpad',builder:'$native'}},
  ]});
  const roots=catalog.buildNativeCatalog(mapped);
  const flat=catalog.flattenNativeCatalog(roots,new Set(allIds(roots)));
  const row=label=>flat.find(item=>item.label===label);
  assert.equal(row('box.stl').badge,'exported from this model');
  assert.equal(row('orphan.stl').badge,'exported');
  assert.equal(row('Box').basedOn,'mesh/box.stl');
  assert.equal(row('Plain').basedOn,undefined);
});

test('search reveals matching descendants with their ancestors and clears cleanly',()=>{
  const roots=catalog.buildNativeCatalog(drone);
  const hit=catalog.searchNativeCatalog(roots,'blade');
  assert.ok(hit.matches.some(row=>row.id==='drone|cad/rotor/rotor.cadpad#blade'));
  const labels=hit.matches.map(row=>row.label);
  assert.ok(labels.includes('Blade'),'an output name matches');
  assert.ok(hit.keep.has('drone|cad/rotor#$folder')&&hit.keep.has('drone|cad#$folder'),'ancestors are kept');
  assert.ok(hit.expand.has('drone|cad#$folder')&&hit.expand.has('drone|cad/rotor#$folder'),'ancestors open for the match');
  const provenance=catalog.searchNativeCatalog(roots,'rotor.cadpad');
  assert.ok(provenance.matches.some(row=>row.label==='broken.stl'),'an exported file matches through its provenance note');
  assert.ok(catalog.searchNativeCatalog(roots,'rotor').matches.some(row=>row.kind==='folder'),'folder names match too');
  assert.equal(catalog.searchNativeCatalog(roots,'zzzz').matches.length,0);
  assert.equal(catalog.searchNativeCatalog(roots,'').keep.size,0);
});

test('quick open ranks model files, folders, models and outputs',()=>{
  const rows=catalog.nativeQuickOpenRows(catalog.buildNativeCatalog(drone));
  assert.ok(rows.some(row=>row.kind==='modelFile'&&row.label==='rotor.cadpad'),'file names are searchable');
  assert.ok(rows.some(row=>row.kind==='folder'&&row.label==='rotor'),'folders are searchable');
  assert.ok(rows.some(row=>row.kind==='model'&&row.label==='Rotor'),'named models are searchable');
  assert.ok(rows.some(row=>row.kind==='output'&&row.label==='Blade'),'outputs are searchable');
  assert.equal(catalog.rankNativeQuickOpen(rows,'').length,rows.length);
  assert.equal(catalog.rankNativeQuickOpen(rows,'blade')[0].label,'Blade','the named output ranks first');
  const rotorCad=catalog.rankNativeQuickOpen(rows,'rotor cad');
  assert.ok(rotorCad.some(row=>row.kind==='folder'&&row.label==='rotor'),'a folder matches its own name in its path');
  assert.ok(rotorCad.some(row=>row.kind==='modelFile'&&row.label==='rotor.cadpad'),'a file matches filename and folder together');
  assert.equal(catalog.rankNativeQuickOpen(rows,'zzzz').length,0,'no matches yields an empty list');
});

test('project state persists section sizes, collapsed groups and selection per project',()=>{
  const storage=fakeStorage();
  catalog.writeNativeProjectState('drone',{openRows:['drone|cad#$folder'],collapsedRows:['drone|x#y'],collapsedSections:['objects'],weights:{components:1.8},selected:{file:'cad/rotor/rotor.cadpad',entry:'blade'}},storage);
  const saved=catalog.readNativeProjectState('drone',storage);
  assert.deepEqual(saved.openRows,['drone|cad#$folder']);
  assert.deepEqual(saved.collapsedRows,['drone|x#y']);
  assert.deepEqual(saved.collapsedSections,['objects']);
  assert.deepEqual(saved.weights,{components:1.8});
  assert.deepEqual(saved.selected,{file:'cad/rotor/rotor.cadpad',entry:'blade'});
  assert.deepEqual(catalog.readNativeProjectState('other',storage),{openRows:[],collapsedRows:[],collapsedSections:[],weights:{},selected:null},'each project keeps its own state');
  catalog.patchNativeProjectState('drone',{weights:{components:2.4}},storage);
  assert.deepEqual(catalog.readNativeProjectState('drone',storage).selected,{file:'cad/rotor/rotor.cadpad',entry:'blade'},'patching keeps the selection');
  storage.setItem(catalog.nativeProjectStateKey('drone'),'{not json');
  assert.deepEqual(catalog.readNativeProjectState('drone',storage).openRows,[]);
  storage.setItem(catalog.nativeProjectStateKey('drone'),JSON.stringify({openRows:[3,'ok'],weights:{a:-1,b:2},selected:{file:1}}));
  const sanitized=catalog.readNativeProjectState('drone',storage);
  assert.deepEqual(sanitized.openRows,['ok'],'non-string rows are dropped');
  assert.deepEqual(sanitized.weights,{b:2},'invalid sizes are dropped');
  assert.equal(sanitized.selected,null);
});

test('indexing status is accessible while busy and clears on success, error or cancel',()=>{
  let status=catalog.reduceIndexStatus(catalog.IDLE_INDEX_STATUS,{type:'begin',label:'Indexing project'});
  assert.equal(catalog.indexStatusText(status),'Indexing project…');
  assert.equal(catalog.indexErrorText(status),'');
  status=catalog.reduceIndexStatus(status,{type:'begin',label:'Loading outputs'});
  assert.equal(catalog.indexStatusText(status),'Loading outputs…');
  assert.equal(catalog.indexStatusText(catalog.reduceIndexStatus(status,{type:'success'})),'','success clears the status');
  assert.equal(catalog.indexStatusText(catalog.reduceIndexStatus(status,{type:'cancel'})),'','cancelling clears the status');
  const failed=catalog.reduceIndexStatus(status,{type:'error',message:'Project index is unavailable'});
  assert.equal(catalog.indexStatusText(failed),'','a failure clears the busy status instead of leaving it spinning');
  assert.equal(catalog.indexErrorText(failed),'Project index is unavailable');
});

test('a late response never replaces a newer selection',()=>{
  const gate=catalog.createSelectionGate();
  const first=gate.begin();
  const second=gate.begin();
  assert.equal(gate.accept(second),true,'the newest selection is applied');
  assert.equal(gate.accept(first),false,'a late response for an older selection is dropped');
  gate.cancel();
  assert.equal(gate.accept(second),false,'cancelling invalidates the in-flight selection');
});

test('rename, move, duplicate and external changes keep links or ask for repair',()=>{
  const renamed=catalog.renameNativeModel(drone,'cad/rotor/rotor.cadpad','cad/rotor/rotor_v2.cadpad');
  assert.equal(renamed.catalog.models.some(model=>model.path==='cad/rotor/rotor_v2.cadpad'),true);
  assert.deepEqual(renamed.catalog.exports.find(entry=>entry.path==='out/rotor-print.stl').origin.file,'cad/rotor/rotor_v2.cadpad','the export follows the renamed model');
  assert.equal(renamed.links.length,2,'both exports of the renamed model are reported');
  assert.equal(renamed.repairs.length,0);
  const roots=catalog.buildNativeCatalog(renamed.catalog);
  const flat=catalog.flattenNativeCatalog(roots,new Set(allIds(roots)));
  assert.ok(flat.find(row=>row.label==='rotor-print.stl').note.includes('rotor_v2.cadpad'),'the nested export names its new source');

  const refused=catalog.renameNativeModel(drone,'cad/frame.cadpad','cad/rotor/frame.cadpad');
  assert.deepEqual(refused.catalog,drone,'renaming onto an existing path is refused');

  const moved=catalog.moveNativeModel(drone,'cad/rotor/rotor.cadpad','assemblies');
  assert.equal(moved.catalog.models.some(model=>model.path==='assemblies/rotor.cadpad'),true);
  assert.equal(moved.catalog.exports.find(entry=>entry.path==='out/rotor-print.stl').origin.file,'assemblies/rotor.cadpad');

  const copy=catalog.duplicateNativeModel(drone,'cad/rotor/rotor.cadpad','cad/rotor/rotor_copy.cadpad');
  const duplicated=copy.catalog.models.find(model=>model.path==='cad/rotor/rotor_copy.cadpad');
  assert.deepEqual(duplicated.outputs.map(output=>output.id),['rotor:copy','blade:copy'],'the copy gets its own output ids');
  assert.deepEqual(copy.catalog.exports.find(entry=>entry.path==='out/rotor-print.stl').origin.file,'cad/rotor/rotor.cadpad','existing links stay on the original');
  assert.deepEqual(copy.links,[]);

  const created=catalog.newNativeModel(drone,'cad/new.cadpad');
  assert.equal(created.catalog.models.at(-1).path,'cad/new.cadpad');
  assert.deepEqual(catalog.newNativeModel(drone,'cad/frame.cadpad').catalog,drone,'new model never overwrites');

  assert.deepEqual(catalog.resolveFolderReference(drone,'cad/rotor'),{path:'cad/rotor',exists:true,models:['cad/rotor/rotor.cadpad','cad/rotor/frame.cadpad']});
  assert.equal(catalog.resolveFolderReference(drone,'nope').exists,false,'a folder reference that moved is reported as missing');

  const external=catalog.applyExternalChanges(drone,[{from:'cad/rotor/rotor.cadpad',to:'cad/rotor/rotor_renamed.cadpad'}]);
  assert.equal(external.catalog.models.some(model=>model.path==='cad/rotor/rotor_renamed.cadpad'),true);
  assert.equal(external.catalog.exports.find(entry=>entry.path==='out/rotor-print.stl').origin.file,'cad/rotor/rotor_renamed.cadpad','an external rename keeps its links');
  assert.ok(external.links.some(link=>link.kind==='model'));

  const deleted=catalog.applyExternalChanges(drone,[{from:'cad/rotor/rotor.cadpad'}]);
  assert.equal(deleted.catalog.models.some(model=>model.path==='cad/rotor/rotor.cadpad'),false);
  assert.ok(deleted.repairs.length>=2,'a deleted model produces repair prompts');
  assert.match(deleted.repairs[0].reason,/no longer in the project|moved or deleted/);
  assert.deepEqual(deleted.repairs.at(-1).options,['Relink to another model file','Remove it from the project']);

  const lostAsset=catalog.applyExternalChanges(drone,[{from:'assets/bracket.step'}]);
  assert.deepEqual(lostAsset.repairs.map(repair=>repair.missing),['assets/bracket.step']);
  assert.deepEqual(lostAsset.repairs[0].options,['Relink…','Remove from the project']);

  const legacy=catalog.legacyMigrationAction({path:'legacy/twisted.py'});
  assert.equal(legacy.keepsOriginal,true);
  assert.match(legacy.message,/original twisted\.py is kept unchanged/);
});

test('git marks and shell guards report multi-window edits, renderer loss and undo state',()=>{
  const git={files:new Map([['cad/frame.cadpad','modified']]),folders:new Map([['cad','modified']])};
  assert.equal(catalog.nativeRowGit({kind:'folder',path:'cad'},git),'modified');
  assert.equal(catalog.nativeRowGit({kind:'modelFile',path:'cad/frame.cadpad'},git),'modified');
  assert.equal(catalog.nativeRowGit({kind:'modelFile',path:'cad/rotor/rotor.cadpad'},git),undefined);
  assert.equal(catalog.nativeRowGit({kind:'folder',path:'cad'},undefined),undefined);

  const storage=fakeStorage();
  catalog.publishWindowEdit({project:'drone',revision:'r7',window:'window-b'},storage);
  const edit=catalog.readWindowEdit('drone',storage);
  assert.equal(edit.window,'window-b');
  assert.equal(catalog.windowConflict(edit,{project:'drone',revision:'r7',window:'window-a'}),null,'a revision already loaded is not a conflict');
  const conflict=catalog.windowConflict(edit,{project:'drone',revision:'r6',window:'window-a'});
  assert.ok(conflict,'another window at a newer revision is reported');
  assert.match(conflict.message,/Another window changed this project/);
  assert.equal(catalog.windowConflict(edit,{project:'drone',revision:'r6',window:'window-b'}),null,'your own edit is not a conflict');
  assert.equal(catalog.windowConflict(edit,{project:'other',revision:'r6',window:'window-a'}),null);

  assert.deepEqual(catalog.undoAvailability({canUndo:true,pending:false}),{allowed:true,reason:''});
  const pendingUndo=catalog.undoAvailability({canUndo:true,pending:true});
  assert.equal(pendingUndo.allowed,false);
  assert.match(pendingUndo.reason,/still being applied/);
  assert.equal(catalog.undoAvailability({canUndo:false,pending:false}).allowed,false);

  assert.match(catalog.rendererLossNotice(new Error('WebGL context lost')),/WebGL context lost.*Parts, steps and parameters are still available/s);
  assert.equal(catalog.generationStatusText('pending','the twisted blade'),'Updating the twisted blade…');
  assert.equal(catalog.generationStatusText('done'),'');
  assert.equal(catalog.previewProgressText('running','the rotor'),'Previewing the rotor…');
  assert.equal(catalog.previewProgressText('cancelled','the rotor'),'Preview of the rotor cancelled.');
  assert.equal(catalog.previewProgressText('ready','the rotor'),'');

  const budget=catalog.rowBudget(Array.from({length:1200},(_,index)=>index),400);
  assert.equal(budget.rows.length,400,'large trees render a bounded list');
  assert.equal(budget.hidden,800);
});

test('tree keyboard navigation moves between visible rows',()=>{
  const make=()=>({tagName:'BUTTON',hasAttribute:()=>false,closest:()=>null,focused:false,focus(){this.focused=true;},disabled:false});
  const rows=[make(),make(),make()];
  const container={querySelectorAll:()=>rows};
  assert.equal(catalog.treeNavigationTarget(rows,rows[0],'ArrowDown'),rows[1]);
  assert.equal(catalog.treeNavigationTarget(rows,rows[2],'ArrowDown'),rows[2]);
  assert.equal(catalog.treeNavigationTarget(rows,rows[2],'ArrowUp'),rows[1]);
  assert.equal(catalog.treeNavigationTarget(rows,rows[1],'Home'),rows[0]);
  assert.equal(catalog.treeNavigationTarget(rows,rows[0],'End'),rows[2]);
  assert.equal(catalog.treeNavigationTarget(rows,rows[0],'Enter'),null,'other keys are left to the row');
  assert.equal(catalog.moveTreeFocus(container,'ArrowDown',rows[0]),true);
  assert.equal(rows[1].focused,true);
});

test('several outdated exports of a model share one closed row',()=>{
  const row=(path,stale)=>({path,format:'stl',origin:{file:'box.cadpad',output:'$native'},stale});
  const build=exports=>catalog.buildNativeCatalog({project:{id:'p',name:'P'},models:[{path:'box.cadpad',outputs:[{id:'$native',name:'Box',kind:'model'}]}],exports})[0];
  const model=build([row('a.stl',true),row('b.stl',false),row('c.stl',true)]);
  assert.deepEqual(model.children.map(child=>child.label),['b.stl','2 outdated exports']);
  assert.deepEqual(model.children[1].children.map(child=>[child.label,child.depth]),[['a.stl',2],['c.stl',2]]);
  assert.deepEqual(catalog.flattenNativeCatalog([model],new Set([model.id])).map(item=>item.label),['Box','b.stl','2 outdated exports']);
  const found=catalog.searchNativeCatalog([model],'c.stl');
  assert.ok(found.keep.has(model.children[1].children[1].id)&&found.expand.has(model.children[1].id),'search opens the group');
  assert.ok(!catalog.nativeQuickOpenRows([model]).some(item=>item.label.includes('outdated')));
  assert.deepEqual(build([row('a.stl',true)]).children.map(child=>child.label),['a.stl'],'one outdated export stays in view');
});
