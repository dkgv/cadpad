// CPU-only React regression tests for native model disk synchronization.
import test,{after,before,beforeEach,afterEach} from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {fileURLToPath,pathToFileURL} from 'node:url';
import path from 'node:path';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import React,{act} from 'react';

const repo=fileURLToPath(new URL('../../../',import.meta.url));
let directory,App,ProjectExplorer,resetSourceCatalogCache,resetProjectFileWatches,createRoot,dom,root,harness;

const baseProject=(overrides={})=>({
  workspace_id:'ws-1',
  revision:'rev-1',
  name:'Bracket',
  dirty:false,
  unsaved_changes:false,
  saved_revision:'rev-1',
  external_tracking:true,
  project_directory:'/tmp/project',
  files:['bracket.cadpad'],
  assets:{},
  entry_point:'bracket.cadpad',
  parameters:{},
  model:{parts:[{id:'part:body',instance_id:'body',name:'Body',position:[0,0,0],bounds:{min:[0,0,0],max:[10,10,10],size:[10,10,10]},volume:1000,area:600,mesh:{buffers:{},face_ids:[],edge_ids:[]}}]},
  activity:[],
  recordings:[],
  motion:{workspace_id:'ws-1',revision:'rev-1',pose_version:0,actor:'local-user',mode:'manipulate',joints:[],poses:{},collision:{clearance_m:0.001,ignored_pairs:[]},collision_checked:true},
  ...overrides,
});

const flush=(ms=20)=>act(async()=>{await new Promise(resolve=>setTimeout(resolve,ms));});
const click=async el=>{assert.ok(el,'Expected element');await act(async()=>{el.click();await new Promise(resolve=>setTimeout(resolve,10));});};
const button=text=>[...document.querySelectorAll('button')].find(b=>b.textContent.trim()===text&&!b.closest('[hidden],dialog:not([open])'));

before(async()=>{
  await mkdir(path.join(repo,'target'),{recursive:true});
  directory=await mkdtemp(path.join(repo,'target/disk-sync-tests-'));
  const result=await build({
    stdin:{
      contents:`export {App} from './app';export {ProjectExplorer} from './explorer';export {resetSourceCatalogCache} from './source-catalog';export {resetProjectFileWatches} from './project-files';`,
      resolveDir:path.join(repo,'apps/desktop/src'),
      loader:'tsx',
    },
    bundle:true,platform:'node',format:'esm',jsx:'automatic',write:false,
    loader:{'.css':'empty'},
    external:['react','react/jsx-runtime','react-dom'],
    plugins:[{
      name:'isolated-sync-harness',
      setup(builder){
        builder.onResolve({filter:/^(@cadpad\/viewer(?:\/stl-preview)?|@tauri-apps\/api\/core|@tauri-apps\/api\/menu)$/},args=>({path:args.path,namespace:'harness'}));
        builder.onLoad({filter:/.*/,namespace:'harness'},args=>({
          loader:'js',resolveDir:repo,
          contents:args.path==='@tauri-apps/api/core'
            ?`export class Channel{id=globalThis.__cadpadNextChannel=(globalThis.__cadpadNextChannel||0)+1;onmessage=null;} export const invoke=(...args)=>globalThis.__cadpadUiHarness.invoke(...args);`
            :args.path==='@tauri-apps/api/menu'
            ?`export class Menu{static async new(){return {popup:async()=>{}};}}`
            :args.path.endsWith('/stl-preview')
            ?`export function stlPreviewViewport(){return {add(){},dispose(){}};}`
            :`export {sceneEntity,sameEntity,referenceLetter} from ${JSON.stringify(path.join(repo,'packages/viewer/src/entities.ts'))};
              export {selectedAnchor,selectedCircle} from ${JSON.stringify(path.join(repo,'packages/viewer/src/references.ts'))};
              export {recordedFrameAt,partMotion} from ${JSON.stringify(path.join(repo,'packages/viewer/src/motion.ts'))};
              export {dimensionText} from ${JSON.stringify(path.join(repo,'packages/viewer/src/dimension-display.ts'))};
              export {diffSurfaces} from ${JSON.stringify(path.join(repo,'packages/viewer/src/review-diff.ts'))};
              export const modelDimensions=model=>model.annotations||[];
              export {MOUNT_COLORS} from ${JSON.stringify(path.join(repo,'packages/viewer/src/mount-overlay.ts'))};
              export class CadViewport{
                constructor(container,onSelect){this.onSelect=onSelect;this.hidden=new Set();this.selection=null;globalThis.__cadpadUiHarness.viewport=this;}
                async load(model,rev,loader,ws){this.logical={workspace:ws,revision:rev};this.presented=model.parts.length?this.logical:null;}
                keepCameraOnNextLoad(){} showsWorkspace(ws){return this.presented?.workspace===ws;}
                hasScene(ws,rev){return this.presented?.workspace===ws&&this.presented?.revision===rev;}
                sceneState(ws,rev){return this.logical?.workspace===ws&&this.logical?.revision===rev?{hidden:[...this.hidden],selection:this.selection}:null;}
                cancelLoad(){} suspend(){} dispose(){} resize(){} selectEntity(e){this.selection=e;} select(){} setVisible(){} setMotion(){} resetView(){} view(){} cameraQuaternion(){return [0,0,0,1];} redraw(){}
              }`,
        }));
      },
    }],
  });
  const bundle=path.join(directory,'bundle.mjs');
  await writeFile(bundle,result.outputFiles[0].text);
  ({App,ProjectExplorer,resetSourceCatalogCache,resetProjectFileWatches}=await import(pathToFileURL(bundle).href));
  ({createRoot}=await import('react-dom/client'));
});

after(async()=>{await rm(directory,{recursive:true,force:true});});

beforeEach(()=>{
  dom=new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>',{url:'http://localhost'});
  for(const key of ['window','document','navigator','HTMLElement','HTMLInputElement','HTMLSelectElement','HTMLTextAreaElement','Node','Event','CustomEvent','KeyboardEvent','PointerEvent','MouseEvent','MutationObserver','localStorage','getComputedStyle']){
    Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true,writable:true});
  }
  globalThis.requestAnimationFrame=cb=>setTimeout(cb,0);
  globalThis.cancelAnimationFrame=id=>clearTimeout(id);
  globalThis.ResizeObserver=class{observe(){} unobserve(){} disconnect(){}};
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  harness={
    calls:[],
    project:baseProject(),
    scan:{changed:false,fingerprint:'fp-1',changes:{},conflicts:[]},
    async invoke(command,args={}){
      this.calls.push([command,args]);
      if(command==='initialize'||command==='project')return this.project;
      if(command==='workspaces')return [{workspace_id:this.project.workspace_id,name:this.project.name,running:0}];
      if(command==='connect_activity'){this.activity=args.channel;return 'sub-act';}
      if(command==='connect_menu'){this.menu=args.channel;return 'sub-menu';}
      if(command==='connect_view'){return 'sub-view';}
      if(command==='connect_project_files'){
        this.fileWatch=args.channel;
        queueMicrotask(()=>args.channel.onmessage?.({kind:'ready'}));
        return 'sub-watch';
      }
      if(command==='disconnect_stream'||command==='disconnect_external')return null;
      if(command==='check_external')return {...this.scan,revision:this.project.revision};
      if(command==='reload_project')return this.onReload?.(args)??{id:'job-reload',state:'succeeded',diagnostics:null,actor:'local-user'};
      if(command==='rebuild')return this.onRebuild?.(args)??{id:'job-rebuild',state:'succeeded',diagnostics:null,actor:'local-user'};
      if(command==='stop')return this.onCancel?.(args)??{id:args.jobId,state:'cancelled',diagnostics:null,actor:'local-user'};
      if(command==='project_source_index')return this.onIndex?.(args)??{files:[],directories:[],fingerprint:'idx-1'};
      if(command==='cloud_settings')return {configured:false};
      if(command==='agent_list'||command==='agent_chats'||command==='external_sessions')return [];
      if(command==='requirements_list')return {requirements:[]};
      if(command==='native_document')return {document:{schema:'cadpad.native/1',units:'mm',parts:[],occurrences:[]},compiled:{parts:[]}};
      if(command==='git_status')return {available:false,statuses:{}};
      return {};
    },
  };
  globalThis.__cadpadUiHarness=harness;
  root=createRoot(document.getElementById('root'));
});

afterEach(async()=>{
  await act(async()=>{root.unmount();});
  resetProjectFileWatches();
  resetSourceCatalogCache();
  dom.window.close();
});

test('external fix replaces radius with diameter: error card disappears and model builds',async()=>{
  const failedJob={id:'job-fail',state:'failed',diagnostics:{summary:'Unknown field `radius` in cylinder',details:[]},actor:'local-user'};
  harness.project=baseProject({model:{parts:[]},activity:[failedJob]});
  harness.onReload=()=>{
    harness.project=baseProject({revision:'rev-2',saved_revision:'rev-2',activity:[{id:'job-ok',state:'succeeded',diagnostics:null,actor:'local-user'}]});
    harness.scan={changed:false,fingerprint:'fp-2',changes:{},conflicts:[]};
    return {id:'job-ok',state:'succeeded',diagnostics:null,actor:'local-user'};
  };

  await act(async()=>{root.render(React.createElement(App));});
  await flush(30);
  assert.ok(button('Retry build'),'Failed build shows Retry build error card');

  // External agent fixes radius -> diameter on disk.
  harness.scan={changed:true,fingerprint:'fp-2',changes:{'bracket.cadpad':'modified'},conflicts:[]};
  await act(async()=>{harness.fileWatch.onmessage({kind:'changed'});});
  await flush(420);

  assert.equal(harness.calls.filter(([c])=>c==='reload_project').length,1);
  assert.equal(button('Retry build'),undefined,'Error card disappears once corrected model builds');
});

test('Retry on a failed model checks disk first and retries unchanged files on transient failures',async()=>{
  const failedJob={id:'job-fail',state:'failed',diagnostics:{summary:'Transient failure',details:[]},actor:'local-user'};
  harness.project=baseProject({model:{parts:[]},activity:[failedJob]});

  await act(async()=>{root.render(React.createElement(App));});
  await flush(30);

  // Case 1: Disk has newer source -> Retry reloads from disk instead of calling stale rebuild.
  harness.scan={changed:true,fingerprint:'fp-new',changes:{'bracket.cadpad':'modified'},conflicts:[]};
  harness.onReload=()=>{
    harness.project=baseProject({revision:'rev-2',saved_revision:'rev-2'});
    harness.scan={changed:false,fingerprint:'fp-new',changes:{},conflicts:[]};
    return {id:'job-ok',state:'succeeded',diagnostics:null,actor:'local-user'};
  };
  await click(button('Retry build'));
  assert.equal(harness.calls.filter(([c])=>c==='reload_project').length,1);
  assert.equal(harness.calls.filter(([c])=>c==='rebuild').length,0);

  // Case 2: Disk is unchanged after transient failure -> Retry calls rebuild.
  harness.calls.length=0;
  harness.project=baseProject({revision:'rev-2',saved_revision:'rev-2',model:{parts:[]},activity:[failedJob]});
  await act(async()=>{harness.activity.onmessage({workspace_id:'ws-1',kind:'refresh',job:failedJob});});
  await flush(30);
  await click(button('Retry build'));
  assert.equal(harness.calls.filter(([c])=>c==='rebuild').length,1);
});

test('repeated saves during a build cancel the superseded build so the latest version wins',async()=>{
  const reloadedFingerprints=[];
  harness.onReload=args=>{
    reloadedFingerprints.push(args.fingerprint);
    if(args.fingerprint==='fp-2')return {id:'job-1',state:'running',diagnostics:null,actor:'local-user'};
    harness.project=baseProject({revision:'rev-3',saved_revision:'rev-3'});
    harness.scan={changed:false,fingerprint:'fp-3',changes:{},conflicts:[]};
    return {id:'job-2',state:'succeeded',diagnostics:null,actor:'local-user'};
  };

  await act(async()=>{root.render(React.createElement(App));});
  await flush(30);

  // Save 1 starts job-1 (running).
  harness.scan={changed:true,fingerprint:'fp-2',changes:{'bracket.cadpad':'modified'},conflicts:[]};
  await act(async()=>{harness.fileWatch.onmessage({kind:'changed'});});
  await flush(400);
  assert.deepEqual(reloadedFingerprints,['fp-2']);

  // Save 2 arrives while job-1 is running -> cancels job-1.
  harness.scan={changed:true,fingerprint:'fp-3',changes:{'bracket.cadpad':'modified'},conflicts:[]};
  await act(async()=>{harness.fileWatch.onmessage({kind:'changed'});});
  await flush(30);
  assert.equal(harness.calls.filter(([c,a])=>c==='stop'&&a.jobId==='job-1').length,1);

  // Job-1 finishes as cancelled -> latest fp-3 is reloaded and wins.
  await act(async()=>{harness.activity.onmessage({workspace_id:'ws-1',kind:'job',job:{id:'job-1',state:'cancelled',diagnostics:null,actor:'local-user'}});});
  await flush(420);
  assert.deepEqual(reloadedFingerprints,['fp-2','fp-3']);
});

test('external edit with unsaved local changes surfaces conflict instead of overwriting',async()=>{
  harness.project=baseProject({dirty:true,unsaved_changes:true,saved_revision:'rev-0'});
  harness.scan={changed:true,fingerprint:'fp-conflict',changes:{'bracket.cadpad':'modified'},conflicts:['bracket.cadpad']};

  await act(async()=>{root.render(React.createElement(App));});
  await flush(420);

  assert.equal(harness.calls.filter(([c])=>c==='reload_project').length,0,'Conflicting changes must not auto-reload');
  assert.ok(document.querySelector('.external-changes-trigger'),'Conflict review trigger is surfaced');
});

test('editing an unrelated model leaves the active model untouched',async()=>{
  await act(async()=>{root.render(React.createElement(App));});
  await flush(30);
  harness.calls.length=0;

  // check_external reports changed:false for unrelated model edits.
  harness.scan={changed:false,fingerprint:'fp-1',changes:{},conflicts:[]};
  await act(async()=>{harness.fileWatch.onmessage({kind:'changed'});});
  await flush(420);

  assert.equal(harness.calls.filter(([c])=>c==='reload_project'||c==='rebuild').length,0);
});

test('creating or deleting a file updates Explorer while preserving expanded folders',async()=>{
  let files=[
    {path:'cad/a.cadpad',description:'A',builders:[{id:'$native',label:'A',available:true,reason:'',line:1}],diagnostic:null},
  ];
  harness.onIndex=()=>({files:[...files],directories:['cad'],fingerprint:`idx-${files.length}`});

  await act(async()=>{root.render(React.createElement(ProjectExplorer,{workspace:'ws-1',revision:'rev-1',parts:[],parameters:null,hidden:new Set(),onChooseBuilder:()=>{},onSelect:()=>{},onToggleVisibility:()=>{},onShowAll:()=>{}}));});
  await flush(30);

  // Expand the `cad` folder.
  const folderBtn=()=>[...document.querySelectorAll('button[aria-expanded]')].find(el=>el.textContent.trim()==='cad');
  assert.ok(folderBtn(),'cad folder row is rendered');
  await click(folderBtn());
  assert.equal(folderBtn().getAttribute('aria-expanded'),'true','cad folder is expanded');

  // External file creation on disk triggers watchProjectFiles -> Explorer updates and keeps `cad` expanded.
  files=[
    ...files,
    {path:'cad/b.cadpad',description:'B',builders:[{id:'$native',label:'B',available:true,reason:'',line:1}],diagnostic:null},
  ];
  await act(async()=>{harness.fileWatch.onmessage({kind:'changed'});});
  await flush(40);

  assert.ok(document.body.textContent.includes('b.cadpad'),'Newly created file appears in Explorer');
  assert.equal(folderBtn().getAttribute('aria-expanded'),'true','Expanded folder state is preserved');
});
