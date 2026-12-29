import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

test('source candidates use generic labels and shared Explorer sections',async()=>{
 const directory=await mkdtemp(path.join(process.cwd(),'target/index-ui-'));
 const result=await build({stdin:{contents:"export {SourceCatalog,indexGit,fileGit,folderGit,unusedFolderName,unusedModelName,NEW_MODEL_BUILDER} from './source-catalog';export {ProjectExplorer} from './explorer';export {SidebarSections} from './sidebar-sections';export {QuickModelSelector} from './quick-model';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__indexInvoke(...args);export class Channel{id=++globalThis.__indexChannels;onmessage=()=>{};}',loader:'js'}));}}]});
 const file=path.join(directory,'catalog.mjs');await writeFile(file,result.outputFiles[0].text);
 const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
 Object.defineProperty(dom.window.navigator,'platform',{value:'MacIntel',configurable:true});
 for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 dom.window.HTMLDialogElement.prototype.showModal=function(){this.open=true;};
 dom.window.HTMLDialogElement.prototype.close=function(){this.open=false;};
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 globalThis.__indexChannels=0;
 const calls=[],chosen=[],opened=[];
 globalThis.__indexInvoke=async(...args)=>{calls.push(args);if(args[0]==='read_source')return {source:'# Python source preview\n'};if(args[0]==='project_git_status')return {repo:true,entries:[{path:'cad/brake.py',change:'modified'},{path:'zoo/nested/yoke.py',change:'untracked'},{path:'cad/fresh',change:'untracked',directory:true}]};if(args[0]==='project_meshes')return {files:[]};if(args[0]==='create_project_directory'||args[0]==='create_project_model')return {path:args[1].path};return {files:[{path:'zoo/nested/yoke.py',description:'Yoke',diagnostic:null,builders:[{id:'yoke',kind:'geometry_candidate',label:'yoke()',available:true,reason:'',line:2}]},{path:'cad/brake.py',description:'Brake mechanism',diagnostic:null,builders:[{id:'pin',kind:'geometry_candidate',label:'pin()',available:true,reason:'',line:6},{id:'brake_body',kind:'geometry_candidate',label:'brake_body()',available:true,reason:'',line:4},{id:'shoe',kind:'geometry_candidate',label:'shoe(size)',available:false,reason:'Requires arguments: size',line:8}]},{path:'cad/axle.py',description:'Axle',diagnostic:null,builders:[{id:'axle',kind:'geometry_candidate',label:'axle()',available:true,reason:'',line:3}]}],directories:['cad','zoo','zoo/nested']};};
 const {createRoot}=await import('react-dom/client');const {SourceCatalog,ProjectExplorer,SidebarSections,QuickModelSelector,indexGit,fileGit,folderGit,unusedFolderName,unusedModelName,NEW_MODEL_BUILDER}=await import(pathToFileURL(file));const root=createRoot(document.getElementById('root'));
 assert.equal(unusedFolderName('cad',['cad/parts']),'untitled folder');
 assert.equal(unusedFolderName('cad',['cad/untitled folder','cad/untitled folder 2']),'untitled folder 3');
 assert.equal(unusedFolderName('',['untitled folder']),'untitled folder 2');
 assert.equal(unusedModelName('cad',['cad/brake.py']),'Untitled');
 assert.equal(unusedModelName('cad',['cad/untitled.cadpad']),'Untitled 2');
 assert.equal(NEW_MODEL_BUILDER,'$native');
 const inherited=indexGit([{path:'cad',change:'untracked',directory:true},{path:'cad/brake.py',change:'modified',directory:false},{path:'zoo/nested/yoke.py',change:'untracked',directory:false}]);
 assert.equal(fileGit('cad/brake.py',inherited),'modified');
 assert.equal(fileGit('cad/axle.py',inherited),'untracked');
 assert.equal(folderGit('cad',inherited),'modified');
 assert.equal(folderGit('zoo',inherited),'untracked');
 assert.equal(folderGit('zoo/nested',inherited),'untracked');
 assert.equal(fileGit('other.py',inherited),undefined);
 try{
  await act(async()=>root.render(React.createElement(SourceCatalog,{workspace:'ws',revision:'r1',onChoose:(file,entry)=>chosen.push([file,entry])})));
  assert.equal(calls.filter(([command])=>command==='project_source_index').length,1);
  assert.match(document.querySelector('.library-inference').textContent,/models in this project/);
  assert.doesNotMatch(document.body.textContent,/detected parts|parts and assemblies|Assembly|Component/);

  assert.match(document.body.textContent,/2 folders · 4 geometry candidates/);
  assert.deepEqual([...document.querySelectorAll('[aria-label="Source groups"] button')].map(button=>button.querySelector('strong').textContent),['Cad','Zoo'],'folders sort alphabetically');
  await act(async()=>[...document.querySelectorAll('[aria-label="Source groups"] button')].find(button=>button.textContent.includes('Cad')).click());
  const entryButtons=[...document.querySelectorAll('[aria-label="Source groups"] button')];
  assert.deepEqual(entryButtons.map(button=>button.querySelector('strong').textContent),['Axle','Brake body','Pin'],'models sort alphabetically');
  assert.ok(!entryButtons.some(button=>button.textContent.includes('brake.py')),'default library shows indexed entries, not Python file groups');
  await act(async()=>entryButtons.find(button=>button.textContent.includes('Brake body')).click());
  assert.deepEqual(chosen,[['cad/brake.py','brake_body']]);
  await act(async()=>[...document.querySelectorAll('button')].find(button=>button.textContent==='Files').click());
  const tree=document.querySelector('[aria-label="Project files"]');
  assert.deepEqual([...tree.querySelectorAll(':scope > ul > li > details > summary')].map(node=>node.textContent),['cad','zoo'],'file tree folders sort alphabetically');
  const cadFiles=[...tree.querySelector('details').querySelectorAll(':scope > ul > li > details')];
  assert.deepEqual(cadFiles.map(node=>node.querySelector(':scope > summary').textContent),['axle.py','brake.py'],'file tree files sort alphabetically');
  assert.deepEqual([...cadFiles.find(node=>node.querySelector(':scope > summary').textContent==='brake.py').querySelectorAll('button')].map(button=>button.textContent),['brake_body()','pin()','shoe(size)'],'builders sort alphabetically');
  assert.ok([...tree.querySelectorAll('button')].find(button=>button.textContent==='shoe(size)').disabled);
  await act(async()=>undefined);
  const summary=name=>[...tree.querySelectorAll('summary')].find(node=>node.textContent===name);
  assert.ok(summary('cad').classList.contains('git-modified'),'a folder containing an edit is marked changed');
  assert.equal(summary('cad').getAttribute('title'),'Changed');
  assert.ok(summary('cad').querySelector('.git-dot'));
  assert.ok(summary('zoo').classList.contains('git-new'));
  assert.ok(summary('nested').classList.contains('git-new'));
  assert.ok(summary('brake.py').classList.contains('git-modified'));
  assert.equal(summary('brake.py').getAttribute('aria-label'),'brake.py, Changed');
  assert.ok(summary('yoke.py').classList.contains('git-new'));
  assert.equal(summary('axle.py').classList.contains('git-modified'),false);
  assert.equal(summary('axle.py').querySelector('.git-dot'),null);
  await act(async()=>summary('brake.py').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:18,clientY:24})));
  assert.equal(document.querySelector('.explorer-menu')?.getAttribute('role'),'menu');
  assert.deepEqual([...document.querySelectorAll('.explorer-menu [role="menuitem"]')].map(item=>item.textContent),['Reveal in Finder'],'a file does not offer to create things inside it');
  await act(async()=>[...document.querySelectorAll('.explorer-menu [role="menuitem"]')].find(item=>item.textContent==='Reveal in Finder').click());
  assert.deepEqual(calls.at(-1),['reveal_in_finder',{workspace:'ws',path:'cad/brake.py'}]);
  assert.equal(document.querySelector('.explorer-menu'),null,'choosing Reveal in Finder closes the menu');
  await act(async()=>root.render(React.createElement(SourceCatalog,{workspace:'ws',revision:'r1',compact:true,onChoose:(file,entry)=>chosen.push([file,entry]),onNewModel:path=>opened.push(path)})));
  const pin=[...document.querySelectorAll('.catalog-compact .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Pin');
  assert.ok(pin);
  await act(async()=>pin.click());
  assert.deepEqual(chosen.at(-1),['cad/brake.py','pin']);
  assert.equal(document.querySelector('.library-component'),null,'indexed entries do not require expanding a Python file');
  assert.equal(calls.filter(call=>call[0]==='project_source_index').length,1,'the shared source index is reused');
  const explorer={workspace:'ws',revision:'r1',parts:[],assets:{},hidden:new Set(),onChooseBuilder:()=>{},onSelect:()=>{},onToggleVisibility:()=>{},onShowAll:()=>{},onNewModel:path=>opened.push(path)};
  await act(async()=>root.render(React.createElement(ProjectExplorer,explorer)));
  assert.equal(document.querySelector('.explorer-parts'),null,'an unloaded project does not present an empty parts count');
  assert.doesNotMatch(document.body.textContent,/Ask the assistant to create a part/);
  assert.match(document.body.textContent,/Models/);
  const currentModel=()=>document.querySelector('[aria-label="Indexed models"] [aria-current="true"]');
  const modelName=button=>button.querySelector('.library-model-name')?.textContent;
  assert.equal(currentModel(),null,'a project tab has no active model, even after a catalog click');
  await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,activeModel:{entry:'cad/brake.py',builder:'pin'}})));
  assert.equal(modelName(currentModel()),'Pin','the focused model is selected');
  assert.ok(currentModel().closest('details').open,'the active model folder is revealed');
  await act(async()=>{currentModel().closest('details').open=false;});
  const modelsSection=currentModel().closest('.sidebar-section');
  await act(async()=>modelsSection.querySelector('.sidebar-section-heading button').click());
  assert.equal(modelsSection.querySelector(':scope > div[id]').hidden,true);
  const modelPane=currentModel().closest('.explorer-section-host');
  Object.defineProperty(modelPane,'clientHeight',{configurable:true,get:()=>modelsSection.querySelector(':scope > div[id]').hidden?0:100});
  modelPane.getBoundingClientRect=()=>({top:0});
  const modelButtons=[...document.querySelectorAll('[aria-label="Indexed models"] .library-part-link')];
  const brakeRow=modelButtons.find(row=>modelName(row)==='Brake body');
  const pinRow=modelButtons.find(row=>modelName(row)==='Pin');
  brakeRow.getBoundingClientRect=()=>({top:250-modelPane.scrollTop,bottom:270-modelPane.scrollTop});
  pinRow.getBoundingClientRect=()=>({top:20-modelPane.scrollTop,bottom:40-modelPane.scrollTop});

  await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,activeModel:{entry:'cad/brake.py',builder:'brake_body'}})));
  assert.equal(modelName(currentModel()),'Brake body','selection distinguishes builders in the same file');
  assert.equal(modelsSection.querySelector(':scope > div[id]').hidden,false,'tab focus expands the Models section');
  assert.ok(currentModel().closest('details').open,'tab focus reopens a manually collapsed model folder');
  assert.equal(modelPane.scrollTop,210,'the active entry scrolls roughly to the center after its section expands');
  await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,activeModel:{entry:'zoo/nested/yoke.py',builder:'yoke'}})));
  assert.equal(modelName(currentModel()),'Yoke','selection follows tab focus into another folder');
  assert.ok(currentModel().closest('details').open);
  await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,activeModel:{entry:'cad/brake.py',builder:'pin'}})));
  assert.equal(modelPane.scrollTop,0,'an entry above the visible tree scrolls back toward the center (clamped to top)');

  // The scope button mirrors IntelliJ's "Scroll from Source": reveal the open model on demand.
  const scopeButton=()=>document.querySelector('[aria-label="Scroll to open model"]');
  assert.ok(scopeButton(),'Explorer offers a scope button');
  assert.equal(scopeButton().closest('.sidebar-section-heading'),modelsSection.querySelector('.sidebar-section-heading'),'scope button sits in the Models section header');
  assert.equal(scopeButton().closest('.explorer-filter'),null,'scope button is not inside the Explorer search input');
  await act(async()=>modelsSection.querySelector('.sidebar-section-heading button').click());
  assert.equal(modelsSection.querySelector(':scope > div[id]').hidden,true);
  await act(async()=>{modelPane.scrollTop=500;scopeButton().click();});
  assert.equal(modelsSection.querySelector(':scope > div[id]').hidden,false,'scope expands the Models section');
  assert.equal(modelPane.scrollTop,0,'scope scrolls the active model toward the center');
  assert.equal(document.activeElement,pinRow,'scope focuses the active model row');
  const cadSummary=[...document.querySelector('[aria-label="Indexed models"]').querySelectorAll('summary')].find(node=>node.textContent==='cad');
  await act(async()=>cadSummary.click());
  assert.equal(cadSummary.parentElement.open,false,'a manual collapse can hide the active model');
  await act(async()=>scopeButton().click());
  assert.equal(cadSummary.parentElement.open,true,'scope reopens a manually collapsed model folder');
  assert.equal(document.activeElement,currentModel(),'scope focuses the remounted active model row');
  delete modelPane.clientHeight;
  delete modelPane.getBoundingClientRect;
  delete brakeRow.getBoundingClientRect;
  delete pinRow.getBoundingClientRect;
  await act(async()=>root.render(React.createElement(ProjectExplorer,explorer)));
  assert.equal(currentModel(),null,'returning to the project tab clears the model highlight');
  assert.equal(scopeButton(),null,'scope button is hidden when no file is open');
  const search=document.querySelector('[aria-label="Search Explorer"]');
  assert.ok(search,'Explorer search is visible before any geometry is loaded');
  const enter=async(value)=>act(async()=>{Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(search,value);search.dispatchEvent(new dom.window.Event('input',{bubbles:true}));});
  await enter('pin');
  assert.deepEqual([...document.querySelectorAll('.catalog-compact .library-part-link')].map(modelName),['Pin']);
  assert.ok([...document.querySelectorAll('.catalog-compact details')].every(node=>node.open),'search reveals matching paths');
  await enter('missing');
  assert.match(document.body.textContent,/No matching models/);
  await act(async()=>document.querySelector('[aria-label="Clear Explorer search"]').click());
  const modelsTree=document.querySelector('[aria-label="Indexed models"]');
  assert.ok(![...modelsTree.querySelectorAll('.library-part-link')].some(row=>modelName(row)==='Yoke'),'collapsed model folders do not mount their rows');
  const expandModelFolder=async name=>act(async()=>{
    const summary=[...modelsTree.querySelectorAll('summary')].find(summary=>summary.textContent===name);
    if(!summary.parentElement.open)summary.click();
  });
  await expandModelFolder('cad');
  await expandModelFolder('zoo');
  await expandModelFolder('nested');
  assert.deepEqual([...modelsTree.querySelectorAll('.library-part-link')].map(modelName),['Axle','Brake body','Pin','Yoke'],'Explorer models sort alphabetically');
  assert.deepEqual([...modelsTree.querySelectorAll('.library-source-file')].map(node=>node.textContent),['axle.py','brake.py','brake.py','yoke.py'],'Explorer models show which file sourced them');
  const openFinderMenu=async target=>act(async()=>target.dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:30,clientY:40})));
  const finderItem=label=>[...document.querySelectorAll('.explorer-menu [role="menuitem"]')].find(item=>item.textContent===label);
  const finderPin=[...modelsTree.querySelectorAll('.library-part-link')].find(row=>modelName(row)==='Pin');
  assert.equal(finderPin.draggable,true,'a model row can be dragged into the assistant');
  const mentionStore={};
  const mentionTransfer={setData(type,value){mentionStore[type]=value;},effectAllowed:'none'};
  await act(async()=>{
    const event=new dom.window.Event('dragstart',{bubbles:true,cancelable:true});
    Object.defineProperty(event,'dataTransfer',{value:mentionTransfer});
    finderPin.dispatchEvent(event);
  });
  assert.deepEqual(JSON.parse(mentionStore['application/x-cadpad-mention']).paths,['cad/brake.py#pin']);
  assert.equal(mentionStore['text/plain'],'@cad/brake.py#pin');
  const cadFolder=[...modelsTree.querySelectorAll('summary')].find(node=>node.textContent==='cad');
  assert.equal(cadFolder.parentElement.open,true);
  await openFinderMenu(finderPin);
  assert.equal(finderItem('New Model'),undefined);
  assert.equal(finderItem('New Folder'),undefined);
  assert.ok(finderItem('Reveal in Finder'));
  assert.equal(cadFolder.parentElement.open,true,'right-click does not collapse the folder');
  await act(async()=>finderItem('Reveal in Finder').click());
  assert.deepEqual(calls.at(-1),['reveal_in_finder',{workspace:'ws',path:'cad/brake.py'}]);
  await openFinderMenu(cadFolder);
  await act(async()=>finderItem('Reveal in Finder').click());
  assert.deepEqual(calls.at(-1),['reveal_in_finder',{workspace:'ws',path:'cad'}],'a folder reveals that directory');
  await openFinderMenu(cadFolder);
  await act(async()=>finderItem('New Folder').click());
  const draft=document.querySelector('[aria-label="New folder name"]');
  assert.ok(draft,'New Folder starts an inline name field');
  assert.equal(draft.value,'untitled folder');
  assert.equal(cadFolder.parentElement.open,true,'creating a folder keeps the parent open');
  await act(async()=>{Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(draft,'fixtures');draft.dispatchEvent(new dom.window.Event('input',{bubbles:true}));});
  await act(async()=>draft.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
  await act(async()=>undefined);
  assert.deepEqual(calls.findLast(call=>call[0]==='create_project_directory'),['create_project_directory',{workspace:'ws',path:'cad/fixtures'}],'a folder creates inside the right-clicked directory');
  assert.equal(document.querySelector('[aria-label="New folder name"]'),null,'creating a folder clears the draft');
  assert.ok([...modelsTree.querySelectorAll('summary')].some(node=>node.textContent==='fixtures'),'the new folder appears in the tree');
  await openFinderMenu(cadFolder);
  await act(async()=>finderItem('New Model').click());
  const modelDraft=document.querySelector('[aria-label="New model name"]');
  assert.ok(modelDraft,'New Model starts an inline name field');
  assert.equal(modelDraft.value,'Untitled');
  await act(async()=>{Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(modelDraft,'knob Large v2.1');modelDraft.dispatchEvent(new dom.window.Event('input',{bubbles:true}));});
  await act(async()=>modelDraft.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
  await act(async()=>undefined);
  assert.deepEqual(calls.findLast(call=>call[0]==='create_project_model'),['create_project_model',{workspace:'ws',path:'cad/knob_large_v2_1.cadpad',name:'Knob Large v2.1'}],'a model is created inside the right-clicked directory');
  assert.deepEqual(opened,['cad/knob_large_v2_1.cadpad'],'creating a model opens it in a canvas tab');
  assert.equal(document.querySelector('[aria-label="New model name"]'),null,'creating a model clears the draft');
  await openFinderMenu(finderPin);
  await act(async()=>document.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true})));
  assert.equal(document.querySelector('.explorer-menu'),null);
  const previousInvoke=globalThis.__indexInvoke;
  globalThis.__indexInvoke=async(...args)=>{if(args[0]==='reveal_in_finder')throw new Error('Could not reveal this file in Finder');return previousInvoke(...args);};
  await openFinderMenu(finderPin);
  await act(async()=>{finderItem('Reveal in Finder').click();});
  await act(async()=>undefined);
  assert.equal(document.querySelector('.explorer-reveal-error')?.textContent,'Could not reveal this file in Finder');
  assert.ok(document.querySelector('[aria-label="Indexed models"]'),'a reveal failure keeps the explorer tree');
  globalThis.__indexInvoke=previousInvoke;
  assert.equal(calls.filter(call=>call[0]==='project_source_index').length,1,'typing filters the existing index without another worker request');
  assert.ok(document.querySelector('[aria-label="Indexed models"] .library-part-link'));
  assert.equal(document.querySelector('[aria-label="Indexed models"] .git-dot'),null);
  assert.equal(document.querySelector('[aria-label="Project source files"]'),null);

  await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,parts:[{instance_id:'plate',name:'Plate',accuracy:'exact'}]})));
  assert.equal(document.querySelector('.explorer-parts').closest('.sidebar-section').querySelector('.sidebar-section-heading button').textContent,'Parts');
  const objects=document.querySelector('.explorer-parts').closest('.sidebar-section');
  assert.equal(objects.querySelector(':scope > div[id]').hidden,true,'object controls start collapsed below the model tree');
  assert.equal(document.querySelector('[aria-label="Indexed models"]').closest('.sidebar-section').querySelector('.explorer-parts'),null,'the model tree has no generated geometry block above it');
  await enter('plate');
  assert.equal(document.querySelectorAll('.explorer-parts .part-row').length,1);
  assert.equal(document.querySelectorAll('.catalog-compact .library-part-link').length,0);
  await enter('pin');
  assert.equal(document.querySelectorAll('.explorer-parts .part-row').length,0);
  assert.equal(document.querySelectorAll('.catalog-compact .library-part-link').length,1);
  await act(async()=>document.querySelector('[aria-label="Clear Explorer search"]').click());

  await act(async()=>objects.querySelector('.sidebar-section-heading button').click());
  const content=document.createElement('div');let toggles=0;
  const {createPortal}=await import('react-dom');
  await act(async()=>root.render(React.createElement(React.Fragment,null,
    React.createElement(SidebarSections,{area:'left',group:{kind:'group',id:'explorer',tabs:['model'],active:'model'},tabs:{model:{id:'model',title:'Explorer',icon:'folder'}},hosts:{model:content},expanded:[],weights:{},onToggle:()=>toggles++,onDrop:()=>{},onResize:()=>{}}),
    createPortal(React.createElement(ProjectExplorer,{...explorer,parts:[{instance_id:'plate',name:'Plate',accuracy:'exact'}]}),content))));
  assert.equal(document.querySelector('.sidebar-view-heading button').textContent,'Explorer');
  assert.equal(document.querySelector('.sidebar-view-heading button').getAttribute('aria-expanded'),null,'the view title is not a collapsible section');
  assert.ok(![...document.querySelectorAll('.sidebar-section-heading button')].some(button=>button.textContent==='Explorer'),'view title is separate from content sections');
  const sections=[...document.querySelectorAll('.project-explorer>.sidebar-content-sections>.sidebar-section')];
  assert.deepEqual(sections.map(section=>section.querySelector('.sidebar-section-heading button').textContent),['Models','Parts']);
  assert.equal(sections[1].querySelector(':scope > div[id]').hidden,false,'Parts stays expanded when Explorer remounts');
  const isFolderOpen=(tree,name)=>[...document.querySelectorAll(`[aria-label="${tree}"] summary`)].find(node=>node.textContent===name)?.parentElement.open;
  assert.equal(isFolderOpen('Indexed models','nested'),true,'nested model folders survive remounting');
  const resizer=document.querySelector('.sidebar-content-sections [aria-label="Resize Models and Parts"]');
  assert.ok(resizer,'Explorer uses the shared layout resizer');
  const priorWeight=sections[0].style.getPropertyValue('--section-weight');
  await act(async()=>resizer.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true})));
  assert.notEqual(sections[0].style.getPropertyValue('--section-weight'),priorWeight);
  const resizedWeight=sections[0].style.getPropertyValue('--section-weight');
  await act(async()=>sections[0].querySelector('.sidebar-section-heading button').click());
  assert.equal(sections[0].querySelector(':scope > div[id]').hidden,true);
  assert.equal(sections[1].querySelector(':scope > div[id]').hidden,false);
  assert.ok(document.querySelector('.sidebar-view-heading'),'collapsing a section preserves the named view');
  assert.equal(toggles,0);

  const explorerSection=name=>[...document.querySelectorAll('.project-explorer .sidebar-section')].find(section=>section.querySelector('.sidebar-section-heading button').textContent===name);
  const sectionHidden=name=>explorerSection(name).querySelector(':scope > div[id]').hidden;
  await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,workspace:'other-project'})));
  assert.equal(sectionHidden('Parts'),true,'each project starts with its own layout');
  await act(async()=>root.render(React.createElement(ProjectExplorer,explorer)));
  assert.equal(sectionHidden('Models'),true);
  assert.equal(sectionHidden('Parts'),false);
  await act(async()=>explorerSection('Models').querySelector('.sidebar-section-heading button').click());
  assert.equal(explorerSection('Models').style.getPropertyValue('--section-weight'),resizedWeight);

  const quickChosen=[];
  await act(async()=>root.render(React.createElement(QuickModelSelector,{open:true,workspace:'ws',revision:'r1',activeEntry:'cad/brake.py',activeBuilder:'pin',onClose:()=>{},onChoose:(...args)=>quickChosen.push(args)})));
  await act(async()=>undefined);
  assert.equal(document.querySelector('[aria-label="Quick model selector"]').getAttribute('role'),'dialog');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Yoke','Pin','Brake body','Axle']);
  assert.equal(document.querySelectorAll('.quick-model-row .mention-thumb').length,4);
  assert.deepEqual(calls.filter(([command])=>command==='connect_mesh_thumbnail').map(([,args])=>args.path).sort(),['cad/axle.py#axle','cad/brake.py#brake_body','cad/brake.py#pin','zoo/nested/yoke.py#yoke']);
  assert.ok(calls.some(([command,args])=>command==='connect_mesh_thumbnail'&&args.workspace==='ws'&&args.size===80));
  assert.equal(document.querySelector('.quick-model-current').textContent,'Open');
  const modelSearch=document.querySelector('[aria-label="Search models"]');
  const searchModels=value=>act(async()=>{
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(modelSearch,value);
    modelSearch.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
  });
  await searchModels('BRKB');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Brake body']);
  await searchModels('brake body()');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Brake body']);
  await searchModels('brake_ mechanism');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Pin','Brake body']);
  await searchModels('z/n/y.py');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Yoke']);
  await searchModels('nested yoke');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Yoke'],'fuzzy search matches the directory path, not only the file name');
  await searchModels('yoke nested');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Yoke'],'path words match in any order');
  await searchModels('cad brake');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Pin','Brake body']);
  await searchModels('pin');
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Pin']);
  await act(async()=>document.querySelector('.quick-model-row').click());
  assert.deepEqual(quickChosen,[['cad/brake.py','pin']]);
  window.localStorage.setItem('cadpad.recent-models.v1:ws',JSON.stringify([
    JSON.stringify(['cad/brake.py','pin']),JSON.stringify(['cad/axle.py','axle']),
  ]));
  await act(async()=>root.render(null));
  await act(async()=>root.render(React.createElement(QuickModelSelector,{open:true,workspace:'ws',revision:'r1',onClose:()=>{},onChoose:(...args)=>quickChosen.push(args)})));
  const quickInput=document.querySelector('[aria-label="Search models"]');
  const quickNames=()=>[...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent);
  const setQuickQuery=value=>act(async()=>{
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(quickInput,value);
    quickInput.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
  });
  assert.deepEqual(quickNames(),['Pin','Axle','Yoke','Brake body']);
  await setQuickQuery('brake');
  assert.deepEqual(quickNames(),['Brake body','Pin'],'a model name match outranks a shared file match and recent history');
  await act(async()=>quickInput.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
  assert.deepEqual(quickChosen.at(-1),['cad/brake.py','brake_body']);
  await setQuickQuery('');
  assert.deepEqual(quickNames(),['Pin','Axle','Yoke','Brake body']);
  assert.equal(calls.filter(([command,args])=>command==='project_source_index'&&args.workspace==='ws').length,1,'quick open reuses the shared source index');

  globalThis.__indexInvoke=async(command,args)=>{
    calls.push([command,args]);
    if(command==='project_source_index')return {files:[
      {path:'a/b/v5/slab.stl',description:'Slab',diagnostic:null,builders:[{id:'$file',kind:'model_file',label:'slab.stl',available:true,reason:'',line:1}]},
      {path:'a/b/v5/other.stl',description:'Other',diagnostic:null,builders:[{id:'$file',kind:'model_file',label:'other.stl',available:true,reason:'',line:1}]},
      {path:'c/slab/panel.stl',description:'Panel',diagnostic:null,builders:[{id:'$file',kind:'model_file',label:'panel.stl',available:true,reason:'',line:1}]},
    ]};
    return {files:[]};
  };
  await act(async()=>root.render(React.createElement(QuickModelSelector,{open:true,workspace:'ws',revision:'slab',onClose:()=>{},onChoose:()=>{}})));
  await act(async()=>undefined);
  const slabNames=()=>[...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent);
  const slabInput=document.querySelector('[aria-label="Search models"]');
  const searchSlab=value=>act(async()=>{
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(slabInput,value);
    slabInput.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
  });
  await searchSlab('slab v5');
  assert.deepEqual(slabNames(),['slab.stl'],'a filename and an earlier directory match together');
  await searchSlab('v5 slab');
  assert.deepEqual(slabNames(),['slab.stl']);
  await searchSlab('slb v5');
  assert.deepEqual(slabNames(),['slab.stl']);

  // The same revision must follow disk changes in the Models section.
  const diskFile={path:'new/nested/added.py',source:'# fresh disk source\n',description:'New',diagnostic:null,builders:[{id:'added',kind:'geometry_candidate',label:'added()',available:true,reason:'',line:1}]};
  const diskCalls=[];let fingerprint='disk-1',directories=[],hold=false,release;
  globalThis.__indexInvoke=async(command,args)=>{
    diskCalls.push([command,args]);
    if(command==='project_source_index'){const result=args.fingerprint===fingerprint?{unchanged:true,fingerprint}:{files:[{...diskFile}],directories,fingerprint};return hold?new Promise(resolve=>{release=()=>resolve(result);}):result;}
    if(command==='connect_project_files'||command==='disconnect_stream')return;
    if(command==='project_meshes')return {files:[]};
    if(command==='project_git_status')return {repo:false,entries:[]};
    throw new Error('Preview should use the indexed disk text');
  };
  const timers=new Map();let timerId=0;
  const realInterval=window.setInterval,realClear=window.clearInterval;
  window.setInterval=(callback,ms)=>{const id=++timerId;timers.set(id,{callback,ms});return id;};
  window.clearInterval=id=>timers.delete(id);
  try{
    await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,workspace:'disk-project'})));
    const diskSearch=document.querySelector('[aria-label="Search Explorer"]');
    await act(async()=>{
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(diskSearch,'added');
      diskSearch.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
    });
    const diskRow=()=>document.querySelector('[aria-label="Indexed models"] .library-part-link');
    assert.equal(diskRow().querySelector('.library-model-name').textContent,'Added');
    assert.equal(diskRow().querySelector('.library-source-file').textContent,'added.py','the model row names the file it comes from');
    const row=diskRow();
    assert.equal(timers.size,0,'Explorer installs no polling intervals');
    const watch=diskCalls.find(([command])=>command==='connect_project_files')[1].channel;
    await act(async()=>watch.onmessage({kind:'changed'}));
    assert.equal(diskRow(),row,'an unchanged disk fingerprint preserves existing rows');
    assert.ok(diskCalls.filter(([command])=>command==='project_source_index').at(-1)[1].fingerprint==='disk-1');
    fingerprint='disk-2';diskFile.path='moved/renamed.py';diskFile.source='# edited and moved\n';
    await act(async()=>watch.onmessage({kind:'changed'}));
    assert.equal(diskRow().title.split(':')[0],'moved/renamed.py');
    fingerprint='disk-3';hold=true;
    await act(async()=>watch.onmessage({kind:'changed'}));
    assert.ok(release,'a source read is in flight');
    fingerprint='disk-4';hold=false;diskFile.path='final/added.py';
    await act(async()=>{watch.onmessage({kind:'changed'});release();});
    assert.equal(diskRow().title.split(':')[0],'final/added.py','a change arriving during a read triggers another read instead of being lost');

    const searchDisk=value=>act(async()=>{
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(diskSearch,value);
      diskSearch.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
    });
    const folderBranch=path=>document.querySelector(`[aria-label="Indexed models"] [data-branch="folder:${path}"]`);
    await searchDisk('');
    fingerprint='disk-5';directories=['drafts','drafts/new'];
    await act(async()=>watch.onmessage({kind:'changed'}));
    assert.ok(folderBranch('drafts'),'a directory with no models appears without changing revisions');
    await act(async()=>folderBranch('drafts').querySelector('summary').click());
    assert.ok(folderBranch('drafts/new'),'nested empty folders appear when expanded');
    await searchDisk('new');
    assert.ok(folderBranch('drafts/new'),'Explorer search finds folders with no indexed files');
    fingerprint='disk-6';directories=['drafts','drafts/renamed'];
    await act(async()=>watch.onmessage({kind:'changed'}));
    assert.equal(folderBranch('drafts/new'),null);
    await searchDisk('');
    assert.ok(folderBranch('drafts/renamed'),'the expanded folder shows its renamed child');
    fingerprint='disk-7';directories=[];
    await act(async()=>watch.onmessage({kind:'changed'}));
    assert.equal(folderBranch('drafts'),null,'removed folders disappear after notification');

  }finally{window.setInterval=realInterval;window.clearInterval=realClear;}

  const mesh=path=>({path,description:'CAD file',diagnostic:null,builders:[{id:'$file',kind:'model_file',label:path.split('/').at(-1),available:true,reason:'',line:1}]});
  globalThis.__indexInvoke=async(command)=>{
    if(command==='project_source_index')return {files:[
      mesh('parts/assemblies/print_oriented/v1/flared_head_last_side.stl'),
      mesh('parts/assemblies/print_oriented/v1/flared_head_middle_side.stl'),
      mesh('parts/assemblies/print_oriented/v1/track_foot_side.stl'),
      mesh('parts/assemblies/full_machine/v1/assembly.step'),
      mesh('parts/spare_parts_bracket.stl'),
      mesh('models/wheel.stl'),
    ],directories:['parts','parts/assemblies','parts/assemblies/print_oriented','parts/assemblies/print_oriented/v1']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    if(command==='project_meshes')return {files:[]};
    return {files:[]};
  };
  await act(async()=>root.render(React.createElement(ProjectExplorer,{...explorer,workspace:'rank-ws',revision:'name-rank',parts:[]})));
  await act(async()=>undefined);
  const rankSearch=document.querySelector('[aria-label="Search Explorer"]');
  const searchRank=value=>act(async()=>{
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(rankSearch,value);
    rankSearch.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
  });
  const modelLabels=()=>[...document.querySelectorAll('[aria-label="Indexed models"] .tree-label, [aria-label="Indexed models"] .library-model-name')].map(node=>node.textContent);
  await searchRank('parts');
  assert.deepEqual(modelLabels(),['parts','assemblies','spare_parts_bracket.stl'],'a filename match is revealed and the matching folder opens one level');
  assert.equal(modelLabels().some(label=>label.includes('flared')||label==='print_oriented'||label==='wheel.stl'),false,'files that match only through an ancestor path stay collapsed');
  await searchRank('full_machine');
  assert.deepEqual(modelLabels(),['parts','assemblies','full_machine'],'a folder-name match does not list the files inside it');
  await searchRank('flared');
  assert.deepEqual(modelLabels(),['parts','assemblies','print_oriented','v1','flared_head_last_side.stl','flared_head_middle_side.stl'],'a filename match opens only the path to that file');
  await searchRank('print flared');
  assert.deepEqual(modelLabels(),['parts','assemblies','print_oriented','v1','flared_head_last_side.stl','flared_head_middle_side.stl'],'a path token plus a filename token still finds the file');

  globalThis.__indexInvoke=async(...args)=>{
    calls.push(args);
    if(args[0]==='project_source_index')return {files:[
      {path:'parts/rail.step',description:'CAD file',diagnostic:null,builders:[{id:'file',kind:'model_file',label:'rail.step',available:true,reason:'',line:0}]},
      {path:'parts/rail.stl',description:'CAD file',diagnostic:null,builders:[{id:'file',kind:'model_file',label:'rail.stl',available:true,reason:'',line:0}]},
    ],directories:['parts']};
    return {files:[]};
  };
  await act(async()=>root.render(React.createElement(SourceCatalog,{workspace:'formats',revision:'r1',compact:true,onChoose:()=>{}})));
  const partsFolder=[...document.querySelectorAll('[aria-label="Indexed models"] summary')].find(node=>node.textContent==='parts');
  assert.ok(partsFolder);
  if(!partsFolder.parentElement.open)await act(async()=>partsFolder.click());
  const rail=[...document.querySelectorAll('[aria-label="Indexed models"] summary')].find(node=>node.textContent==='rail');
  assert.ok(rail,'a step/stl pair is one Explorer row');
  const openFormatsMenu=async target=>act(async()=>target.dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:30,clientY:40})));
  await openFormatsMenu(rail);
  await act(async()=>[...document.querySelectorAll('.explorer-menu [role="menuitem"]')].find(item=>item.textContent==='Reveal in Finder').click());
  assert.deepEqual(calls.findLast(call=>call[0]==='reveal_in_finder'),['reveal_in_finder',{workspace:'formats',path:'parts/rail.step'}],'the collapsed format row reveals a file');

  const nativeBuilder=label=>({id:'$native',kind:'model_file',label,available:true,reason:'',line:1});
  const stlEntry=(path,extra)=>({path,description:'CAD file',diagnostic:null,builders:[{id:'$file',kind:'model_file',label:path.split('/').pop(),available:true,reason:'',line:0}],...extra});
  const exportFiles=[
    {path:'frame.cadpad',description:'Native CAD model',diagnostic:null,builders:[nativeBuilder('frame')]},
    stlEntry('out/frame-print.stl',{exported_from:{source:'frame.cadpad',builder:'$native'},stale:true}),
    stlEntry('out/orphan.stl',{exported_from:{source:'deleted.cadpad',builder:'$native'},stale:false}),
  ];
  globalThis.__indexInvoke=async(...args)=>{calls.push(args);return args[0]==='project_source_index'?{files:exportFiles,directories:['out']}:{files:[]};};
  await act(async()=>root.render(React.createElement(SourceCatalog,{workspace:'exports',revision:'r1',compact:true,onChoose:()=>{}})));
  const exportsNav=document.querySelector('[aria-label="Indexed models"]');
  const nested=exportsNav.querySelector('ul.export-children');
  assert.ok(nested,'an exported STL nests under its source');
  assert.equal(nested.closest('li').querySelector(':scope>button .library-model-name').textContent,'frame');
  assert.deepEqual([...nested.querySelectorAll('.library-model-name')].map(node=>node.textContent),['frame-print.stl']);
  assert.ok(nested.querySelector('.export-hint')&&nested.querySelector('.export-stale'),'the nested row is marked exported and stale');
  assert.equal(exportsNav.querySelectorAll('.export-children').length,1);
  assert.ok([...exportsNav.querySelectorAll('.library-model-name')].some(node=>node.textContent==='orphan.stl')||[...exportsNav.querySelectorAll('summary .tree-label')].some(node=>node.textContent==='out'),'an STL whose source is gone stays an ordinary entry');
  await act(async()=>exportsNav.querySelector('.export-toggle').click());
  assert.equal(exportsNav.querySelector('ul.export-children'),null,'the nested list collapses');

 }finally{await act(async()=>root.unmount());dom.window.close();await rm(directory,{recursive:true,force:true});delete globalThis.__indexInvoke;}
});
