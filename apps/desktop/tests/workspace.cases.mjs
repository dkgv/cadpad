// CPU-only React interaction checks. No browser, WebGL, native app or provider.
// Each workspace-N.test.mjs runs every sixth test of this file in its own process.
// Import this file without ?shard to run all of them.
import nodeTest,{after,before,beforeEach,afterEach} from 'node:test';
import strictAssert,{AssertionError} from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {fileURLToPath,pathToFileURL} from 'node:url';
import path from 'node:path';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import React,{act} from 'react';

// assert formats failures with customInspect disabled, so a failing equal() on a jsdom node
// walks the entire DOM/window graph and can consume tens of GB. Report nodes as short HTML instead.
const brief=value=>dom&&value instanceof dom.window.Node?`<${value.nodeName.toLowerCase()}> ${(value.outerHTML??value.textContent??'').slice(0,300)}`:value;
const assert=new Proxy(strictAssert,{get(target,key){
  if(!['equal','strictEqual','notEqual','notStrictEqual'].includes(key))return target[key];
  const want=!key.startsWith('not');
  return function guarded(actual,expected,message){if(Object.is(actual,expected)!==want)throw new AssertionError({actual:brief(actual),expected:brief(expected),operator:key,message,stackStartFn:guarded});};
}});
const [shard,shards]=(new URL(import.meta.url).searchParams.get('shard')??'1/1').split('/').map(Number);
let registered=0;
const test=(...args)=>{if(registered++%shards===shard-1)nodeTest(...args);};
const repo=fileURLToPath(new URL('../../../',import.meta.url));
let directory,App,Workbench,docking,createRoot,dom,root,harness;
const fixture=()=>({workspace_id:'workspace-1',revision:'r1',name:'Rail assembly',dirty:true,saved_revision:null,external_tracking:false,activity:[],recordings:[],
  files:['model.py','parts/rail.py','parts/carriage.py'],assets:{'bracket.step':'abc123fingerprint'},entry_point:'model.py',
  parameters:{rail_length:{value:200,unit:'mm',minimum:140,maximum:1000,description:'Length of the rail'}},
  model:{parts:['rail','carriage'].map(name=>({id:name,instance_id:name,name,position:[0,0,0],bounds:{min:[0,0,0],max:[200,30,10],size:[200,30,10]},volume:6000,area:1000,mesh:{buffers:{},face_ids:[],edge_ids:[]}})),annotations:[{id:'mounting_spacing',kind:'distance',part:'rail',start:[-60,0,5],end:[60,0,5],value:120,label:'Mount spacing'}]},
  motion:{workspace_id:'workspace-1',revision:'r1',pose_version:0,actor:'local-user',mode:'manipulate',joints:[{id:'slide',kind:'prismatic',unit:'m',coordinate:.05,limits:[0,.15],drivable:true}],poses:{},collision:{clearance_m:.001,ignored_pairs:[]},collision_checked:true}});
const active=element=>!element.closest('[hidden],dialog:not([open])')&&!element.closest('details:not([open])');
const button=text=>[...document.querySelectorAll('button')].find(b=>(b.querySelector('.explorer-part-caption>span')?.textContent||b.textContent).trim()===text&&active(b));
const modelOption=value=>[...document.querySelectorAll('.searchable-select-option')].find(option=>option.dataset.value===value);
async function chooseModel(trigger,value){await click(trigger);const option=modelOption(value);assert.ok(option,`Expected model option ${value}`);await click(option);}
async function click(element){assert.ok(element,'Expected control to exist');await act(async()=>{element.click();await new Promise(resolve=>setTimeout(resolve,5));});}
async function doubleClick(element){
  assert.ok(element,'Expected control to exist');
  for(const detail of [1,2])await act(async()=>{element.dispatchEvent(new dom.window.MouseEvent('click',{detail,bubbles:true,cancelable:true}));await new Promise(resolve=>setTimeout(resolve,5));});
}
async function expandModelFolders(...names){
  let parent=document.querySelector('[aria-label="Indexed models"]');
  for(const name of names){
    const summary=[...parent.querySelectorAll(':scope > ul > li > details > summary')].find(item=>item.textContent===name);
    assert.ok(summary,`Expected model folder ${name}`);
    parent=summary.parentElement;
    if(!parent.open)await click(summary);
  }
}
const motionIcon={Requirements:'tab-tests'};
async function chooseMotionTask(title){const icon=document.getElementById(motionIcon[title]);if(icon.getAttribute('aria-expanded')!=='true')await click(icon);}
async function openMotion(){const panel=document.getElementById('panel-motion');if(panel.hidden)await chooseMotionTask(panel.getAttribute('aria-label'));}
async function flush(ms=5){await act(async()=>{await new Promise(resolve=>setTimeout(resolve,ms));});}
async function setValue(element,value,event='input'){
  await act(async()=>{
    if(element.getAttribute('contenteditable')==='true'){
      // Contenteditable editors (requirements and assistant composer): clear when empty or plain text, keep chips when appending.
      if(!value||!element.querySelector('.req-chip'))element.replaceChildren();
      if(value){
        const node=dom.window.document.createTextNode(value);element.append(node);
        const range=dom.window.document.createRange();range.setStart(node,value.length);range.collapse(true);
        dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
      }
      element.dispatchEvent(new dom.window.Event('input',{bubbles:true}));await new Promise(resolve=>setTimeout(resolve,10));return;
    }
    const proto=element instanceof dom.window.HTMLTextAreaElement?dom.window.HTMLTextAreaElement.prototype:element instanceof dom.window.HTMLSelectElement?dom.window.HTMLSelectElement.prototype:dom.window.HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto,'value').set.call(element,value);
    element.dispatchEvent(new dom.window.Event(event,{bubbles:true}));await new Promise(resolve=>setTimeout(resolve,10));
  });
}

before(async()=>{
  await mkdir(path.join(repo,'target'),{recursive:true});directory=await mkdtemp(path.join(repo,'target/ui-tests-'));
  const result=await build({stdin:{contents:`export {App} from './app';export {Workbench} from './workbench';export * from './dock-layout';export {buildErrorInfo} from './build-diagnostics';export {dockEdgeAt} from './dock-drag';export {resetSourceCatalogCache} from './source-catalog';export {resetProjectFileWatches} from './project-files';export {showDeletionNote} from './deleted-models';export {replacementModel,modelFileKey} from './replacement-model';export {meshBytes,trackMesh,noteMeshBytes,reclaimHiddenMeshes,resetMeshResidency,MESH_RESIDENT_BUDGET} from './mesh-residency';`,resolveDir:path.join(repo,'apps/desktop/src'),loader:'tsx'},bundle:true,platform:'node',format:'esm',jsx:'automatic',write:false,loader:{'.css':'empty'},external:['react','react/jsx-runtime','react-dom'],plugins:[{
    name:'isolated-native-and-webgl',setup(builder){
      builder.onResolve({filter:/^(@cadpad\/viewer(?:\/stl-preview)?|@tauri-apps\/api\/core)$/},args=>({path:args.path,namespace:'harness'}));
      builder.onLoad({filter:/.*/,namespace:'harness'},args=>({loader:'js',resolveDir:repo,contents:args.path.startsWith('@tauri')?
        `export class Channel{id=globalThis.__cadpadNextChannel=(globalThis.__cadpadNextChannel||0)+1;onmessage=null;} export const invoke=(...args)=>globalThis.__cadpadUiHarness.invoke(...args);`:
        args.path.endsWith('/stl-preview')?
        `export function stlPreviewViewport(container,onFrame){return {add(chunk){(globalThis.__cadpadUiHarness.previewChunks??=[]).push(chunk.byteLength);onFrame();},dispose(){globalThis.__cadpadUiHarness.previewDisposed=true;}};}`:
        `export {sceneEntity,sameEntity,referenceLetter} from ${JSON.stringify(path.join(repo,'packages/viewer/src/entities.ts'))};
         export {selectedAnchor,selectedCircle} from ${JSON.stringify(path.join(repo,'packages/viewer/src/references.ts'))};
         export {dimensionText} from ${JSON.stringify(path.join(repo,'packages/viewer/src/dimension-display.ts'))};
         export {diffSurfaces} from ${JSON.stringify(path.join(repo,'packages/viewer/src/review-diff.ts'))};
         export const modelDimensions=model=>model.annotations||[];
         export {MOUNT_COLORS} from ${JSON.stringify(path.join(repo,'packages/viewer/src/mount-overlay.ts'))};
         export class CadViewport{constructor(container,onSelect,onAnnotation,onGraphics){const host=globalThis.__cadpadUiHarness;host.constructions=(host.constructions||0)+1;(host.viewports??=[]).push(this);if(host.startupFailures){host.startupFailures--;throw new Error('Synthetic WebGL initialization failure');}globalThis.__cadpadUiHarness.graphics=state=>{if(state==='lost'){this.presented=null;this.cancelLoad();}onGraphics(state);};this.onSelect=onSelect;this.hidden=new Set();this.selection=null;globalThis.__cadpadUiHarness.viewport=this;globalThis.__cadpadUiHarness.select=entity=>{this.selection=entity;onSelect(entity);};globalThis.__cadpadUiHarness.annotation=onAnnotation;}
           async load(...args){const sequence=this.sequence=(this.sequence||0)+1;this.call('load',...args);await globalThis.__cadpadUiHarness.load?.(...args);if(sequence===this.sequence){if(!args[0].parts.length||!this.sceneState(args[3],args[1])){this.hidden.clear();this.selection=null;this.onSelect(null,'replacement');}this.logical=args[0].parts.length?{workspace:args[3],revision:args[1]}:null;this.presented=this.logical;}}
           showsWorkspace(workspace){return this.presented?.workspace===workspace;} setRebuilding(active){this.rebuilding=active;} keepCameraOnNextLoad(keep=true){this.keepCamera=keep;this.call('keepCamera',keep);}
           hasScene(workspace,revision){return this.presented?.workspace===workspace&&this.presented?.revision===revision;} sceneState(workspace,revision){return this.logical?.workspace===workspace&&this.logical?.revision===revision?{hidden:[...this.hidden],selection:this.selection}:null;} cancelLoad(){this.sequence=(this.sequence||0)+1;} suspend(){this.cancelLoad();this.presented=null;this.call('suspend');} call(name,...args){globalThis.__cadpadUiHarness.viewer.push([name,...args]);}
           setStatusContainer(...a){this.call('statusContainer',...a);} setLengthUnit(...a){this.call('lengthUnit',...a);} setGrid(...a){this.call('grid',...a);} setDimensions(...a){this.call('dimensions',...a);} setRuler(...a){this.call('ruler',...a);} dismissRuler(){return false;} setTransparent(...a){this.call('transparent',...a);} redraw(){this.call('redraw');} setMotion(...a){} setSelectionMode(...a){this.call('selectionMode',...a);} setFillSelection(...a){this.call('fillSelection',...a);} setManipulation(...a){this.call('manipulation',...a);} setReview(diff){this.review=diff;this.call('review',diff);} dispose(){this.cancelLoad();this.presented=null;this.logical=null;this.call('dispose');}
           beginFacePicking(faces,pick,mode='face'){this.facePickMode=mode;this.faceBadges=faces;const click=(entity,keepPicking=false)=>{const picked=pick(entity,keepPicking);if(this.pickFace===click)this.faceBadges=picked;};this.pickFace=click;return ()=>{this.pickFace=null;this.faceBadges=[];};}
           showMotion(plan,time){this.call('motion',plan,time);}
           setCallouts(callouts,options){this.call('callouts',callouts,options);return [];}
           selectEntity(entity){this.selection=entity;this.call('selectEntity',entity);} setReferences(...a){this.references=a[0];this.referenceLabels=a[2];this.call('references',...a);} select(...a){this.selection=a[0]?{revision:this.presented?.revision,instance_id:a[0],entity_id:'part:0'}:null;this.call('select',...a);} setVisible(...a){a[1]?this.hidden.delete(a[0]):this.hidden.add(a[0]);this.call('visible',...a);} view(...a){this.call('view',...a);} cameraQuaternion(){return [0,0,0,1];} capture(){globalThis.__cadpadUiHarness.captureCalls=(globalThis.__cadpadUiHarness.captureCalls||0)+1;const drawn=globalThis.__cadpadUiHarness.capture?.(this);if(drawn)return drawn;throw new Error('Unexpected fixture capture');} resetView(){this.call('fit');} setAdvancedTools(...a){this.call('advanced',...a);} previewCoordinate(...a){this.call('preview',...a);}
         }`}));
    }
  }]});
  const file=path.join(directory,'app.mjs');await writeFile(file,result.outputFiles[0].text);
  // React DOM feature detection must run after the DOM has been installed.
  dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
  // jsdom names no platform. These tests describe the app on macOS, or on the one given here.
  Object.defineProperty(dom.window.navigator,'platform',{value:process.env.CADPAD_TEST_PLATFORM??'MacIntel',configurable:true});
  for(const key of ['window','document','HTMLElement','HTMLDialogElement','Node','Event','CustomEvent','MouseEvent','MutationObserver','navigator','localStorage'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true,writable:true});
  if(!dom.window.Element.prototype.scrollIntoView)dom.window.Element.prototype.scrollIntoView=function(){};
  globalThis.ResizeObserver=class{observe(){} unobserve(){} disconnect(){}};
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  globalThis.requestAnimationFrame=callback=>setTimeout(()=>callback(performance.now()),1);globalThis.cancelAnimationFrame=clearTimeout;
  dom.window.HTMLDialogElement.prototype.showModal=function(){
    if(!this.isConnected)throw new dom.window.DOMException('Element is not connected.','InvalidStateError');
    this.open=true;
  };
  dom.window.HTMLDialogElement.prototype.close=function(){this.open=false;this.dispatchEvent(new dom.window.Event('close'));};
  ({createRoot}=await import('react-dom/client'));(docking=await import(pathToFileURL(file).href),{App,Workbench}=docking);
});
beforeEach(async()=>{
  localStorage.clear();
  // Preferences read once at load, such as shortcuts, reread storage on this event.
  dom.window.dispatchEvent(new dom.window.StorageEvent('storage',{key:null}));
  docking.resetSourceCatalogCache?.();
  const project=fixture();harness={viewer:[],calls:[],project,async invoke(command,args){
    this.calls.push([command,args]);
    this.streams??=new Map();
    if(['connect_activity','connect_motion','connect_agent','connect_view'].includes(command))this.streams.set(args.channel.id,args.channel);
    if(command==='disconnect_stream'){this.streams.delete(args.subscriptionId);return;}
    if(command==='connect_native_menu'){this.menu=args.channel;return;}
    if(command==='connect_activity'){this.activity=args.channel;return;}
    if(command==='connect_agent'){this.agent=args.channel;return;}
    if(command==='initialize'||command==='project'||command==='save_project')return structuredClone(project);
    if(command==='export')return {name:`cadpad.${args.format.toLowerCase()}`};
    if(command==='read_source')return {path:args.path,source:`# fixture ${args.path}\nwidth = 42\n`,hash:'fixture'};
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    if(command==='agent_conversation')return {messages:[],turn:null};
    if(command==='agent_settings')return {provider:'fixture',model:'test-model',configured:true,credential_storage:'fixture'};
    if(command==='mcp_settings')return {config:{},bridge_installed:true,sessions:[]};
    if(command==='requirements')return {catalog:'fixture-catalog',requirements:[],run:null};
    if(command==='motion')return structuredClone(project.motion);
    if(command==='inspect')return {revision:'r1',pose_version:0,entities:[{reference:args.args.entities[0],kind:'part',volume:6000,area:1000,bounds:{size:[200,30,10]}}]};
    if(command==='joint_coordinate')return {snapshot:{...project.motion,pose_version:1,joints:[{...project.motion.joints[0],coordinate:args.request.coordinate}]}};
    if(command==='agent_start')return {id:'turn-1',workspace_id:project.workspace_id,state:'succeeded',text:'Done',activity:'Ready',artifacts:[]};
    if(command==='connect_view'){this.view=args.channel;return 'view-token';}
    // The backend's ModelRef denies unknown fields: only entry and builder may be sent.
    if(command==='find_model_face'&&args.model&&Object.keys(args.model).some(key=>key!=='entry'&&key!=='builder'))throw `invalid args \`model\` for command \`find_model_face\`: unknown field`;
    if(command==='find_model_face')return {fit:'exact',face:{face:`${args.entity.instance_id}.${args.entity.entity_id.replace(':','_')}`}};
    if(command==='model_history')return [];
    if(command==='cloud_history')return [];
    return {id:'job-1',state:'succeeded',diagnostics:{}};
  }};globalThis.__cadpadUiHarness=harness;
  root=createRoot(document.getElementById('root'));await act(async()=>{root.render(React.createElement(App));});await flush();
  const objects=[...document.querySelectorAll('.sidebar-section-heading button')].find(button=>button.textContent==='Parts');
  if(objects)await click(objects);
});
afterEach(async()=>{
  await flush();
  await act(async()=>root.unmount());
  docking?.resetMeshResidency?.();
  docking?.resetProjectFileWatches?.();
  docking?.showDeletionNote?.(null);
  harness.viewer.length=0;harness.calls.length=0;harness.viewports=[];
  globalThis.__cadpadUiHarness=harness;
});
after(async()=>{dom?.window.close();await rm(directory,{recursive:true,force:true});delete globalThis.__cadpadUiHarness;});

test('Explorer shows project parts without exposing project files',async()=>{
  const panel=document.getElementById('panel-model');
  assert.equal(panel.getAttribute('aria-label'),'Explorer');
  assert.ok(!panel.querySelector('.explorer-project'),'Explorer does not repeat the document title');
  assert.doesNotMatch(panel.textContent,/Rail assembly/);
  assert.equal(panel.querySelector('.explorer-parts').closest('.sidebar-section').querySelector('.sidebar-section-heading button').textContent,'Parts');
  assert.equal(panel.querySelector('.explorer-parts').closest('details'),null,'loaded objects are not nested under an In canvas group');
  assert.doesNotMatch(panel.textContent,/model\.py|rail\.py|# fixture|Source/);
  assert.doesNotMatch(panel.textContent,/bracket\.step/);
  assert.equal(panel.querySelectorAll('.part-row').length,2);
  assert.ok([...panel.querySelectorAll('.sidebar-section-heading button')].some(button=>button.textContent==='Parameters'));
  assert.deepEqual([...panel.querySelectorAll('.sidebar-section-heading button[aria-expanded]')].map(button=>button.textContent),['Models','Parts','Parameters']);
  assert.equal(harness.calls.some(([name])=>name==='project_meshes'),false);
  const search=panel.querySelector('[aria-label="Search Explorer"]');
  await setValue(search,'carriage');
  assert.equal(panel.querySelectorAll('.part-row').length,1);
  await click(panel.querySelector('.part-select'));
  assert.ok(harness.viewer.some(([name,id])=>name==='select'&&id==='carriage'));
  const row=panel.querySelector('.part-select');
  assert.equal(row.getAttribute('aria-pressed'),'true');
  await click(row);
  assert.equal(harness.viewport.selection,null);
  assert.equal(row.getAttribute('aria-pressed'),'false');
  await act(async()=>harness.select({revision:'r1',instance_id:'carriage',entity_id:'face:1'}));
  assert.equal(row.getAttribute('aria-pressed'),'true');
  assert.ok(panel.querySelector('[aria-label="Geometry inspector"]'));
  await act(async()=>harness.select(null));
  assert.equal(panel.querySelector('[aria-label="Geometry inspector"]'),null);
  assert.equal(row.getAttribute('aria-pressed'),'false');
  await act(async()=>harness.select({revision:'r1',instance_id:'rail',entity_id:'face:2'}));
  await act(async()=>row.dispatchEvent(new window.MouseEvent('click',{bubbles:true,shiftKey:true})));
  assert.equal(harness.viewport.selection.instance_id,'carriage');
  await click(row);
  assert.equal(harness.viewport.selection.entity_id,'face:2');
  assert.equal(row.getAttribute('aria-pressed'),'false');
  await setValue(search,'not a part');
  assert.match(panel.textContent,/No matching parts/);
  await setValue(search,'');
  assert.equal(panel.querySelectorAll('.part-row').length,2);
  assert.equal(harness.calls.some(([name])=>name==='read_source'),false);
});
test('model inspector preserves part selection, exact properties and visibility actions',async()=>{
  assert.ok(harness.viewer.some(call=>call[0]==='load'&&call[2]===harness.project.revision&&call[4]===harness.project.workspace_id),'revision-byte reuse must receive the current workspace scope');
  assert.equal(document.getElementById('panel-model').hidden,false);
  await click(button('rail'));await flush(180);
  assert.ok(harness.viewer.some(call=>call[0]==='select'&&call[1]==='rail'));
  assert.ok(document.querySelector('[aria-label="Geometry inspector"]').closest('.sidebar-section'));
  assert.deepEqual([...document.querySelectorAll('.inspect-dimensions dt')].map(node=>node.textContent),['Width','Depth','Height']);
  assert.match(document.querySelector('.inspect-measurements').textContent,/6[,.]000/);
  assert.equal(document.querySelector('.technical-details'),null);
  await click(document.querySelector('[aria-label="Hide rail"]'));
  assert.ok(harness.viewer.some(call=>call[0]==='visible'&&call[1]==='rail'&&call[2]===false));
  assert.ok(document.querySelector('[aria-label="Show rail"]'));
});
test('view cube faces, edges and corners select all 26 camera directions',async()=>{
  const cube=document.querySelector('.view-cube');
  const targets=[...cube.querySelectorAll('.view-cube-target')];
  assert.equal(targets.length,54,'Each face has a center, four edges and four corners');
  const axes=cube.querySelector('.view-cube-axes');
  assert.equal(axes.getAttribute('aria-hidden'),'true');
  assert.deepEqual([...cube.querySelectorAll('.view-cube-axis-label')].map(label=>label.textContent),['x','y','z']);
  assert.equal(axes.querySelector('button'),null);
  assert.match(axes.style.transform,/cube-half/);
  const distinct=new Map(targets.map(target=>[target.getAttribute('aria-label'),target]));
  assert.equal(distinct.size,26);
  await click(distinct.get('Front view'));
  assert.equal(harness.viewer.findLast(([name])=>name==='view')[1],'front');
  await click(distinct.get('Top Front Right view'));
  assert.deepEqual(harness.viewer.findLast(([name])=>name==='view')[1],[1,-1,1]);
  await click(distinct.get('Bottom Back Left view'));
  assert.deepEqual(harness.viewer.findLast(([name])=>name==='view')[1],[-1,1,-1]);
  await click(distinct.get('Top Right view'));
  assert.deepEqual(harness.viewer.findLast(([name])=>name==='view')[1],[1,0,1]);
  await click(document.querySelector('[aria-label="Fit model in view"]'));
  assert.ok(harness.viewer.some(([name])=>name==='fit'));
});
test('the toolbar toggle and the menu bar set what a click picks',async()=>{
  assert.equal(document.querySelector('.viewport-tools select'),null);
  assert.equal(button('File'),undefined);
  const picked=()=>[...document.querySelectorAll('[aria-label="Selection kind"] [aria-checked=true]')].map(item=>item.textContent);
  assert.deepEqual(picked(),['Faces']);
  await click(button('Edges'));
  assert.deepEqual(picked(),['Edges']);
  assert.ok(harness.viewer.some(call=>call[0]==='selectionMode'&&call[1]==='edge'));
  await act(async()=>document.querySelector('[aria-label="Selection kind"] [aria-checked=true]').dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true,cancelable:true})));
  assert.deepEqual(picked(),['Objects']);
  assert.equal(document.activeElement.textContent,'Objects');
  await act(async()=>harness.menu.onmessage('select-face'));
  assert.deepEqual(picked(),['Faces']);
  await act(async()=>harness.menu.onmessage('select-part'));
  assert.deepEqual(picked(),['Objects']);
  await click(button('Dimensions'));
  await act(async()=>harness.menu.onmessage('scope-all'));
  assert.ok(harness.viewer.some(([name,visible,scope])=>name==='dimensions'&&visible&&scope==='all'));
  const status=harness.calls.findLast(([name])=>name==='update_native_menu')[1].status;
  assert.equal(status.selection_mode,'part');
  assert.equal(status.dimension_scope,'all');
});
test('chain is available for faces and for a continuous edge',async()=>{
  const chain=()=>button('Chain');
  assert.ok(chain(),'Chain is available while picking faces');
  assert.match(chain().title,/face/);
  await click(chain());
  assert.equal(chain().getAttribute('aria-pressed'),'true');
  assert.ok(harness.viewer.some(([name,enabled])=>name==='fillSelection'&&enabled===true));
  await act(async()=>harness.menu.onmessage('select-edge'));
  assert.ok(chain(),'Chain stays available while picking edges');
  assert.match(chain().title,/continuous edge/);
  assert.equal(chain().getAttribute('aria-pressed'),'true');
  const status=harness.calls.findLast(([name])=>name==='update_native_menu')[1].status;
  assert.equal(status.selection_mode,'edge');
  assert.equal(status.fill_selection,true);
  await act(async()=>harness.menu.onmessage('select-part'));
  assert.equal(chain(),undefined,'Chain does not apply to whole objects');
});
test('dimension overlays toggle without a Measure inspector',async()=>{
  assert.equal(document.getElementById('tab-measure'),null);
  assert.equal(document.getElementById('panel-measure'),null);
  await click(button('Dimensions'));
  assert.ok(harness.viewer.some(call=>call[0]==='dimensions'&&call[1]===true));
  assert.equal(document.getElementById('panel-model').hidden,false);
  await click(button('Edges'));
  assert.ok(harness.viewer.some(call=>call[0]==='selectionMode'&&call[1]==='edge'));
  await act(async()=>harness.view.onmessage({id:'dimension-request',workspace_id:'workspace-1',revision:'r1',command:'dimensions',arguments:{visible:false,scope:'pinned'}}));
  assert.deepEqual(harness.calls.find(([name,args])=>name==='complete_view'&&args.requestId==='dimension-request')[1],{
    token:'view-token',requestId:'dimension-request',reply:{data:{workspace_id:'workspace-1',revision:'r1',visible:false,scope:'pinned'}}
  });
  assert.ok(harness.viewer.some(call=>call[0]==='dimensions'&&call[1]===false&&call[2]==='pinned'));
});
test('ruler toggles on the canvas toolbar',async()=>{
  const ruler=button('Ruler');
  assert.equal(ruler.getAttribute('aria-pressed'),'false');
  assert.match(ruler.getAttribute('title'),/two faces/);
  assert.match(ruler.getAttribute('title'),/nearby edge/);
  await click(ruler);
  assert.equal(ruler.getAttribute('aria-pressed'),'true');
  assert.ok(harness.viewer.some(([name,enabled])=>name==='ruler'&&enabled===true));
  await click(ruler);
  assert.equal(ruler.getAttribute('aria-pressed'),'false');
  assert.ok(harness.viewer.some(([name,enabled])=>name==='ruler'&&enabled===false));
});
test('xray mode sits next to the grid with a vertical divider and toggles transparency',async()=>{
  const seeThrough=button('Xray');
  assert.ok(seeThrough);
  assert.equal(seeThrough.getAttribute('aria-pressed'),'false');
  assert.equal(seeThrough.previousElementSibling?.className,'tool-divider');
  assert.equal(seeThrough.previousElementSibling?.previousElementSibling,button('Grid'));
  await click(seeThrough);
  assert.equal(seeThrough.getAttribute('aria-pressed'),'true');
  assert.ok(harness.viewer.some(([name,enabled])=>name==='transparent'&&enabled===true));
  await click(seeThrough);
  assert.equal(seeThrough.getAttribute('aria-pressed'),'false');
  assert.ok(harness.viewer.some(([name,enabled])=>name==='transparent'&&enabled===false));
});
test('a viewport redraw re-presents the scene and re-checks files changed on disk',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;harness.project.saved_revision='r1';
  let checks=0;
  harness.invoke=async(command,args)=>{
    if(command==='check_external'){checks++;return {changed:false,fingerprint:'same',changes:{}};}
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
  const before=checks,redraws=harness.viewer.filter(([name])=>name==='redraw').length;
  await act(async()=>harness.view.onmessage({id:'redraw-request',workspace_id:'workspace-1',revision:'r1',command:'redraw',arguments:{}}));await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='redraw').length,redraws+1);
  assert.ok(checks>before,'The redraw also asks the app to look for external edits');
  assert.deepEqual(harness.calls.find(([name,args])=>name==='complete_view'&&args.requestId==='redraw-request')[1],{
    token:'view-token',requestId:'redraw-request',reply:{data:{workspace_id:'workspace-1',revision:'r1'}}
  });
});
test('Assistant remains visible while Explorer and tools share the left sidebar',async()=>{
  const assistant=document.querySelector('.assistant-panel');
  const composer=document.querySelector('.prompt-form');
  const model=document.getElementById('panel-model'),motion=document.getElementById('panel-motion');
  assert.equal(assistant.contains(model),false);assert.equal(assistant.contains(motion),false);
  assert.equal(composer.hidden,false);assert.equal(model.hidden,false);assert.equal(motion.hidden,true);
  assert.ok(model.closest('.workbench'));assert.ok(motion.closest('.workbench-body'));assert.equal(motion.closest('.canvas-stack'),null);
  await setValue(document.getElementById('model-prompt'),'Keep this idea for later');
  await openMotion();await chooseMotionTask('Requirements');
  assert.equal(model.hidden,true);assert.equal(composer.hidden,false);
  assert.equal(motion.hidden,false);
  await click(document.querySelector('[aria-label="Close motion panel"]'));
  assert.equal(motion.hidden,true);assert.equal(document.activeElement.id,'tab-tests');
  await openMotion();
  await act(async()=>harness.select({revision:'r1',instance_id:'rail',entity_id:'part:0'}));
  assert.equal(model.hidden,true,'Selecting geometry keeps the active tool sidebar visible');
  assert.equal(document.getElementById('model-prompt').textContent,'Keep this idea for later');
  assert.equal(harness.calls.some(([name])=>name==='joint_coordinate'||name==='simulation'),false);
  assert.equal(harness.viewer.some(([name])=>name==='dispose'),false);
});
test('new requirement accepts free text and sends the user requirement to the agent',async()=>{
  await openMotion();await chooseMotionTask('Requirements');
  assert.match(document.querySelector('#test-existing-body .test-empty').textContent,/No requirements yet/);
  assert.equal(document.querySelector('.requirements .panel-hint'),null);
  assert.equal(document.querySelector('.test-simulation-limits'),null);
  assert.equal(document.querySelector('#panel-motion .motion-state'),null);
  await click(document.querySelector('button[aria-label="New requirement"]'));
  assert.equal(button('Prepare requirement').disabled,true);
  await setValue(document.getElementById('test-intent'),'The cam must lift the follower at least 8 mm without losing contact.');
  await click(button('Prepare requirement'));
  assert.equal(document.getElementById('panel-assistant').hidden,false);
  const prompt=harness.calls.findLast(([name])=>name==='agent_start')[1].prompt;
  assert.match(prompt,/Create a requirement/);
  assert.match(prompt,/The cam must lift the follower at least 8 mm without losing contact\./);
  assert.match(prompt,/draft_requirement/);
  assert.match(prompt,/Never invent numbers/);
  assert.match(prompt,/Do not run it and do not approve it/);
  // The chat shows only what the user wrote; the instructions stay out of view.
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].display,'The cam must lift the follower at least 8 mm without losing contact.');
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].origin,'requirement');
  const shown=[...document.querySelectorAll('.chat-message.user p')].map(node=>node.textContent).join('\n');
  assert.doesNotMatch(shown,/draft_requirement/);
  assert.equal(harness.calls.some(([name,args])=>name==='requirements'&&args.request?.command?.action==='start_run'),false);
});
test('free-text requirements put lettered canvas faces in the text and preserve the Assistant selection',async()=>{
  const unrelated={revision:'r1',instance_id:'rail',entity_id:'part:0'};
  await act(async()=>harness.select(unrelated));
  await openMotion();await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="New requirement"]'));
  const editor=document.getElementById('test-intent');
  await setValue(editor,'The face must stay clear of the rail.');
  editor.focus();
  const selection=window.getSelection();
  selection.collapse(editor.firstChild,8);
  await click(document.querySelector('.rq-pick-faces'));
  assert.equal(active(editor),false);
  const first={revision:'r1',instance_id:'rail',entity_id:'face:0'};
  const second={revision:'r1',instance_id:'carriage',entity_id:'face:2'};
  await act(async()=>{harness.viewport.pickFace(first,true);harness.viewport.pickFace(second,true);});
  // Canvas badges carry the same letters as the Assistant's references.
  assert.deepEqual(harness.viewport.faceBadges,[{entity:first,label:'A'},{entity:second,label:'B'}]);
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',cancelable:true})));
  assert.equal(harness.viewport.pickFace,null);
  assert.equal(document.activeElement,editor);
  // The faces sit in the text where the caret was, not in a list beside it.
  const chips=()=>[...editor.querySelectorAll('.req-face-chip')].map(chip=>`${chip.dataset.face}:${chip.dataset.label}`);
  assert.deepEqual(chips(),['A:rail','B:carriage']);
  assert.equal(editor.textContent,'The face AFace on rail BFace on carriage must stay clear of the rail.');
  assert.equal(document.querySelector('.rq-face-list'),null);
  // Deleting a chip from the text drops its face.
  await act(async()=>{editor.querySelector('[data-face="A"]').remove();editor.dispatchEvent(new dom.window.Event('input',{bubbles:true}));});
  selection.selectAllChildren(editor);selection.collapseToEnd();
  await click(document.querySelector('.rq-pick-faces'));
  assert.deepEqual(harness.viewport.faceBadges,[{entity:second,label:'B'}]);
  const third={revision:'r1',instance_id:'rail',entity_id:'face:3'};
  await act(async()=>harness.viewport.pickFace(third));
  assert.equal(active(editor),true,'a plain click returns to the editor without Done');
  assert.equal(document.activeElement,editor);
  assert.deepEqual(chips(),['B:carriage','A:rail']);
  await click(button('Prepare requirement'));
  const request=harness.calls.findLast(([name])=>name==='agent_start')[1];
  // Sent in text order and lettered again from A, as the chat letters its references.
  assert.match(request.display,/^The face\s+@\[carriage\]\(face:A(?:=[^)]+)?\) must stay clear of the rail\. ?@\[rail\]\(face:B(?:=[^)]+)?\)/);
  assert.deepEqual(request.references,[{...second,workspace_id:'workspace-1'},{...third,workspace_id:'workspace-1'}]);
  assert.match(request.prompt,/\nA \(on [^)]*\) = .*"entity_id":"face:2"/);
  assert.match(request.prompt,/\nB \(on [^)]*\) = .*"entity_id":"face:3"/);
  assert.deepEqual(harness.viewport.selection,unrelated);
  assert.equal(harness.viewport.facePickMode,'face');
});
test('requirement picking appends after the sentence when the editor has no caret',async()=>{
  await openMotion();await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="New requirement"]'));
  const editor=document.getElementById('test-intent');
  await setValue(editor,'The screw sits between');
  document.querySelector('.rq-pick-faces').focus();
  window.getSelection().removeAllRanges();
  await click(document.querySelector('.rq-pick-faces'));
  await act(async()=>harness.viewport.pickFace({revision:'r1',instance_id:'rail',entity_id:'face:0'}));
  assert.match(editor.textContent,/^The screw sits between AFace on rail/);
});
test('requirement picking uses the kind chosen beside the pick button',async()=>{
  await openMotion();await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="New requirement"]'));
  await setValue(document.getElementById('test-intent'),'The picked edge must stay clear of the rail.');
  await click(document.querySelector('.rq-pick-kind'));
  await click([...document.querySelectorAll('.rq-pick-menu button')].find(item=>item.textContent==='Pick Edges'));
  assert.equal(document.querySelector('.rq-pick-kind').getAttribute('aria-expanded'),'false');
  assert.equal(document.querySelector('.rq-pick-kind').textContent,'Pick edges');
  await click(document.querySelector('.rq-pick-faces'));
  assert.equal(harness.viewport.facePickMode,'edge');
  const edge={revision:'r1',instance_id:'rail',entity_id:'edge:1'};
  await act(async()=>harness.viewport.pickFace(edge));
  assert.match(document.getElementById('test-intent').textContent,/Edge on rail/);
  assert.doesNotMatch(document.getElementById('test-intent').textContent,/Face/);
  await click(button('Prepare requirement'));
  const request=harness.calls.findLast(([name])=>name==='agent_start')[1];
  assert.deepEqual(request.references,[{...edge,workspace_id:'workspace-1'}]);
  assert.equal(harness.calls.some(([name])=>name==='find_model_face'),false);
  assert.match(request.prompt,/Assign its letter only to the relationship that uses it/);
  assert.match(request.prompt,/"entity_id":"edge:1"/);
});
test('new requirement for a standalone file model omits $file from target and mentions',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[
      {path:'cad/carriage.stl',builders:[{id:'$file',label:'carriage.stl',kind:'model_file',available:true,line:1}]},
      {path:'mount.py',builders:[{id:'frame',label:'frame',kind:'part',available:true,line:1}]},
    ]};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="New requirement"]'));
  await setValue(document.getElementById('test-intent'),'@[carriage.stl](cad/carriage.stl#$file) must attach to @[frame](mount.py#frame)');
  await click(button('Prepare requirement'));
  const prompt=harness.calls.findLast(([name])=>name==='agent_start')[1].prompt;
  assert.match(prompt,/Create a requirement for the project model cad\/carriage\.stl with draft_requirement/);
  assert.match(prompt,/cad\/carriage\.stl; frame in mount\.py\./);
  assert.doesNotMatch(prompt,/\$file in /);
});
test('pending requirement shows its description with chips and live status instead of a generic placeholder',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[
      {path:'cad/carriage.stl',builders:[{id:'$file',label:'carriage.stl',kind:'model_file',available:true,line:1}]},
      {path:'mount.py',builders:[{id:'frame',label:'frame',kind:'part',available:true,line:1}]},
    ]};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  const drafts=document.querySelector('.rq-drafts');
  assert.equal(drafts.querySelector('.test-section-count').textContent,'0');
  assert.match(drafts.querySelector('#rq-drafts-body').textContent,/No drafts yet/);
  await click(document.querySelector('button[aria-label="New requirement"]'));
  await setValue(document.getElementById('test-intent'),'@[carriage.stl](cad/carriage.stl#$file) must attach to @[frame](mount.py#frame)');
  await click(button('Prepare requirement'));await flush();
  assert.equal(document.querySelector('.rq-drafts'),drafts);
  const toggle=drafts.querySelector('[aria-controls="rq-drafts-body"]');
  assert.equal(toggle.querySelector('.test-section-title').textContent,'Drafts');
  assert.equal(toggle.getAttribute('aria-expanded'),'true');
  assert.equal(drafts.querySelector('.test-section-count').textContent,'1');
  const existing=document.getElementById('test-existing-body');
  assert.equal(drafts.nextElementSibling,existing.parentElement);
  assert.equal(existing.parentElement.querySelector('.test-section-count'),null);
  assert.equal(existing.querySelector('.rq-pending'),null);
  const card=drafts.querySelector('.requirement-list > .rq-card.rq-pending');
  assert.ok(card);
  // Chips in a requirement's text preview their model on hover, as in the composer.
  await act(async()=>card.querySelector('.req-chip').dispatchEvent(new dom.window.MouseEvent('mouseover',{bubbles:true})));
  assert.ok(document.querySelector('.req-chip-preview'),'hovering a draft chip opens the thumbnail preview');
  assert.equal(document.querySelector('.req-chip-preview-path')?.textContent,'cad/carriage.stl');
  await act(async()=>card.querySelector('.req-chip').dispatchEvent(new dom.window.MouseEvent('mouseout',{bubbles:true})));
  assert.equal(document.querySelector('.req-chip-preview'),null);
  assert.match(card.textContent,/Preparing checks…|Waiting for your reply/);
  assert.match(card.querySelector('.rq-pending-text')?.textContent??'',/carriage\.stl must attach to frame/);
  assert.equal(card.querySelectorAll('.rq-pending-text .req-chip').length,2);
  await click(toggle);
  assert.equal(toggle.getAttribute('aria-expanded'),'false');
  assert.equal(drafts.querySelector('.rq-pending'),null);
  assert.equal(drafts.querySelector('.test-section-count').textContent,'1');
  assert.equal(document.getElementById('test-existing-body'),existing);
  await click(toggle);
  const reopened=drafts.querySelector('.rq-pending');
  assert.equal(toggle.getAttribute('aria-expanded'),'true');
  assert.equal(reopened.textContent,card.textContent);
  await click(existing.parentElement.querySelector('[aria-controls="test-existing-body"]'));
  assert.equal(document.getElementById('test-existing-body'),null);
  assert.equal(document.querySelector('.rq-drafts .rq-pending'),reopened);
});
test('a saved draft moves from Drafts to Existing after approval',async()=>{
  const name='Bushing seating';
  const draft={
    id:'bushing',name,status:'draft',approval:'draft',text:'The bushing seats in the frame.',
    draft_hash:'draft',draft_hashes:{requirement:'requirement',manifest:'manifest',plan:'plan'},
    diagnostics:[],print:{title:name,sets:[],lines:[{text:'The bushing mounts on the frame.',claim:'seating',inferred:false}],details:[]},
  };
  let requirements=[draft];
  const reply=()=>({catalog:'fixture-catalog',requirements,run:null});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='requirements')return reply();
    if(command==='approve_requirement'){
      assert.equal(args.request.id,draft.id);
      requirements=[{...draft,approval:'approved',status:'pending'}];
      return reply();
    }
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush();
  await openMotion();await chooseMotionTask('Requirements');
  const drafts=document.getElementById('rq-drafts-body');
  const existing=document.getElementById('test-existing-body');
  assert.ok(drafts.querySelector('[aria-label="Requirement Bushing seating"]'));
  assert.doesNotMatch(existing.textContent,/Bushing seating/);
  await click(button('Approve'));await flush();
  assert.match(drafts.textContent,/No drafts yet/);
  assert.match(existing.textContent,/Bushing seating/);
});
test('editing a failed requirement shows it as a pending draft until the assistant saves the new wording',async()=>{
  const name='Beam attaches';
  const approved={
    id:'beam',name,status:'not_met',approval:'approved',text:'The beam attaches to the slab.',
    draft_hash:'v1',draft_hashes:{requirement:'v1',manifest:'m',plan:'p'},diagnostics:[],
    print:{title:name,sets:[],lines:[{text:'Beam bolts to slab.',claim:'c',inferred:false}],details:[]},
    approved:{hashes:{requirement:'v1',manifest:'m',plan:'p'},rendered:'x'},
    last_result:{ran:true,status:'not_met',body:{status:'not_met',primitives:[],claims:[],findings:[]}},
  };
  let requirements=[approved];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='requirements')return {catalog:'fixture-catalog',requirements,run:null};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  const existing=()=>document.getElementById('test-existing-body');
  const drafts=()=>document.getElementById('rq-drafts-body');
  assert.match(existing().textContent,/Beam attaches/);
  await click(document.querySelector('button[aria-label="Edit requirement Beam attaches"]'));
  assert.equal(document.getElementById('rq-setup-title').textContent,'Edit requirement');
  await setValue(document.getElementById('test-intent'),'The beam attaches to the slab with M6 bolts.');
  await click(document.querySelector('.rq-pick-faces'));
  const face={revision:'r1',instance_id:'rail',entity_id:'face:0'};
  await act(async()=>harness.viewport.pickFace(face));
  await click(button('Update checks'));await flush();
  assert.deepEqual(harness.calls.findLast(([name])=>name==='agent_start')[1].references,[{...face,workspace_id:'workspace-1'}]);
  // The failed result is gone: the requirement is back in Drafts as a pending edit.
  assert.doesNotMatch(existing().textContent,/Beam attaches/);
  const pending=drafts().querySelector('.rq-pending');
  assert.ok(pending);
  assert.match(pending.querySelector('.rq-pending-text').textContent,/M6 bolts/);
  assert.equal(drafts().querySelector('[aria-label="Requirement Beam attaches"]'),null);
  // The assistant saved the new draft: the pending card gives way to the review card.
  requirements=[{...approved,status:'needs_review',approval:'edited_since_approval',text:'The beam attaches to the slab with M6 bolts.',draft_hash:'v2'}];
  await flush(2300);
  assert.equal(drafts().querySelector('.rq-pending'),null);
  assert.ok(drafts().querySelector('[aria-label="Requirement Beam attaches"]'));
  assert.doesNotMatch(existing().textContent,/Beam attaches/);
});
test('updating checks keeps the editor open and shows the update is in progress',async()=>{
  const name='Beam attaches';
  const approved={
    id:'beam',name,status:'not_met',approval:'approved',text:'The beam attaches to the slab.',
    draft_hash:'v1',draft_hashes:{requirement:'v1',manifest:'m',plan:'p'},diagnostics:[],
    print:{title:name,sets:[],lines:[{text:'Beam bolts to slab.',claim:'c',inferred:false}],details:[]},
    approved:{hashes:{requirement:'v1',manifest:'m',plan:'p'},rendered:'x'},
    last_result:{ran:true,status:'not_met',body:{status:'not_met',primitives:[],claims:[],findings:[]}},
  };
  let releaseFace,releaseAgent;
  const faceGate=new Promise(resolve=>{releaseFace=resolve;});
  const agentGate=new Promise(resolve=>{releaseAgent=resolve;});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='requirements')return {catalog:'fixture-catalog',requirements:[approved],run:null};
    if(command==='find_model_face'){harness.calls.push([command,args]);await faceGate;return {fit:'exact',face:{face:'rail.face_0'}};}
    if(command==='agent_start'){
      harness.calls.push([command,args]);
      await agentGate;
      return {id:'turn-1',workspace_id:'workspace-1',state:'running',text:'',activity:'Starting',artifacts:[],chat_id:'chat-9'};
    }
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="Edit requirement Beam attaches"]'));
  await setValue(document.getElementById('test-intent'),'The beam attaches to the slab with M6 bolts.');
  await click(document.querySelector('.rq-pick-faces'));
  await act(async()=>harness.viewport.pickFace({revision:'r1',instance_id:'rail',entity_id:'face:0'}));
  await click(button('Update checks'));
  const dialog=()=>document.querySelector('.rq-setup');
  const update=()=>dialog()?.querySelector('.test-composer-actions .primary-button');
  assert.ok(dialog(),'the editor stays open while the picked face is identified');
  assert.equal(update().getAttribute('aria-busy'),'true');
  assert.equal(update().disabled,true);
  assert.match(update().textContent,/Updating checks/);
  assert.ok(update().querySelector('.cloud-spinner'));
  assert.equal(dialog().querySelector('[aria-label="Close requirement setup"]').disabled,true);
  assert.equal([...dialog().querySelectorAll('button')].find(item=>item.textContent==='Cancel').disabled,true);
  assert.equal(harness.calls.some(([name])=>name==='agent_start'),false);
  await act(async()=>{releaseFace();});
  await flush(30);
  assert.equal(update()?.getAttribute('aria-busy'),'true','the button stays busy until the assistant accepts the update');
  assert.ok(harness.calls.some(([name])=>name==='agent_start'));
  await act(async()=>{releaseAgent();});
  await flush();
  assert.equal(dialog(),null);
  assert.match(document.querySelector('.rq-pending')?.textContent??'',/M6 bolts/);
});
test('a failed check update stays in the editor and says why',async()=>{
  const name='Beam attaches';
  const approved={
    id:'beam',name,status:'not_met',approval:'approved',text:'The beam attaches to the slab.',
    draft_hash:'v1',draft_hashes:{requirement:'v1',manifest:'m',plan:'p'},diagnostics:[],
    print:{title:name,sets:[],lines:[{text:'Beam bolts to slab.',claim:'c',inferred:false}],details:[]},
    approved:{hashes:{requirement:'v1',manifest:'m',plan:'p'},rendered:'x'},
    last_result:{ran:true,status:'not_met',body:{status:'not_met',primitives:[],claims:[],findings:[]}},
  };
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='requirements')return {catalog:'fixture-catalog',requirements:[approved],run:null};
    if(command==='find_model_face')throw new Error('mesh unavailable');
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="Edit requirement Beam attaches"]'));
  await setValue(document.getElementById('test-intent'),'The beam attaches to the slab with M6 bolts.');
  await click(document.querySelector('.rq-pick-faces'));
  await act(async()=>harness.viewport.pickFace({revision:'r1',instance_id:'rail',entity_id:'face:0'}));
  await click(button('Update checks'));await flush();
  const dialog=document.querySelector('.rq-setup');
  assert.ok(dialog);
  const update=dialog.querySelector('.test-composer-actions .primary-button');
  assert.equal(update.getAttribute('aria-busy'),null);
  assert.equal(update.textContent.trim(),'Update checks');
  assert.match(dialog.querySelector('[role="alert"]').textContent,/couldn’t identify the picked face/);
  assert.match(dialog.querySelector('[role="alert"]').textContent,/mesh unavailable/);
  assert.equal(harness.calls.some(([name])=>name==='agent_start'),false);
});
test('creating a requirement opens a new conversation instead of reusing the open chat',async()=>{
  let activeId='chat-1';
  const chats=[{id:'chat-1',title:'Earlier chat',created_at:1,updated_at:1,message_count:1}];
  const conversation=()=>({active_chat_id:activeId,chats:structuredClone(chats),messages:activeId==='chat-1'?[{role:'user',text:'Earlier chat'}]:[],turn:null});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='new'&&!chats.some(chat=>chat.id==='chat-2')){activeId='chat-2';chats.push({id:'chat-2',title:'New chat',created_at:2,updated_at:2,message_count:0});}
      return conversation();
    }
    if(command==='agent_conversation')return conversation();
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="New requirement"]'));
  await setValue(document.getElementById('test-intent'),'Keep the door under 90 degrees.');
  await click(button('Prepare requirement'));await flush();
  assert.ok(harness.calls.some(([name,args])=>name==='agent_chat'&&args.action==='new'),'The open chat is not reused');
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].chatId,'chat-2');
});
test('native menus dispatch advanced tools, document actions and independent panels',async()=>{
  assert.equal(document.querySelector('.app-header select'),null,'Document title must use a native menu rather than an HTML dropdown');
  assert.equal(document.querySelector('[aria-label="Switch workspace"]'),null);
  assert.equal(document.querySelector('.document-title')?.tagName,'DIV');
  assert.equal(document.querySelector('.app-header [aria-label="Stop assistant"]'),null,'Assistant Stop belongs in the composer, not the title bar');
  assert.equal(document.querySelector('.app-header .status'),null,'Agent status does not belong in the title bar');
  assert.equal(document.querySelector('.document-title')?.getAttribute('title'),'Model · Rail assembly');
  assert.equal(document.querySelector('.document-name')?.textContent,'Rail assembly');
  const menu=harness.calls.findLast(([name])=>name==='update_native_menu');
  assert.deepEqual(menu[1].status.workspaces,[{id:'workspace-1',name:'Rail assembly',selected:true,running:false}]);
  const before=harness.calls.length;
  await act(async()=>harness.menu.onmessage('workspace:unknown'));
  assert.equal(harness.calls.slice(before).some(([name])=>name==='switch_project'),false,'Stale native menu entries must not open unknown workspaces');
  assert.ok(!document.querySelector('[aria-label="Export model"]'),'Export is available from the native File menu');
  assert.equal(document.querySelector('.native-view'),null,'Canvas View popup duplicates camera controls and the menubar');
  await act(async()=>harness.menu.onmessage('advanced'));
  assert.ok(harness.viewer.some(call=>call[0]==='advanced'&&call[1]===true));
  await act(async()=>harness.menu.onmessage('save'));
  assert.ok(harness.calls.some(([name,args])=>name==='save_project'&&args.workspace==='workspace-1'));
  await act(async()=>harness.menu.onmessage('dimensions'));
  assert.ok(harness.calls.some(([name,args])=>name==='update_native_menu'&&args.status.dimensions===true));
  assert.equal(document.getElementById('panel-model').hidden,false);
  await click(document.getElementById('tab-model'));
  assert.equal(document.getElementById('panel-model').hidden,true);
  await act(async()=>harness.menu.onmessage('panel-motion'));
  assert.equal(document.getElementById('panel-motion').hidden,false);
  assert.equal(document.getElementById('panel-assistant').hidden,false);
  const panels=harness.calls.findLast(([name])=>name==='update_native_menu')[1].status;
  assert.equal(panels.model_browser_open,false);assert.equal(panels.motion_panel_open,true);
  assert.equal(document.querySelector('.file-menu'),null);
});
test('settings and Assistant composer retain agent configuration and sending',async()=>{
  await act(async()=>harness.menu.onmessage('settings'));assert.equal(document.querySelector('dialog').open,true);
  await setValue(document.querySelector('.provider-settings select'),'anthropic_api','change');
  assert.equal(document.querySelector('.provider-settings input').value,'');
  await click(document.querySelector('[aria-label="Close settings"]'));assert.equal(document.querySelector('dialog').open,false);
  await click(document.getElementById('tab-assistant'));
  const prompt=document.getElementById('model-prompt');await act(async()=>prompt.focus());
  assert.equal(document.getElementById('panel-assistant').hidden,false);
  await setValue(prompt,'Make a mounting bracket');
  await act(async()=>document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true})));await flush();
  assert.ok(harness.calls.some(([name,args])=>name==='agent_start'&&args.workspace==='workspace-1'&&args.prompt==='Make a mounting bracket'));
});
test('agent turn time limit can be saved without configuring a provider',async()=>{
  const original=harness.invoke.bind(harness);
  let minutes=10;
  harness.invoke=async(command,args)=>{
    if(command==='agent_settings')return {provider:'codex_cli',model:'',turn_timeout_minutes:minutes,configured:false,credential_storage:'local_cli',bridge_available:false};
    if(command==='set_agent_turn_timeout'){harness.calls.push([command,args]);minutes=args.minutes;return;}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const input=document.querySelector('#settings-panel-agent input[type="number"]');
  assert.equal(input.value,'10');
  assert.equal(button('Save settings').disabled,true);
  await setValue(input,'0');
  await act(async()=>button('Save time limit').click());
  assert.equal(harness.calls.some(([name])=>name==='set_agent_turn_timeout'),false);
  await setValue(input,'25');
  await act(async()=>button('Save time limit').click());await flush();
  assert.deepEqual(harness.calls.findLast(([name])=>name==='set_agent_turn_timeout')[1],{minutes:25});
  assert.equal(button('Save time limit').disabled,true);
  await click(document.querySelector('[aria-label="Close settings"]'));
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(input.value,'25');
});
test('agent settings lists provider models and saves the selected one',async()=>{
  const original=harness.invoke.bind(harness);
  const models=[{id:'gpt-5.6-sol-high',label:'GPT-5.6 Sol High'},{id:'composer-2.5',label:'Composer 2.5'}];
  let modelPreference='';
  harness.invoke=async(command,args)=>{
    if(command==='agent_models')return models;
    if(command==='agent_settings')return {provider:'cursor_cli',backend:'cursor_cli',model:modelPreference,configured:true,credential_storage:'local_cli',bridge_available:true,cli:[{backend:'cursor_cli',installed:true,authenticated:true,detail:'Signed in'}]};
    if(command==='configure_agent'){harness.calls.push([command,args]);modelPreference=args.model;return {provider:'cursor_cli',backend:'cursor_cli',model:modelPreference,configured:true,credential_storage:'local_cli',bridge_available:true};}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(document.querySelector('[aria-label="Assistant model"] .searchable-select-label').textContent,'Cursor CLI default');
  const model=document.querySelector('[aria-label="Model"]');
  await click(model);
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['','gpt-5.6-sol-high','composer-2.5']);
  await click(modelOption('composer-2.5'));
  assert.equal(document.querySelector('.searchable-select-panel'),null);
  assert.equal(model.getAttribute('aria-expanded'),'false');
  await click(button('Save settings'));await flush();
  const saved=harness.calls.findLast(([name])=>name==='configure_agent');
  assert.equal(saved[1].backend,'cursor_cli');
  assert.equal(saved[1].model,'composer-2.5');
  await flush();
  const picker=document.querySelector('[aria-label="Assistant model"]');
  assert.equal(picker.dataset.value,'composer-2.5');
  await chooseModel(picker,'gpt-5.6-sol-high');await flush();
  assert.equal(picker.dataset.value,'gpt-5.6-sol-high');
  assert.deepEqual(harness.calls.findLast(([name])=>name==='configure_agent')[1],{backend:'cursor_cli',model:'gpt-5.6-sol-high',apiKey:null});
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(document.querySelector('[aria-label="Model"]').dataset.value,'gpt-5.6-sol-high');
  await click(document.querySelector('[aria-label="Model"]'));
  await setValue(document.querySelector('.searchable-select-search input'),'gpt-5.6-sol-xhigh');
  await click(modelOption('gpt-5.6-sol-xhigh'));
  await click(button('Save settings'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='configure_agent')[1].model,'gpt-5.6-sol-xhigh');
  assert.equal(picker.dataset.value,'gpt-5.6-sol-xhigh');
});

test('Settings comes first in the assistant picker for every provider and while it works',async()=>{
  const original=harness.invoke.bind(harness);
  let backend='cadpad_cloud',turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_models')return backend==='cadpad_cloud'?[]:[{id:'model-a',label:'Model A'},{id:'model-b',label:'Model B'}];
    if(command==='agent_settings')return {provider:backend,backend,model:backend&&backend!=='cadpad_cloud'?'model-a':'',configured:!!backend,credential_storage:'system_keychain'};
    if(command==='agent_conversation')return {active_chat_id:'c1',chats:[],messages:[],turn};
    return original(command,args);
  };
  const picker=()=>document.querySelector('[aria-label="Assistant model"]');
  const open=async(next,working)=>{
    backend=next;turn=working?{...agentTurn('busy','workspace-1'),chat_id:'c1'}:null;
    await act(async()=>root.unmount());
    root=createRoot(document.getElementById('root'));
    await act(async()=>{root.render(React.createElement(App));});await flush(30);
    if(!document.getElementById('model-prompt'))await click(document.getElementById('tab-assistant'));
    await flush(20);
    assert.ok(![...document.querySelectorAll('.composer-options>button')].some(item=>item.textContent==='Settings'),'Settings is not a button of its own');
    await click(picker());
    assert.equal(document.querySelector('.searchable-select-panel').firstElementChild.textContent,'Settings');
  };
  for(const [next,working,label] of [['cadpad_cloud',false,'Cadpad Cloud'],['openrouter_api',false,'Model A'],['cursor_cli',true,'Model A'],['',false,'Configure assistant']]){
    await open(next,working);
    assert.equal(picker().querySelector('.searchable-select-label').textContent,label);
    assert.equal(!!document.querySelector('.searchable-select-search'),next.includes('_')&&next!=='cadpad_cloud','one choice needs no search');
    if(working){
      await click(modelOption('model-b'));
      assert.equal(harness.calls.some(([name])=>name==='configure_agent'),false,'the model cannot change during a reply');
    }
    await click(document.querySelector('.searchable-select-settings'));
    assert.ok(document.querySelector('.settings-dialog[open]'));
    assert.equal(document.querySelector('.composer .searchable-select-panel'),null);
  }
});

test('OpenCode settings discovers models and saves a custom variant',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_settings')return {provider:'opencode_cli',backend:'opencode_cli',model:'',configured:true,credential_storage:'local_cli',bridge_available:true,cli:[{backend:'opencode_cli',installed:true,authenticated:true,detail:'Models available'}]};
    if(command==='agent_models'){harness.calls.push([command,args]);return [{id:'openrouter/openai/test',label:'openrouter/openai/test'}];}
    if(command==='configure_agent'){harness.calls.push([command,args]);return {provider:args.backend,backend:args.backend,model:args.model,configured:true,bridge_available:true};}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(document.querySelector('.provider-settings select').value,'opencode_cli');
  assert.ok(harness.calls.some(([name,args])=>name==='agent_models'&&args.backend==='opencode_cli'));
  const model=document.querySelector('[aria-label="Model"]');
  await click(model);
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['','openrouter/openai/test']);
  await setValue(document.querySelector('.searchable-select-search input'),'openrouter/openai/test#high');
  await click(modelOption('openrouter/openai/test#high'));
  await click(button('Save settings'));await flush();
  const saved=harness.calls.findLast(([name])=>name==='configure_agent')[1];
  assert.equal(saved.backend,'opencode_cli');
  assert.equal(saved.model,'openrouter/openai/test#high');
});

test('model search filters OpenRouter catalogs and selects by label or id',async()=>{
  const original=harness.invoke.bind(harness);
  const models=[
    {id:'anthropic/claude-sonnet',label:'Anthropic: Claude Sonnet'},
    {id:'openai/gpt-5',label:'OpenAI: GPT-5'},
    {id:'google/gemini',label:'Google: Gemini'},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='agent_models')return models;
    if(command==='agent_settings')return {provider:'openrouter_api',backend:'openrouter_api',model:'',configured:false,credential_storage:'system_keychain',bridge_available:true};
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const trigger=document.querySelector('[aria-label="Model"]');
  await click(trigger);
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),
    ['anthropic/claude-sonnet','openai/gpt-5','google/gemini']);
  const search=document.querySelector('.searchable-select-search input');
  await setValue(search,'claude');
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['anthropic/claude-sonnet','claude']);
  await setValue(search,'gpt-5');
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['openai/gpt-5','gpt-5']);
  await setValue(search,'openai/gpt-5');
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['openai/gpt-5']);
  await click(modelOption('openai/gpt-5'));
  assert.equal(trigger.dataset.value,'openai/gpt-5');
  assert.equal(trigger.textContent,'OpenAI: GPT-5');
  assert.equal(document.querySelector('.searchable-select-panel'),null);
});

test('settings Account tab consolidates Cadpad Cloud with signed-in account details',async()=>{
  const original=harness.invoke.bind(harness);
  let signedIn=true;
  harness.invoke=async(command,args)=>{
    if(command==='cloud_settings')return {base_url:'https://api.cadpad.app',configured:signedIn,credential_storage:'system_keychain'};
    if(command==='cloud_account')return signedIn?{email:'ada@example.com',name:'Ada Lovelace',plan:'pro',remaining:42,generation_cost:2}:Promise.reject(new Error('Signed out'));
    if(command==='forget_cloud_key'){signedIn=false;return null;}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const tabs=[...document.querySelectorAll('.settings-tabs [role="tab"]')];
  assert.deepEqual(tabs.map(tab=>tab.textContent),['General','Agent','Shortcuts','Account']);
  assert.equal(document.querySelector('#settings-tab-agent svg path').getAttribute('d'),'m12 3 2.3 6.7L21 12l-6.7 2.3L12 21l-2.3-6.7L3 12l6.7-2.3Z');
  assert.equal(document.querySelector('#settings-tab-account svg path').getAttribute('d'),'M12 4a4 4 0 1 0 0 8 4 4 0 0 0 0-8');
  await click(document.querySelector('[data-settings-tab="account"]'));
  const panel=document.getElementById('settings-panel-account');
  assert.equal(panel.hidden,false);
  assert.equal(document.getElementById('settings-panel-cloud'),null,'The old Cloud tab is consolidated into Account');
  assert.equal(panel.querySelector('.account-avatar-large').textContent,'AL');
  assert.match(panel.textContent,/Ada Lovelace/);
  assert.match(panel.textContent,/ada@example\.com/);
  assert.match(panel.textContent,/PlanPro/);
  assert.match(panel.textContent,/Credits remaining42/);
  assert.match(panel.textContent,/Credits per request2/);
  assert.match(panel.textContent,/Cadpad Cloud access/);
  await click(panel.querySelector('.danger-button'));
  assert.equal(signedIn,false);
  assert.match(panel.textContent,/Sign in with browser/);
  assert.equal(panel.querySelector('.settings-account-card'),null);
});

test('settings consolidate provider and MCP settings in the Agent tab',async()=>{
  const mcpCalls=()=>harness.calls.filter(([name])=>name==='mcp_settings').length;
  const beforeOpen=mcpCalls();
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const tabs=()=>[...document.querySelectorAll('.settings-tabs [role="tab"]')];
  const panel=id=>document.getElementById(`settings-panel-${id}`);
  assert.deepEqual(tabs().map(tab=>tab.textContent),['General','Agent','Shortcuts','Account']);
  assert.equal(tabs()[1].getAttribute('aria-selected'),'true');
  assert.equal(panel('agent').hidden,false);assert.equal(panel('general').hidden,true);
  assert.ok(mcpCalls()>beforeOpen,'Opening Agent starts the live MCP feed');
  assert.equal(panel('agent').querySelector('[aria-label="MCP client configuration"]').value,'{}');
  for(const index of [1,0])await act(async()=>{tabs()[index].dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowLeft',bubbles:true}));});
  assert.equal(tabs()[3].getAttribute('aria-selected'),'true','Arrow keys wrap to the last tab');
  assert.equal(panel('account').hidden,false);assert.equal(panel('agent').hidden,true);
  await click(tabs()[0]);
  const lengthSelect=panel('general').querySelector('select'),footerUnit=()=>document.querySelector('.footer-unit [aria-pressed="true"]'),unitButton=unit=>document.querySelector(`.footer-unit [aria-label="${unit}"]`);
  assert.equal(lengthSelect.value,'mm');assert.equal(footerUnit().textContent,'mm');
  await setValue(lengthSelect,'in','change');
  assert.equal(footerUnit().textContent,'in','Settings and the footer share one length unit');
  await click(unitButton(footerUnit().textContent==='mm'?'Inches':'Millimetres'));
  assert.equal(lengthSelect.value,'mm','The footer toggle updates Settings');
  await click(document.querySelector('[aria-label="Close settings"]'));
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(tabs()[1].getAttribute('aria-selected'),'true','Reopening starts on the Agent tab');
  await click(document.querySelector('[aria-label="Close settings"]'));
});

const deferred=()=>{let resolve,reject;const promise=new Promise((yes,no)=>{resolve=yes;reject=no;});return {promise,resolve,reject};};
const agentTurn=(id,workspace_id,state='running')=>({id,workspace_id,state,text:'',activity:'Connecting to the model',error:null,artifacts:[]});
async function submitPrompt(text){if(document.getElementById('panel-assistant').hidden)await click(document.getElementById('tab-assistant'));await setValue(document.getElementById('model-prompt'),text);await act(async()=>{document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true}));});}
async function pressEnter(){await act(async()=>{document.getElementById('model-prompt').dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true}));});}
const status=()=>document.querySelector('[data-agent-chrome-status]')?.textContent??'';
const stopAssistant=()=>document.querySelector('[aria-label="Stop assistant"]');
test('agent submission acknowledges before IPC replies and queues one Stop for its accepted turn',async()=>{
  const start=deferred(),invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);return start.promise;}
    if(command==='agent_stop'){harness.calls.push([command,args]);turn={...turn,state:'cancelled'};return turn;}
    return invoke(command,args);
  };
  await submitPrompt('Make a small bracket');
  assert.equal(status(),'Starting request…');assert.ok(stopAssistant());
  await act(async()=>document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true})));
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').length,1);
  await click(stopAssistant());assert.equal(status(),'Stopping…');assert.equal(stopAssistant().disabled,true);
  assert.equal(harness.calls.some(([name])=>name==='agent_stop'),false,'No turn ID exists before admission replies');
  turn=agentTurn('accepted-a','workspace-1');
  await act(async()=>{start.resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_stop').map(([,args])=>args),[{turnId:'accepted-a'}]);
  assert.equal(status(),'');assert.equal(document.getElementById('model-prompt').textContent,'Make a small bracket');
});

test('composer clears immediately and queues a message while the assistant is busy',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);if(starts.length>1)setTimeout(()=>next.resolve({...agentTurn('queued','workspace-1'),state:'succeeded',text:'Done'}),5);return next.promise;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  assert.equal(document.getElementById('model-prompt').textContent,'','The composer clears before the assistant accepts the message');
  await setValue(document.getElementById('model-prompt'),'Second request');
  await pressEnter();
  assert.equal(document.getElementById('model-prompt').textContent,'','A queued send clears the composer immediately');
  assert.match(document.querySelector('.conversation').textContent,/Second request/,'The queued message is visible');
  assert.equal(starts.length,1,'The busy assistant does not start a second turn');
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  assert.equal(starts.length,1,'The queued message waits for the running turn');
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(starts.length,2,'The queued message starts after the turn finishes');
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Second request');
  await flush(20);
});

test('a queued message is sent again when the assistant was still busy',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,starts=0;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){
      harness.calls.push([command,args]);starts++;
      if(starts===1)return turn=agentTurn('first','workspace-1');
      if(starts===2)throw {code:'AGENT_BUSY',message:'Stop or wait for the current agent turn in this workspace'};
      return turn={...agentTurn('queued','workspace-1'),state:'succeeded',text:'Done'};
    }
    return invoke(command,args);
  };
  await submitPrompt('First request');
  await flush(20);
  await setValue(document.getElementById('model-prompt'),'Second request');
  await pressEnter();
  turn={...turn,state:'failed',error:{code:'AGENT_LIMIT',message:'Out of budget'}};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(starts,2);
  assert.ok(document.querySelector('.chat-message.queued'),'The message stays queued while the assistant is busy');
  await act(async()=>{await new Promise(resolve=>setTimeout(resolve,2100));});
  await flush(20);
  assert.equal(starts,3,'The queue tries again by itself');
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Second request');
  assert.equal(document.querySelector('.chat-message.queued'),null);
});

test('a reply that hit its limit offers to continue',async()=>{
  const invoke=harness.invoke.bind(harness);
  const messages=[{role:'user',text:'Bend it'},{role:'assistant',text:'Working on it.',state:'failed',error:{code:'AGENT_LIMIT',message:'Out of budget'}}];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn:null};
    if(command==='agent_start'){harness.calls.push([command,args]);return agentTurn('next','workspace-1');}
    return invoke(command,args);
  };
  await submitPrompt('Go on');
  await flush(20);
  harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'next',turn:{...agentTurn('next','workspace-1'),state:'failed'}});
  await flush(20);
  const button=[...document.querySelectorAll('.conversation button')].find(item=>item.textContent==='Continue');
  assert.ok(button,'The last limited reply can be continued');
  await click(button);
  await flush(20);
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Continue where you left off.');
});

test('/compact summarizes the chat and marks the summary',async()=>{
  const invoke=harness.invoke.bind(harness);
  const messages=[{role:'user',text:'Bend it'},{role:'assistant',text:'Bent.'},{role:'user',text:'/compact'},{role:'assistant',text:'Goal: a bent lever.',compacted:true}];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn:null};
    if(command==='agent_start'){harness.calls.push([command,args]);return {...agentTurn('sent','workspace-1'),state:'succeeded',text:'Done'};}
    return invoke(command,args);
  };
  await submitPrompt('Hello');
  await flush(20);
  assert.match(document.querySelector('.conversation').textContent,/goes on from this summary/);
  await setValue(document.getElementById('model-prompt'),'/compact');
  await pressEnter();
  await flush(20);
  const sent=harness.calls.filter(([name])=>name==='agent_start').at(-1)[1];
  assert.equal(sent.prompt,'/compact');
  assert.deepEqual(sent.mode,{kind:'compact'});
  assert.equal(document.getElementById('model-prompt').textContent,'');
});

for(const managed of [true,false])test(`the token counter shows the message budget while working, then ${managed?'nothing':'the context'}`,async()=>{
  const invoke=harness.invoke.bind(harness);
  // A turn starts out knowing only its budget; assistants in another program have none.
  const none={input_tokens:0,output_tokens:0,...(managed?{turn_budget:1000000}:{})};
  const usage={input_tokens:700000,cached_input_tokens:100000,output_tokens:20000,context_tokens:80000,next_message_tokens:23200,context_window:200000,...(managed?{turn_budget:1000000}:{})};
  let turn=null,starting=Promise.resolve();
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn,active_chat_id:'c1',usage:turn?.state==='succeeded'?usage:undefined};
    if(command==='agent_start'){harness.calls.push([command,args]);await starting;return turn={...agentTurn(turn?'second':'first','workspace-1'),chat_id:'c1',usage:none};}
    return invoke(command,args);
  };
  const settings=await invoke('agent_settings',{});
  const change=detail=>act(async()=>{window.dispatchEvent(new dom.window.CustomEvent('cadpad-agent-settings-changed',{detail}));});
  await change({...settings,plans_available:managed});
  await submitPrompt('Bend it');
  await flush(20);
  const label=()=>document.querySelector('.composer-tokens')?.textContent;
  assert.equal(label(),managed?'0 / 1M this message':undefined,'The budget shows from the start');
  turn={...turn,usage};
  await act(async()=>{harness.agent.onmessage({kind:'progress',workspace_id:'workspace-1',turn_id:'first',turn});});
  assert.equal(label(),managed?'620k / 1M this message':'80k / 200k context');
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(label(),managed?undefined:'23.2k / 200k context');
  if(!managed)return change(settings);
  let started;starting=new Promise(resolve=>{started=resolve;});
  await submitPrompt('Again');await flush();
  assert.equal(label(),'0 / 1M this message','The previous message is not counted while the next one is sent');
  started();await flush(20);
  usage.next_message_tokens=150000;
  turn={...turn,usage,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'second',turn});});
  await flush(20);
  assert.equal(label(),'150k / 200k context','A context that fills up is still shown');
  await change(settings);
});

test('a queued message can be removed before it starts',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);return next.promise;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  await submitPrompt('Second request');
  assert.equal(starts.length,1,'The busy assistant does not start a second turn');
  const queued=document.querySelector('.chat-message.queued');
  assert.ok(queued,'The queued message is visible');
  await click(queued.querySelector('[aria-label="Delete message"]'));
  assert.equal(document.querySelector('.chat-message.queued'),null,'The queued message is removed');
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(starts.length,1,'A removed queued message is not sent');
});

test('a queued message can be sent now and interrupts the running reply',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);return next.promise;}
    if(command==='agent_stop'){harness.calls.push([command,args]);turn={...turn,state:'cancelled',activity:''};return turn;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  await setValue(document.getElementById('model-prompt'),'Second request');
  await pressEnter();
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  const queued=document.querySelector('.chat-message.queued');
  assert.ok(queued,'The queued message is visible');
  await click(queued.querySelector('[aria-label="Send now"]'));
  await flush(20);
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_stop').map(([,args])=>args.turnId),['first'],'Send now stops the reply in flight');
  assert.equal(starts.length,2,'Send now starts the queued message immediately');
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Second request');
  await act(async()=>{starts[1].resolve({...agentTurn('second','workspace-1'),state:'succeeded',text:'Done'});await new Promise(resolve=>setTimeout(resolve,10));});
  await flush(20);
});

test('a queued message can be edited before it starts',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);return next.promise;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  await submitPrompt('Second request');
  const queued=document.querySelector('.chat-message.queued');
  assert.ok(queued,'The queued message is visible');
  await click(queued.querySelector('[aria-label="Edit message"]'));
  const editor=document.querySelector('[aria-label="Edit queued message"]');
  assert.ok(editor,'The queued message opens an editor');
  await setValue(editor,'Edited request');
  await click([...document.querySelectorAll('.chat-message.queued button')].find(button=>button.textContent==='Save'));
  assert.match(document.querySelector('.chat-message.queued').textContent,/Edited request/,'The edited text replaces the queued message');
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Edited request','The edited text is what gets sent');
  await act(async()=>{starts[1].resolve({...agentTurn('second','workspace-1'),state:'succeeded',text:'Done'});await new Promise(resolve=>setTimeout(resolve,10));});
  await flush(20);
});

test('a queued Stop and late start reply stay bound to the original workspace',async()=>{
  const starts={'workspace-1':deferred(),'workspace-2':deferred()},turns={},invoke=harness.invoke.bind(harness);
  const other=fixture();other.workspace_id='workspace-2';other.name='Second document';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(other);
    if(command==='agent_start'){harness.calls.push([command,args]);return starts[args.workspace].promise;}
    if(command==='agent_conversation')return {messages:[],turn:turns[args.workspace]||null};
    if(command==='agent_stop'){harness.calls.push([command,args]);turns['workspace-1']=agentTurn('first','workspace-1','cancelled');return turns['workspace-1'];}
    return invoke(command,args);
  };
  await submitPrompt('First idea');await click(stopAssistant());
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});
  await submitPrompt('Second idea');assert.equal(status(),'Starting request…');
  assert.equal(document.getElementById('model-prompt').textContent,'','The composer clears immediately for the new request');
  assert.match(document.querySelector('.conversation').textContent,/Second idea/,'The new request is visible before the assistant accepts it');
  turns['workspace-1']=agentTurn('first','workspace-1');
  await act(async()=>{starts['workspace-1'].resolve(turns['workspace-1']);await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(status(),'Starting request…','Completing the background request must not clear the focused start');
  assert.equal(document.getElementById('model-prompt').textContent,'');
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_start').map(([,args])=>args.workspace),['workspace-1','workspace-2']);
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_stop').map(([,args])=>args.turnId),['first']);
  turns['workspace-2']=agentTurn('second','workspace-2','succeeded');
  await act(async()=>{starts['workspace-2'].resolve(turns['workspace-2']);await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(status(),'');assert.equal(document.querySelector('.document-name').textContent,'Second document');
});

test('late start and conversation replies cannot revive a completed agent turn',async()=>{
  const start=deferred(),staleConversation=deferred(),invoke=harness.invoke.bind(harness);let turn=null,holdConversation=true;
  harness.invoke=async(command,args)=>{
    if(command==='agent_start'){harness.calls.push([command,args]);return start.promise;}
    if(command==='agent_conversation'){if(holdConversation){holdConversation=false;return staleConversation.promise;}return {messages:[],turn};}
    return invoke(command,args);
  };
  await submitPrompt('A quick change');turn=agentTurn('quick','workspace-1');
  await act(async()=>harness.agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:'quick',turn}));
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'quick',turn});await new Promise(resolve=>setTimeout(resolve,5));});
  await act(async()=>{staleConversation.resolve({messages:[],turn:agentTurn('quick','workspace-1')});start.resolve(agentTurn('quick','workspace-1'));await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(status(),'');assert.equal(stopAssistant(),null);assert.equal(document.querySelector('.streaming'),null);
});

test('a late cancelling reply cannot replace a terminal event or a newer agent turn',async()=>{
  const stop=deferred(),invoke=harness.invoke.bind(harness);let turn=agentTurn('old','workspace-1');
  harness.invoke=async(command,args)=>{
    if(command==='agent_start')return turn;
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_stop'){harness.calls.push([command,args]);return stop.promise;}
    return invoke(command,args);
  };
  await submitPrompt('Original request');
  // Do not await a deliberately held native Stop reply.
  await act(async()=>{stopAssistant().click();});assert.equal(status(),'Stopping…');
  turn={...turn,state:'cancelled'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'old',turn});await new Promise(resolve=>setTimeout(resolve,5));});
  turn=agentTurn('new','workspace-1');await submitPrompt('New request');
  await act(async()=>{stop.resolve(agentTurn('old','workspace-1','cancelling'));await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(status(),'Connecting to the model');assert.equal(stopAssistant().disabled,false);
});

test('a cancelled unaccepted request does not open settings for a late configuration error',async()=>{
  const start=deferred(),invoke=harness.invoke.bind(harness);
  harness.invoke=(command,args)=>command==='agent_start'?start.promise:invoke(command,args);
  await submitPrompt('Try this idea');await click(stopAssistant());
  await act(async()=>{start.reject({code:'LLM_NOT_CONFIGURED',message:'Missing key'});await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(document.querySelector('dialog').open,false);assert.equal(document.querySelector('.app-alert [role="alert"]'),null);assert.equal(status(),'');
});

test('Stop still reaches an accepted turn while its conversation refresh is pending',async()=>{
  const conversation=deferred(),invoke=harness.invoke.bind(harness);let turn=agentTurn('accepted','workspace-1');
  harness.invoke=async(command,args)=>{
    if(command==='agent_start')return turn;
    if(command==='agent_conversation')return conversation.promise;
    if(command==='agent_stop'){harness.calls.push([command,args]);turn={...turn,state:'cancelled'};return turn;}
    return invoke(command,args);
  };
  await submitPrompt('A slow conversation refresh');await click(stopAssistant());
  assert.ok(harness.calls.some(([name,args])=>name==='agent_stop'&&args.turnId==='accepted'));
  await act(async()=>{conversation.resolve({messages:[],turn:agentTurn('accepted','workspace-1')});await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(status(),'');assert.equal(stopAssistant(),null);
});

test('a failed Stop preserves streamed text and permits retry without reviving an old snapshot',async()=>{
  const stop=deferred(),invoke=harness.invoke.bind(harness);const turn=agentTurn('retry','workspace-1');
  harness.invoke=async(command,args)=>{
    if(command==='agent_start')return turn;
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_stop')return stop.promise;
    return invoke(command,args);
  };
  await submitPrompt('Stream while stopping');
  await act(async()=>harness.agent.onmessage({kind:'text_delta',workspace_id:'workspace-1',turn_id:'retry',delta:'Some text'}));
  await act(async()=>stopAssistant().click());
  await act(async()=>harness.agent.onmessage({kind:'text_delta',workspace_id:'workspace-1',turn_id:'retry',delta:' continues'}));
  await act(async()=>{stop.reject({message:'Try stopping again'});await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(stopAssistant().disabled,false);assert.equal(status(),'Connecting to the model');
  assert.match(document.querySelector('.streaming').textContent,/Some text continues/);
});

test('example entry points are absent from Assistant, empty models, movement and menu dispatch',async()=>{
  assert.equal(document.querySelector('.starter-disclosure'),null);
  assert.equal(button('Rail & carriage example'),undefined);
  harness.project.model.parts=[];harness.project.parameters={};harness.project.motion.joints=[];
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(button('Try a moving example'),undefined);
  assert.equal(button('Try an example'),undefined);
  assert.doesNotMatch(document.querySelector('.empty').textContent,/example/i);
  await act(async()=>harness.menu.onmessage('example-channel'));
  assert.equal(harness.calls.some(([name])=>name==='example'),false);
});

test('native Undo edits focused text without undoing the committed CAD model',async()=>{
  const edits=[];document.execCommand=command=>{edits.push(command);return true;};
  await click(document.querySelector('.assistant-heading'));
  await act(async()=>harness.menu.onmessage('undo'));
  assert.deepEqual(edits,['undo']);assert.ok(!harness.calls.some(([name])=>name==='undo'));
  assert.ok(harness.calls.some(([name,args])=>name==='update_native_menu'&&args.status.editing));
  delete document.execCommand;
});

test('native Model commands share inspector visibility and publish current menu state',async()=>{
  assert.equal(button('File'),undefined);
  await click(button('rail'));
  await act(async()=>harness.menu.onmessage('isolate'));
  assert.ok(harness.viewer.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&visible===false));
  assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  assert.equal(document.querySelector('[aria-label="Hide rail"]'),null,'the focused part cannot be hidden');
  assert.ok(button('Unfocus'),'isolating exposes an Unfocus action in the viewport');
  let menu=harness.calls.filter(([name])=>name==='update_native_menu').at(-1)[1].status;
  assert.equal(menu.has_selection,true);assert.equal(menu.has_hidden_parts,true);
  await act(async()=>harness.menu.onmessage('isolate'));
  assert.ok(harness.viewer.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&visible===true),'isolating the focused part again unfocuses it');
  assert.ok(document.querySelector('[aria-label="Hide rail"]'),'unfocusing restores the focused part Hide control');
  assert.equal(button('Unfocus'),undefined);
  await act(async()=>harness.menu.onmessage('isolate'));
  assert.ok(harness.viewer.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&visible===false));
  const fitCalls=harness.viewer.filter(([name])=>name==='fit').length;
  await click(button('Unfocus'));
  assert.ok(harness.viewer.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&visible===true),'Unfocus shows every part again');
  assert.ok(harness.viewer.filter(([name])=>name==='fit').length>fitCalls,'Unfocus fits the restored model');
  assert.equal(button('Unfocus'),undefined);
  await act(async()=>harness.menu.onmessage('isolate'));
  await act(async()=>harness.menu.onmessage('show-all'));
  assert.ok(document.querySelector('[aria-label="Hide carriage"]'));
  assert.ok(harness.viewer.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&visible===true));
  await act(async()=>harness.menu.onmessage('panel-motion'));
  menu=harness.calls.filter(([name])=>name==='update_native_menu').at(-1)[1].status;
  assert.equal(menu.inspector,'motion');assert.equal(menu.has_hidden_parts,false);
  assert.equal(document.getElementById('panel-motion').hidden,false);
});

test('a cache lost after metadata was read is restored once without rebuilding the model',async()=>{
  const first=fixture();first.workspace_id='workspace-2';first.revision='r2';first.display_generation='display-a';first.motion={...first.motion,workspace_id:first.workspace_id,revision:first.revision};
  const missing={...first,display_error:{code:'DISPLAY_CACHE_MISSING',message:'Display data is missing. Restore display to regenerate it.'}};
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(first);}
    if(command==='project'&&args.workspace==='workspace-2'){harness.calls.push([command,args]);return structuredClone(missing);}
    return invoke(command,args);
  };
  harness.load=async(model,_revision,_artifact,workspace)=>{if(workspace==='workspace-2'&&model.parts.length)throw new Error('Missing display file');};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,30));});await flush();
  assert.ok(button('Restore display'));
  assert.equal(harness.calls.filter(([name])=>name==='repair_display').length,1,'Missing display files are regenerated once');assert.equal(harness.calls.some(([name])=>name==='rebuild'),false,'The model source is never rebuilt automatically');
  assert.equal(harness.calls.filter(([name,args])=>name==='project'&&args.workspace==='workspace-2').length,1);
});

test('same-revision repair preserves inspector visibility and selection',async()=>{
  harness.project.display_generation='display-a';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await click(document.querySelector('[aria-label="Hide carriage"]'));await click(button('rail'));await openMotion();
  const loads=harness.viewer.filter(([name])=>name==='load').length;
  harness.project.display_generation='display-b';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  assert.equal(document.querySelector('.part-select[aria-pressed="true"] .explorer-part-caption>span').textContent.trim(),'rail');
  assert.equal(document.getElementById('panel-motion').hidden,false);
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads+1);
});

test('missing cached files retain an already presented scene and its inspector state',async()=>{
  await click(document.querySelector('[aria-label="Hide carriage"]'));await click(button('rail'));
  const loads=harness.viewer.filter(([name])=>name==='load').length;
  harness.project.display_error={code:'DISPLAY_CACHE_MISSING',message:'Restore the cached files'};
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.ok(button('Restore display'));assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  assert.equal(document.querySelector('.part-select[aria-pressed="true"] .explorer-part-caption>span').textContent.trim(),'rail');
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads,'Available verified geometry should stay displayed');
  assert.equal(harness.viewport.hasScene('workspace-1','r1'),true);
});

test('returning to a retained scene cancels an intervening load even when cache files are missing',async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.name='Second workspace';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(other);
    if(command==='switch_project')return {...structuredClone(harness.project),display_error:{code:'DISPLAY_CACHE_MISSING',message:'Restore the cached files'}};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},{workspace_id:'workspace-2',name:'Second workspace',running:0}];
    return invoke(command,args);
  };
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace==='workspace-2'){entered.resolve();await hold.promise;}};
  await click(document.querySelector('[aria-label="Hide carriage"]'));await click(button('rail'));
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;await flush();
  assert.ok(document.querySelector('[aria-label="Hide carriage"]'),'Changing workspace resets its UI visibility intent');assert.equal(document.querySelector('.part-select[aria-pressed="true"]'),null);
  await act(async()=>harness.select({revision:'r1',instance_id:'rail',entity_id:'face:0'}));assert.equal(document.querySelector('.part-select[aria-pressed="true"]'),null,'Picks from the previous workspace cannot select the new document');
  await act(async()=>harness.view.onmessage({id:'pending-capture',workspace_id:'workspace-2',revision:'r1',command:'capture',arguments:{}}));
  assert.equal(harness.captureCalls||0,0,'A previous workspace scene must never be captured under the incoming workspace');assert.equal(harness.calls.find(([name,args])=>name==='complete_view'&&args.requestId==='pending-capture')[1].reply.error.code,'VIEW_NOT_READY');
  await act(async()=>harness.annotation({kind:'distance',label:'Old workspace dimension',value:99,part:'rail',start:[0,0,0],end:[99,0,0]}));assert.equal(document.getElementById('panel-model').hidden,false);assert.equal(document.body.textContent.includes('Old workspace dimension'),false);
  await act(async()=>{harness.menu.onmessage('workspace:workspace-1');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.ok(button('Restore display'));assert.equal(harness.viewport.hasScene('workspace-1','r1'),true);assert.ok(document.querySelector('[aria-label="Show carriage"]'),'The inspector must reflect the retained scene');
  await act(async()=>{hold.resolve();await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(harness.viewport.hasScene('workspace-1','r1'),true);assert.equal(harness.viewport.hasScene('workspace-2','r1'),false);
});

test('visibility chosen during a new workspace load applies only to the incoming scene',async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=(command,args)=>command==='new_scratchpad'?Promise.resolve(structuredClone(other)):invoke(command,args);
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace==='workspace-2'){entered.resolve();await hold.promise;}};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;
  await click(document.querySelector('[aria-label="Hide carriage"]'));
  assert.equal(harness.viewport.hidden.has('carriage'),false,'The previous scene must not receive incoming workspace visibility');
  await act(async()=>{hold.resolve();await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(harness.viewport.hasScene('workspace-2','r1'),true);assert.equal(harness.viewport.hidden.has('carriage'),true);assert.ok(document.querySelector('[aria-label="Show carriage"]'));
});

test('Retry view reloads the same display generation without executing geometry',async()=>{
  const invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.display_generation='same-display';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'||command==='project'&&args.workspace===other.workspace_id){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  let attempts=0;harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace===other.workspace_id&&++attempts===1)throw new Error('Renderer setup failed');};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
  assert.match(document.querySelector('.view-recovery [role="alert"]').textContent,/Renderer setup failed/);
  await click(button('Retry view'));
  assert.equal(attempts,2);
  assert.equal(document.querySelector('.view-recovery'),null);
  assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'false');
  assert.equal(harness.calls.some(([name])=>['rebuild','repair_display','parameter','example'].includes(name)),false);
});

for(const hide of [false,true])test(`incoming scene preserves queued camera and ${hide?'clears hidden':'retains visible'} selection`,async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace===other.workspace_id){entered.resolve();await hold.promise;}};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;
  assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'true');
  assert.match(document.querySelector('.view-recovery').textContent,/Loading model/);
  const calls=harness.viewer.length;
  const partsToggle=[...document.querySelectorAll('.sidebar-section-heading button')].find(b=>b.textContent==='Parts');
  if(partsToggle&&partsToggle.getAttribute('aria-expanded')!=='true')await click(partsToggle);
  await click(button('rail'));await act(async()=>harness.menu.onmessage('front'));
  assert.equal(harness.viewer.slice(calls).some(([name])=>name==='view'||name==='select'),false,'Pending commands must not affect the prior scene');
  if(hide)await click(document.querySelector('[aria-label="Hide rail"]'));
  await act(async()=>hold.resolve());await flush();
  assert.equal(harness.viewport.selection?.instance_id,hide?undefined:'rail');
  assert.equal(document.querySelector('.part-select[aria-pressed="true"] .explorer-part-caption>span')?.textContent.trim(),hide?undefined:'rail');
  assert.ok(harness.viewer.slice(calls).some(([name,view])=>name==='view'&&view==='front'));
  assert.equal(document.querySelector('.view-recovery'),null);
});

test('a superseded scene failure cannot overwrite the current ready view',async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  let opens=0;harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(opens++?harness.project:other);}return invoke(command,args);};
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace===other.workspace_id){entered.resolve();await hold.promise;}};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;
  await act(async()=>harness.menu.onmessage('front'));
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});
  await act(async()=>hold.reject(new Error('Superseded renderer failure')));await flush();
  assert.equal(document.querySelector('.view-recovery'),null);
  assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'false');
  assert.equal(harness.viewer.some(([name,view])=>name==='view'&&view==='front'),false,'A camera command must stay scoped to its document');
});

test('graphics loss suspends captures and restores the current view without executing geometry',async()=>{
  await click(button('rail'));await click(document.querySelector('[aria-label="Hide carriage"]'));
  const loads=harness.viewer.filter(([name])=>name==='load').length;
  await act(async()=>harness.graphics('lost'));
  assert.match(document.querySelector('.view-recovery').textContent,/Waiting for graphics/);
  assert.equal(button('Retry view'),undefined);assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'true');
  await act(async()=>harness.menu.onmessage('front'));
  await act(async()=>harness.view.onmessage({id:'lost-capture',workspace_id:'workspace-1',revision:'r1',command:'capture',arguments:{}}));
  assert.equal(harness.calls.findLast(([name])=>name==='complete_view')[1].reply.error.code,'VIEW_NOT_READY');
  assert.equal(harness.captureCalls||0,0);assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.ok(harness.calls.some(([name])=>name==='save_project'));
  await act(async()=>harness.graphics('restored'));await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads+1);assert.equal(document.querySelector('.view-recovery'),null);
  assert.equal(harness.viewport.selection.instance_id,'rail');assert.ok(document.querySelector('[aria-label="Show carriage"]'));assert.ok(harness.viewer.some(([name,direction])=>name==='view'&&direction==='front'));
  assert.equal(harness.calls.some(([name])=>['rebuild','repair_display','parameter','example'].includes(name)),false);
});

test('graphics restoration loads the newly focused document and exposes retry if renderer setup still fails',async()=>{
  const invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'||command==='project'&&args.workspace===other.workspace_id){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  await act(async()=>harness.graphics('lost'));const loads=harness.viewer.filter(([name])=>name==='load').length;
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);
  harness.load=async()=>{throw new Error('Restored renderer setup failed');};
  await act(async()=>harness.graphics('restored'));await flush();assert.match(document.querySelector('.view-recovery [role="alert"]').textContent,/Restored renderer setup failed/);assert.ok(button('Retry view'));
  harness.load=null;await click(button('Retry view'));assert.equal(harness.viewport.presented.workspace,other.workspace_id);assert.equal(document.querySelector('.view-recovery'),null);
});

test('missing display cache after graphics loss preserves logical intent until it is restored',async()=>{
  await click(button('rail'));await click(document.querySelector('[aria-label="Hide carriage"]'));
  await act(async()=>harness.graphics('lost'));const loads=harness.viewer.filter(([name])=>name==='load').length;
  harness.project.display_error={code:'DISPLAY_CACHE_MISSING',message:'Restore the display cache'};
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await act(async()=>harness.graphics('restored'));await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads,'An empty scene must not erase retained camera and selection intent');assert.ok(button('Restore display'));
  assert.equal(harness.viewport.presented,null);assert.equal(document.querySelector('.part-select[aria-pressed="true"] .explorer-part-caption > span').textContent.trim(),'rail');assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  await act(async()=>harness.menu.onmessage('front'));
  assert.equal(harness.calls.filter(([name])=>name==='repair_display').length,1,'Missing display files are regenerated once');assert.equal(harness.calls.some(([name])=>name==='rebuild'),false,'The model source is never rebuilt automatically');
  delete harness.project.display_error;harness.project.display_generation='restored-display';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads+1);assert.equal(harness.viewport.selection.instance_id,'rail');assert.ok(document.querySelector('[aria-label="Show carriage"]'));assert.equal(document.querySelector('.view-recovery'),null);assert.ok(harness.viewer.some(([name,direction])=>name==='view'&&direction==='front'));
});

async function restartWithGraphicsFailure(attempts=1){
  await act(async()=>root.unmount());harness.startupFailures=attempts;
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
}

test('renderer startup failure keeps workspace commands available and explicit retry restores current preferences',async()=>{
  await restartWithGraphicsFailure(2);const attempts=harness.constructions,loads=harness.viewer.filter(([name])=>name==='load').length;
  assert.match(document.querySelector('.view-recovery [role="alert"]').textContent,/Synthetic WebGL initialization failure/);assert.ok(document.querySelector('[aria-label="Assistant"]'));
  await click(button('rail'));await click(document.querySelector('[aria-label="Hide carriage"]'));await act(async()=>{harness.menu.onmessage('select-edge');harness.menu.onmessage('advanced');harness.menu.onmessage('front');});
  
  await act(async()=>harness.view.onmessage({id:'startup-dimensions',workspace_id:'workspace-1',revision:'r1',command:'dimensions',arguments:{visible:true,scope:'all'}}));
  assert.equal(harness.calls.findLast(([name])=>name==='complete_view')[1].reply.data.visible,true,'Display preferences can be queued before a renderer exists');
  await act(async()=>harness.view.onmessage({id:'startup-capture',workspace_id:'workspace-1',revision:'r1',command:'capture',arguments:{}}));
  assert.equal(harness.calls.findLast(([name])=>name==='complete_view')[1].reply.error.code,'VIEW_NOT_READY');assert.equal(harness.captureCalls||0,0);
  await act(async()=>{harness.menu.onmessage('save');harness.menu.onmessage('export-step');});await flush();
  assert.ok(harness.calls.some(([name])=>name==='save_project'));assert.ok(harness.calls.some(([name,args])=>name==='export'&&args.workspace==='workspace-1'&&args.revision==='r1'&&args.format==='STEP'));assert.equal(harness.constructions,attempts,'Document refresh must not loop graphics creation');
  await click(button('Retry view'));assert.equal(harness.constructions,attempts+1);assert.ok(button('Retry view'));assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);
  const start=harness.viewer.length;await click(button('Retry view'));await flush();assert.equal(harness.constructions,attempts+2);assert.equal(document.querySelector('.view-recovery'),null);assert.equal(harness.viewport.selection.instance_id,'rail');
  const calls=harness.viewer.slice(start);assert.ok(calls.some(([name,visible,scope])=>name==='dimensions'&&visible&&scope==='all'));assert.ok(calls.some(([name,mode])=>name==='selectionMode'&&mode==='edge'));assert.ok(calls.some(([name,enabled])=>name==='advanced'&&enabled));assert.ok(calls.some(([name,direction])=>name==='view'&&direction==='front'));assert.ok(calls.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&!visible));
  assert.equal(harness.calls.some(([name])=>['rebuild','repair_display','parameter','example'].includes(name)),false);
});

test('renderer startup retry loads the focused document and rejects stale callbacks from a disposed viewport',async()=>{
  const oldGraphics=harness.graphics;await restartWithGraphicsFailure();const invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.revision='r2';other.name='Second document';other.motion={...other.motion,workspace_id:other.workspace_id,revision:other.revision};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await act(async()=>harness.menu.onmessage('top'));const start=harness.viewer.length;
  await click(button('Retry view'));await flush();assert.equal(harness.viewport.presented.workspace,other.workspace_id);assert.equal(harness.viewport.presented.revision,other.revision);assert.ok(harness.viewer.slice(start).some(([name,direction])=>name==='view'&&direction==='top'));assert.equal(document.querySelector('.view-recovery'),null);
  await act(async()=>{oldGraphics('lost');oldGraphics('restored');});await flush();assert.equal(document.querySelector('.view-recovery'),null,'Disposed viewport events cannot overwrite a replacement');
});

test('cache cleanup explains display eviction and retains a matching presented scene on refresh',async()=>{
  const invoke=harness.invoke.bind(harness);harness.invoke=async(command,args)=>{if(command==='clean_cache'){harness.calls.push([command,args]);return {bytes_removed:1048576,already_running:false,retained_unmanaged:0,errors:[],evicted_display_revisions:2,display_budget_exceeded:true};}return invoke(command,args);};
  await act(async()=>harness.menu.onmessage('settings'));await click(document.querySelector('[data-settings-tab="general"]'));await click(button('Clean cache'));await click(document.querySelector('[aria-label="Close settings"]'));
  assert.match(document.querySelector('.notice').textContent,/Display data for 2 workspace/);assert.match(document.querySelector('.notice').textContent,/above the cache target/);
  const loads=harness.viewer.filter(([name])=>name==='load').length;harness.project.display_error={code:'DISPLAY_CACHE_MISSING',message:'Restore display data'};harness.project.display_generation='evicted';
  await act(async()=>harness.activity.onmessage({workspace_id:'workspace-1',kind:'refresh'}));await flush();assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);assert.ok(button('Restore display'));assert.equal(harness.calls.filter(([name])=>name==='repair_display').length,1,'Missing display files are regenerated once');assert.equal(harness.calls.some(([name])=>name==='rebuild'),false,'The model source is never rebuilt automatically');
});


test('Settings empties the project trash after confirming',async()=>{
  const invoke=harness.invoke.bind(harness);let count=2;
  harness.project.external_tracking=true;
  harness.invoke=async(command,args)=>{
    if(command==='project_trash_count')return count;
    if(command==='empty_project_trash'){harness.calls.push([command,args]);const removed=count;count=0;return removed;}
    return invoke(command,args);
  };
  await act(async()=>harness.activity.onmessage({workspace_id:'workspace-1',kind:'refresh'}));await flush();
  await act(async()=>harness.menu.onmessage('settings'));await flush();await click(document.querySelector('[data-settings-tab="general"]'));
  assert.match(document.querySelector('.settings-trash').textContent,/keeps 2 deleted models/);
  await click(button('Empty trash…'));
  assert.equal(harness.calls.some(([name])=>name==='empty_project_trash'),false,'nothing is removed before confirming');
  await click(button('Empty trash'));await flush();
  assert.deepEqual(harness.calls.find(([name])=>name==='empty_project_trash')[1],{workspace:'workspace-1'});
  assert.match(document.querySelector('.settings-trash').textContent,/no deleted models/);
  assert.equal(button('Empty trash…').disabled,true);
});

test('malformed conversation reply stays an actionable error instead of clearing the workspace',async()=>{
 const invoke=harness.invoke.bind(harness);
 const other={...fixture(),workspace_id:'workspace-2',name:'Second workspace'};
 harness.invoke=async(command,args)=>command==='agent_conversation'?{}:command==='new_scratchpad'?structuredClone(other):invoke(command,args);
 await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
 assert.ok(document.querySelector('.app'));
 assert.match(document.body.textContent,/conversation reply is invalid/);
});

test('malformed project reply preserves the current workspace and shows recovery guidance',async()=>{
 const invoke=harness.invoke.bind(harness);
 harness.invoke=async(command,args)=>command==='new_scratchpad'?{workspace_id:'bad',revision:'r2',model:{}}:invoke(command,args);
 await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
 assert.ok(document.querySelector('.app'));
 assert.match(document.body.textContent,/workspace reply is invalid/);
 assert.match(document.querySelector('.document-name').textContent,/Rail assembly/);
});
test('viewport selection becomes lettered reference chips sent with the prompt',async()=>{
  harness.project.model.parts[0].source={file:'parts/rail.py',line:4};
  harness.project.model.parts[0].features={top:['face:2']};
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
  const chips=()=>[...document.querySelectorAll('.composer-references .reference-chip')].map(chip=>chip.textContent);
  const rail={revision:'r1',instance_id:'rail',entity_id:'face:2'},carriage={revision:'r1',instance_id:'carriage',entity_id:'part:0'};
  await act(async()=>{harness.select(rail);});
  assert.deepEqual(chips(),['Arailtop · parts/rail.py'],'A single selection is lettered A');
  const prompt=document.getElementById('model-prompt');
  await act(async()=>prompt.focus());
  await setValue(prompt,'Make A flush with B');
  const draftNode=prompt.firstChild,caret=window.getSelection();
  caret.collapse(draftNode,6);
  const viewport=document.querySelector('.viewport');
  const secondFace={...carriage,entity_id:'face:1'};
  await act(async()=>{
    viewport.dispatchEvent(new dom.window.MouseEvent('pointerdown',{bubbles:true,button:0}));
    viewport.tabIndex=-1;
    viewport.focus();
    harness.viewport.onSelect(secondFace,'additive');
  });
  assert.equal(document.activeElement,prompt,'Typing after a face pick still goes to the draft');
  assert.equal(caret.anchorNode,draftNode,'Adding a reference keeps the draft text node');
  assert.equal(caret.anchorOffset,6,'Adding a reference keeps the insertion point');
  assert.deepEqual(chips(),['Arailtop','BcarriageFace']);
  assert.deepEqual(harness.viewport.selection,secondFace,'The latest additive pick becomes the inspected selection');
  assert.ok(harness.calls.some(([name,args])=>name==='set_selection'&&args.entities.length===2),'External agents see both references');
  // Leaving one out keeps it selected but sends, and letters, only the rest.
  await click(document.querySelector('[aria-label="Leave rail top out of the message"]'));
  assert.deepEqual(chips(),['railtop↺','AcarriageFace']);
  await click(document.querySelector('[aria-label="Include rail top"]'));
  harness.viewport.capture=options=>{harness.viewportCapture=options;return {image:'iVBORw0KGgo='};};
  await submitPrompt('Make A flush with B');await flush();
  const start=harness.calls.find(([name])=>name==='agent_start')?.[1];
  assert.deepEqual(start.references,[rail,secondFace]);
  assert.equal(start.image,'iVBORw0KGgo=');
  assert.equal(harness.viewportCapture.dimensions,false,'The reference screenshot stays uncluttered');
  // Sending clears the composer selection; rebuild it, then shift-click removes one pick.
  assert.equal(document.querySelector('.composer-references'),null);
  await act(async()=>{harness.select(rail);});
  await act(async()=>{harness.viewport.onSelect(carriage,'additive');});
  assert.deepEqual(chips(),['Arailtop','Bcarriage']);
  await act(async()=>{harness.viewport.onSelect(carriage,'additive');});
  assert.deepEqual(chips(),['Arailtop · parts/rail.py']);
  await act(async()=>{harness.select(null);});
  assert.equal(document.querySelector('.composer-references'),null);
});

test('fill selection aggregates faces into one reference chip while highlighting the whole region',async()=>{
  const chips=()=>[...document.querySelectorAll('.composer-references .reference-chip')].map(chip=>chip.textContent);
  const face0={revision:'r1',instance_id:'rail',entity_id:'face:0'};
  const face1={revision:'r1',instance_id:'rail',entity_id:'face:1'};
  const face2={revision:'r1',instance_id:'rail',entity_id:'face:2'};
  await act(async()=>{harness.viewport.onSelect(face0,'fill',[face0,face1,face2]);});
  assert.equal(chips().length,1,'Fill selection produces a single aggregated chip');
  assert.match(chips()[0],/railFace/);
  const refCall=harness.viewer.findLast(([name])=>name==='references');
  assert.ok(refCall,'Viewer receives references');
  assert.equal(refCall[1].length,3,'All three faces in the fill region are highlighted');
  assert.deepEqual(refCall[2],[face1,face2],'Only the primary face receives a letter badge');
  await submitPrompt('Move this face');await flush();
  const start=harness.calls.findLast(([name])=>name==='agent_start')?.[1];
  assert.equal(start.references.length,1,'Prompt attaches one aggregated reference');
  assert.deepEqual(start.references[0],{...face0,fill_entities:[face0,face1,face2]});
});

test('Assistant @ mentions show shorthand inline chips without a top folder summary',async()=>{
  const prompt=document.getElementById('model-prompt');
  await act(async()=>{prompt.focus();});
  await setValue(prompt,'Tidy @parts');
  const picker=document.querySelector('.mention-picker');
  assert.ok(picker,'Typing @ opens the file and folder picker');
  const options=[...picker.querySelectorAll('.mention-option')].map(option=>option.textContent);
  assert.ok(options.some(option=>option.startsWith('parts')&&option.endsWith('folder')),'The project folder is offered');
  const rail=[...picker.querySelectorAll('.mention-option')].find(option=>option.querySelector('.mention-option-name')?.textContent==='rail.py');
  assert.equal(rail?.querySelector('.mention-option-path')?.textContent,'parts','A file row shows its name above its directory');
  await click(picker.querySelector('.mention-option'));
  assert.equal(document.querySelector('.mention-picker'),null,'Choosing a path closes the picker');
  const folderChip=prompt.querySelector('.req-chip.folder-chip');
  assert.ok(folderChip,'The chosen folder renders as an inline chip');
  assert.equal(folderChip.textContent,'parts');
  assert.equal(folderChip.title,'parts');
  assert.equal(document.querySelector('.composer-folder-references'),null,'Embedded mentions are not duplicated in a top folder summary');
  await act(async()=>{document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true}));});await flush();
  const start=harness.calls.find(([name])=>name==='agent_start')?.[1];
  assert.equal(start.prompt,'Tidy @parts ');
  assert.deepEqual(start.folders,['parts']);
  await setValue(prompt,'Inspect @rail');
  const fileOption=[...document.querySelectorAll('.mention-picker .mention-option')].find(option=>option.getAttribute('title')==='parts/rail.py');
  assert.ok(fileOption,'Files inside the folder are selectable');
  await click(fileOption);
  const fileChip=prompt.querySelector('.req-chip');
  assert.ok(fileChip,'The chosen file renders as an inline shorthand chip');
  assert.equal(fileChip.textContent,'rail.py');
  assert.equal(fileChip.title,'parts/rail.py');
  assert.equal(document.querySelector('.composer-folder-references'),null,'Embedded file mentions do not summarize their parent folder at top');
});

test('chat history searches date groups and supports keyboard selection and dismissal',async()=>{
  const today=new Date();today.setHours(12,0,0,0);
  const timestamp=days=>{const date=new Date(today);date.setDate(date.getDate()-days);return date.getTime();};
  const chats=[['current','Rail dimensions',0],['motor','Motor setup',1],['hinge','Hinge clearance',4],['old','First design',20]].map(([id,title,days])=>({id,title,created_at:timestamp(days),updated_at:timestamp(days),message_count:2}));
  let activeId='current';const original=harness.invoke.bind(harness),selections=[];
  const reply=()=>({active_chat_id:activeId,chats,messages:[{role:'assistant',text:`Conversation ${activeId}`}],turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return reply();
    if(command==='agent_chat'){selections.push(args.chatId);activeId=args.chatId;return reply();}
    if(command==='agent_search_chats')return {hits:args.query==='thread'?[{chat_id:'hinge',role:'assistant',before:'…cut the ',match:'thread',after:' deeper'}]:[]};
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const trigger=()=>document.querySelector('[aria-label="Chat history"]');
  const popup=()=>document.querySelector('.chat-history-popover');
  await click(trigger());
  assert.equal(document.activeElement.getAttribute('aria-label'),'Search chats');
  assert.deepEqual([...popup().querySelectorAll('.chat-history-date')].map(node=>node.textContent),['Today','Yesterday','Previous 7 days','Older']);
  assert.equal(popup().querySelectorAll('[role="option"]').length,4);
  await setValue(popup().querySelector('input'),'thread');
  assert.doesNotMatch(popup().textContent,/No matching chats/);
  await flush(150);
  assert.equal(popup().querySelectorAll('[role="option"]').length,1);
  assert.equal(popup().querySelector('.chat-history-snippet').textContent,'Cadpad: …cut the thread deeper');
  assert.equal(popup().querySelector('.chat-history-snippet mark').textContent,'thread');
  await setValue(popup().querySelector('input'),'not found');
  await flush(150);
  assert.match(popup().textContent,/No matching chats/);
  await setValue(popup().querySelector('input'),'motor');
  assert.equal(popup().querySelectorAll('[role="option"]').length,1);
  await act(async()=>popup().querySelector('input').dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
  await flush();
  assert.deepEqual(selections,['motor']);assert.ok(!popup());
  assert.match(document.querySelector('.conversation').textContent,/Conversation motor/);
  await click(trigger());
  await act(async()=>document.activeElement.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true,cancelable:true})));
  assert.equal(popup().querySelector('.highlighted').textContent,'Motor setup');
  await act(async()=>document.activeElement.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
  assert.ok(!popup());assert.equal(document.activeElement,trigger());
  await click(trigger());
  await act(async()=>document.body.dispatchEvent(new dom.window.Event('pointerdown',{bubbles:true})));
  assert.ok(!popup());
});

test('closing a completed chat keeps it in the history dropdown and reopens it',async()=>{
  const messages={'chat-open':[{role:'assistant',text:'Still open.'}],'chat-done':[{role:'assistant',text:'Bracket finished.'}]};
  let chats=[
    {id:'chat-open',title:'Open chat',created_at:1,updated_at:3,message_count:2},
    {id:'chat-done',title:'Finished bracket',created_at:1,updated_at:2,message_count:4,archived:true},
  ];
  let activeId='chat-open';
  const original=harness.invoke.bind(harness);
  const reply=()=>({active_chat_id:activeId,chats:structuredClone(chats),messages:structuredClone(messages[activeId]||[]),turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='remove'){
        const chat=chats.find(item=>item.id===args.chatId);
        if(chat)chat.archived=true;
        if(activeId===args.chatId)activeId=chats.find(item=>!item.archived&&item.message_count>0)?.id??'empty-chat';
      }else if(args.action==='restore'){
        const chat=chats.find(item=>item.id===args.chatId);
        if(chat)delete chat.archived;
      }else if(args.action==='select'){
        const chat=chats.find(item=>item.id===args.chatId);
        if(!chat||chat.archived)throw new Error('This chat does not belong to the current project');
        activeId=args.chatId;
      }
      return reply();
    }
    if(command==='agent_conversation')return reply();
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const tabs=()=>[...document.querySelectorAll('#panel-assistant-dock .dock-tab [role="tab"]')].map(tab=>tab.dataset.tab);
  const trigger=()=>document.querySelector('[aria-label="Chat history"]');
  const options=()=>[...document.querySelectorAll('.chat-history-popover [role="option"]')].map(option=>option.textContent);
  assert.deepEqual(tabs(),['chat-open']);
  await click(trigger());
  assert.deepEqual(options(),['Open chat','Finished bracket']);
  await click(trigger());
  await click(document.querySelector('[aria-label="Close Open chat tab"]'));
  await flush();
  assert.deepEqual(tabs(),[],'Closing the tab leaves the conversation out of the tab strip');
  await click(trigger());
  assert.deepEqual(options(),['Open chat','Finished bracket'],'The closed chat stays in history with chats closed earlier');
  await click([...document.querySelectorAll('.chat-history-popover [role="option"]')].find(option=>option.textContent==='Open chat'));
  await flush();
  assert.deepEqual(tabs(),['chat-open']);
  assert.match(document.querySelector('.conversation').textContent,/Still open/);
  assert.deepEqual(harness.calls.filter(([command])=>command==='agent_chat').map(([,args])=>[args.action,args.chatId]),[['remove','chat-open'],['restore','chat-open'],['select','chat-open']]);
});

test('assistant chat tabs can split beside each other like other panes',async()=>{
  const chats=[{id:'chat-1',title:'Rail dimensions',created_at:1,updated_at:2,message_count:2},{id:'chat-2',title:'Motor setup',created_at:3,updated_at:4,message_count:2}];
  const messages={'chat-1':[{role:'user',text:'Make the rail longer'},{role:'assistant',text:'Rail updated.'}],'chat-2':[{role:'user',text:'Set up the motor'},{role:'assistant',text:'Motor configured.'}]};
  chats.push(...Array.from({length:40},(_,index)=>({id:`history-${index}`,title:`History ${index}`,created_at:1,updated_at:1,message_count:100})));
  const reads=[];
  let activeId='chat-1';const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){
      if(args.chatId)reads.push(args.chatId);
      const id=args.chatId||activeId;
      return {active_chat_id:activeId,chats:structuredClone(chats),messages:structuredClone(messages[id]||[]),turn:null};
    }
    if(command==='agent_chat'){activeId=args.action==='select'?args.chatId:activeId;return {active_chat_id:activeId,chats:structuredClone(chats),messages:structuredClone(messages[activeId]||[]),turn:null};}
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  assert.deepEqual(reads,[],'Hidden saved chats must not be fetched');
  assert.equal(document.querySelectorAll('.assistant-chat-pane').length,1,'Only a visible conversation is mounted');
  const dock=document.querySelector('#panel-assistant-dock .dock-area');
  assert.ok(dock);
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-group').length,1);
  const tab=document.querySelector('#panel-assistant-dock .dock-tab [data-tab="chat-2"]')?.closest('.dock-tab');
  const body=document.querySelector('#panel-assistant-dock .dock-body');
  assert.ok(tab&&body);
  body.getBoundingClientRect=()=>({left:0,top:0,width:400,height:600,right:400,bottom:600,x:0,y:0,toJSON(){}});
  const transfer={types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab:'chat-2',area:'chats'}),setData(){},effectAllowed:'move',dropEffect:'move'};
  await act(async()=>{
    const start=new dom.window.Event('dragstart',{bubbles:true,cancelable:true});
    Object.defineProperty(start,'dataTransfer',{value:transfer});
    tab.dispatchEvent(start);
    const over=new dom.window.Event('dragover',{bubbles:true,cancelable:true});
    Object.defineProperty(over,'dataTransfer',{value:transfer});
    Object.defineProperty(over,'clientX',{value:350});
    Object.defineProperty(over,'clientY',{value:300});
    body.dispatchEvent(over);
    const drop=new dom.window.Event('drop',{bubbles:true,cancelable:true});
    Object.defineProperty(drop,'dataTransfer',{value:transfer});
    Object.defineProperty(drop,'clientX',{value:350});
    Object.defineProperty(drop,'clientY',{value:300});
    body.dispatchEvent(drop);
    await new Promise(resolve=>setTimeout(resolve,20));
  });
  assert.ok(document.querySelector('#panel-assistant-dock .dock-split'),'Dropping a chat on a pane edge creates a split');
  assert.ok(document.querySelectorAll('#panel-assistant-dock .dock-group').length>=2);
  assert.match(document.querySelector('#panel-assistant-dock').textContent,/Rail updated/);
  assert.match(document.querySelector('#panel-assistant-dock').textContent,/Motor configured/);
  assert.deepEqual(reads,['chat-2'],'Splitting loads just the newly visible chat');
  const dropChat=async(body,x)=>{
    body.getBoundingClientRect=()=>({left:0,top:0,width:400,height:600,right:400,bottom:600});
    await act(async()=>{
      const event=new dom.window.Event('drop',{bubbles:true,cancelable:true});
      Object.defineProperties(event,{dataTransfer:{value:transfer},clientX:{value:x},clientY:{value:300}});
      body.dispatchEvent(event);
    });
    await flush();
  };
  for(let cycle=0;cycle<3;cycle++){
    const first=document.querySelector('#panel-assistant-dock .dock-body');
    await dropChat(first,200);
    await click(document.querySelector('#panel-assistant-dock [data-tab="chat-1"]'));
    assert.equal(document.querySelectorAll('.assistant-chat-pane').length,1,'Joining releases the hidden conversation DOM');
    assert.doesNotMatch(document.querySelector('#panel-assistant-dock').textContent,/Motor configured/);
    await dropChat(document.querySelector('#panel-assistant-dock .dock-body'),350);
    assert.equal(document.querySelectorAll('.assistant-chat-pane').length,2);
    assert.equal(reads.length,cycle+2,'Reopening a hidden pane reloads its evicted message bodies');
  }
});

test('a reply in an unselected split pane streams, stops and lands there',async()=>{
  const chats=[{id:'chat-1',title:'Rail',created_at:1,updated_at:2,message_count:1},{id:'chat-2',title:'Motor',created_at:3,updated_at:4,message_count:1}];
  const messages={'chat-1':[{role:'user',text:'Make the rail longer'}],'chat-2':[{role:'user',text:'Set up the motor'}]};
  const turns={'chat-1':null,'chat-2':{...agentTurn('motor-turn','workspace-1'),chat_id:'chat-2'}};
  const original=harness.invoke.bind(harness),stopped=[];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){const id=args.chatId||'chat-1';return structuredClone({active_chat_id:'chat-1',chats,messages:messages[id],turn:turns[id]});}
    if(command==='agent_stop'){stopped.push(args.turnId);return {...turns['chat-2'],state:'cancelling'};}
    return original(command,args);
  };
  const send=event=>act(async()=>{harness.agent.onmessage({workspace_id:'workspace-1',turn_id:'motor-turn',...event});});
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const tab=document.querySelector('#panel-assistant-dock .dock-tab [data-tab="chat-2"]').closest('.dock-tab');
  const body=document.querySelector('#panel-assistant-dock .dock-body');
  body.getBoundingClientRect=()=>({left:0,top:0,width:400,height:600,right:400,bottom:600});
  const transfer={types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab:'chat-2',area:'chats'}),setData(){},effectAllowed:'move',dropEffect:'move'};
  await act(async()=>{for(const [target,type] of [[tab,'dragstart'],[body,'dragover'],[body,'drop']]){
    const event=new dom.window.Event(type,{bubbles:true,cancelable:true});
    Object.defineProperties(event,{dataTransfer:{value:transfer},clientX:{value:200},clientY:{value:580}});
    target.dispatchEvent(event);
  }});
  await flush();
  const pane=id=>document.querySelector(`.assistant-chat-pane[data-chat-id="${id}"]`);
  assert.ok(pane('chat-1')&&pane('chat-2'),'Both chats are visible');
  assert.ok(pane('chat-2').querySelector('.streaming'),'A reply already running shows when its pane opens');
  turns['chat-2']={...turns['chat-2'],text:'Placing',steps:[{kind:'text',text:'Placing'}]};
  await send({kind:'progress',turn:turns['chat-2']});
  await send({kind:'text_delta',delta:' the motor'});
  assert.match(pane('chat-2').querySelector('.streaming').textContent,/Placing the motor/);
  assert.ok(!pane('chat-1').querySelector('.streaming'),'The selected chat stays idle');
  assert.ok(!pane('chat-1').querySelector('[aria-label="Stop assistant"]'));
  await click(pane('chat-2').querySelector('[aria-label="Stop assistant"]'));
  assert.deepEqual(stopped,['motor-turn'],'Stop acts on its own pane');
  messages['chat-2'].push({role:'assistant',text:'Motor placed.'});
  turns['chat-2']={...turns['chat-2'],state:'succeeded'};
  await send({kind:'turn_finished',turn:turns['chat-2']});await flush();
  assert.match(pane('chat-2').textContent,/Motor placed\./);
  assert.ok(!pane('chat-2').querySelector('.streaming'));
  assert.doesNotMatch(pane('chat-1').textContent,/Motor placed/);
});


test('requirement model tokens in a chat message render as reference chips',async()=>{
  const original=harness.invoke.bind(harness);
  const text='Create a requirement for the project model frame:\n@[Frame](parts/tensioner/crank_screw/v1/mount.py#frame) must attach to @[beam_far.step](parts/base/frame/v5/assembled/beam_far.step#$file)';
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {active_chat_id:'req-chat',chats:[{id:'req-chat',title:'Requirement',message_count:1}],messages:[{role:'user',text}],turn:null};
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const message=document.querySelector('.chat-message.user');
  assert.ok(message);
  const chips=[...message.querySelectorAll('.req-chip')];
  assert.deepEqual(chips.map(chip=>chip.textContent),['Frame','beam_far.step']);
  assert.equal(chips[0].title,'parts/tensioner/crank_screw/v1/mount.py');
  assert.equal(chips[1].title,'parts/base/frame/v5/assembled/beam_far.step');
  assert.doesNotMatch(message.querySelector('p').textContent,/@\[|\]\(/);
});
test('clicking model references in chat messages reopens the referenced model',async()=>{
  const original=harness.invoke.bind(harness);
  const opened=[];
  const files=[
    {path:'parts/rail.py',description:'Rail',builders:[{id:'rail',label:'rail',available:true,reason:'',line:1,kind:'part'}],diagnostic:null},
    {path:'parts/base.stl',description:'Base',builders:[{id:'$file',label:'base.stl',available:true,reason:'',line:1,kind:'model_file'}],diagnostic:null},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='work_on_project_builder'){opened.push({entry:args.entry,builder:args.builder});return {id:'open-job',state:'succeeded'};}
    if(command==='agent_conversation')return {
      active_chat_id:'ref-chat',
      chats:[{id:'ref-chat',title:'References',message_count:2}],
      messages:[
        {
          role:'user',
          text:'Update @[Rail](parts/rail.py#rail) and @parts/base.stl',
          references:[{letter:'A',instance_id:'rail',entity_id:'face:1',part:'rail',label:'Top',file:'parts/rail.py',line:4},{letter:'B',instance_id:'base-rail',entity_id:'part:0',part:'Base/rail',label:'Object',model_entry:{entry:'parts/base.stl',builder:'$file'}}],
        },
        {role:'assistant',text:'Updated `parts/rail.py`.'},
      ],
      turn:null,
    };
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const user=document.querySelector('.chat-message.user');
  const assistant=document.querySelector('.chat-message.assistant');
  assert.ok(user&&assistant);
  const textChips=[...user.querySelectorAll('.req-chip.is-link')];
  assert.deepEqual(textChips.map(chip=>chip.textContent),['Rail','@parts/base.stl']);
  await click(textChips[0]);
  await click(textChips[1]);
  const geoChip=user.querySelector('.message-references .reference-chip.is-link');
  assert.ok(geoChip,'Geometry reference chip with a model file is clickable');
  assert.deepEqual([...user.querySelectorAll('.message-references .reference-chip')].map(chip=>chip.textContent),['ArailTop','BBase/railObject'],'Parts sharing a short name keep their full names');
  await click(geoChip);
  await click(user.querySelectorAll('.message-references button.reference-chip')[1]);
  const replyLink=assistant.querySelector('.md-model-link');
  assert.ok(replyLink,'Model path in assistant reply is clickable');
  assert.equal(replyLink.textContent,'parts/rail.py');
  await click(replyLink);
  assert.deepEqual(opened,[
    {entry:'parts/rail.py',builder:'rail'},
    {entry:'parts/base.stl',builder:'$file'},
    {entry:'parts/rail.py',builder:'rail'},
    {entry:'parts/base.stl',builder:'$file'},
    {entry:'parts/rail.py',builder:'rail'},
  ]);
});
test('Model History steps through versions and releases temporary rebuilds',async()=>{
  let finishRebuild;
  const original=harness.invoke.bind(harness);
  const row=(revision,label,current)=>({label,revision,workspace:'view-1',current,parts:1,created_at:1000});
  harness.invoke=async(command,args)=>{
    if(!['project_source_index','model_timeline','open_model_version','close_requirement_replay'].includes(command))return original(command,args);
    harness.calls.push([command,args]);
    if(command==='project_source_index')return {files:[{path:'carriage.stl',builders:[{id:'$file',label:'carriage.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='model_timeline')return {entries:[row('old','Initial model',false),row('new','Adjusted width',true)],truncated:false};
    if(command==='close_requirement_replay')return true;
    const temporary=args.revision==='old';
    if(temporary)await new Promise(resolve=>{finishRebuild=resolve;});
    return {workspace:temporary?'preview-1':args.workspace,revision:temporary?'preview-rev':args.revision,temporary,model:structuredClone(harness.project.model)};
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  const model=document.querySelector('.library-part-link[title="carriage.stl"]');
  await act(async()=>model.dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:20,clientY:20})));
  await click(button('Model History…'));await flush(60);
  const dialog=document.querySelector('.timeline[role="dialog"]');
  assert.match(dialog.textContent,/Version 2 of 2/);
  assert.match(dialog.textContent,/Adjusted width/);
  assert.deepEqual(harness.calls.find(([name])=>name==='model_timeline')[1],{workspace:'workspace-1',entry:'carriage.stl',builder:'$file'});
  await click(dialog.querySelector('[aria-label="Previous version"]'));await flush(500);
  assert.match(dialog.querySelector('.build-preview-label').textContent,/Loading version 1/,'the shown version stays while the next one loads');
  assert.equal(dialog.querySelector('.timeline-loading'),null,'nothing covers the model');
  await act(async()=>finishRebuild());await flush(60);
  assert.equal(dialog.querySelector('.build-preview-label'),null);
  assert.match(dialog.textContent,/Version 1 of 2/);
  assert.match(dialog.textContent,/First version/);
  assert.match(dialog.textContent,/Rebuilt from saved source/);
  assert.ok(harness.calls.some(([name,args])=>name==='close_requirement_replay'&&args.workspace==='preview-1'));
});
test('cadpad: links in assistant replies save exports and open models; other links stay inert',async()=>{
  const original=harness.invoke.bind(harness);
  const opened=[],exported=[];
  const handle='0123456789abcdef0123456789abcdef.stl';
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'parts/rail.py',description:'Rail',builders:[{id:'rail',label:'rail',available:true,reason:'',line:1,kind:'part'}],diagnostic:null}]};
    if(command==='work_on_project_builder'){opened.push({entry:args.entry,builder:args.builder});return {id:'open-job',state:'succeeded'};}
    if(command==='export'){exported.push({revision:args.revision,handle:args.handle,format:args.format});return {name:'knob.stl'};}
    if(command==='agent_conversation')return {
      active_chat_id:'link-chat',
      chats:[{id:'link-chat',title:'Links',message_count:2}],
      messages:[
        {role:'user',text:'Export it'},
        {role:'assistant',text:`[Save the knob STL](cadpad:export/rev-7/${handle}) · [Open the rail](cadpad:model/parts/rail.py#rail) · [Elsewhere](https://example.com) · [Bad](cadpad://w/r/${handle})`},
      ],
      turn:null,
    };
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const assistant=document.querySelector('.chat-message.assistant');
  const actions=[...assistant.querySelectorAll('button.md-link.is-action')];
  assert.deepEqual(actions.map(link=>link.textContent),['Save the knob STL','Open the rail']);
  assert.deepEqual([...assistant.querySelectorAll('span.md-link')].map(link=>link.textContent),['Elsewhere','Bad']);
  await click(actions[0]);await flush();
  await click(actions[1]);await flush();
  assert.deepEqual(exported,[{revision:'rev-7',handle,format:'STL'}]);
  assert.deepEqual(opened,[{entry:'parts/rail.py',builder:'rail'}]);
});
test('point_out labels the canvas, and its link in a reply shows that geometry again',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command!=='agent_conversation')return original(command,args);
    return {
      active_chat_id:'show-chat',chats:[{id:'show-chat',title:'Show',message_count:2}],turn:null,
      messages:[{role:'user',text:'what foot?'},{role:'assistant',text:'The [foot](cadpad:show/r1/2/arm%20%28left%29=face:3,face:4&base=part:0) and the [old foot](cadpad:show/r0/1/base=part:0), not [this](cadpad:show/r1/1/base=script:1).'}],
    };
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const drawn=()=>harness.viewer.filter(([name])=>name==='callouts');
  const entity={revision:'r1',instance_id:'base',entity_id:'face:1'};
  await act(async()=>harness.view.onmessage({id:'point',workspace_id:'workspace-1',revision:'r1',command:'point_out',arguments:{marks:[{label:'foot',entities:[entity]}],view:'bottom'}}));await flush();
  const reply=harness.calls.findLast(([name,args])=>name==='complete_view'&&args.requestId==='point')[1].reply;
  assert.deepEqual(reply,{data:{workspace_id:'workspace-1',revision:'r1',missing:[]}});
  assert.equal(drawn().at(-1)[1][0].label,'foot');
  assert.deepEqual(drawn().at(-1)[2],{frame:true,view:'bottom'});
  assert.deepEqual([...document.querySelectorAll('.callout-banner .review-key')].map(item=>item.textContent),['foot']);
  const toggle=()=>document.querySelector('.callout-banner .review-key');
  await click(toggle());
  assert.equal(toggle().getAttribute('aria-pressed'),'false');
  assert.deepEqual(drawn().at(-1).slice(1),[[],undefined]);
  await click(toggle());
  assert.equal(toggle().getAttribute('aria-pressed'),'true');
  assert.deepEqual(drawn().at(-1)[1][0].entities,[entity]);
  assert.equal(drawn().at(-1)[2],undefined,'the camera stays put');
  await click(document.querySelector('.clear-callouts'));
  assert.deepEqual(drawn().at(-1)[1],[]);
  assert.equal(document.querySelector('.clear-callouts'),null);
  const links=[...document.querySelectorAll('.chat-message.assistant button.is-callout')];
  assert.deepEqual(links.map(link=>link.textContent),['foot','old foot']);
  await click(links[0]);
  assert.deepEqual(drawn().at(-1)[1][0].entities,[
    {revision:'r1',instance_id:'arm (left)',entity_id:'face:3'},
    {revision:'r1',instance_id:'arm (left)',entity_id:'face:4'},
    {revision:'r1',instance_id:'base',entity_id:'part:0'},
  ]);
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
  assert.deepEqual(drawn().at(-1)[1],[]);
  assert.equal(document.querySelector('.callout-banner'),null);
  const count=drawn().length;
  await click(links[1]);
  assert.equal(drawn().length,count);
  assert.match(document.body.textContent,/changed since this reply/);
});
test('show_motion plays in the canvas, and its link in a reply plays it again',async()=>{
  const plan={id:'0123456789abcdef',workspace_id:'workspace-1',revision:'r1',title:'Lid opening',assumed:true,duration_s:2,
    steps:[{label:'Lid swings open',start_s:0,end_s:1,axes:[]},{label:'Latch slides',start_s:1,end_s:2,axes:[]}],
    frames:[{time_s:0,poses:{}},{time_s:2,poses:{}}]};
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='replay_motion'){harness.calls.push([command,args]);if(args.id!==plan.id)throw {code:'STALE_ENTITY',message:'The model changed since this motion was made'};return plan;}
    if(command!=='agent_conversation')return original(command,args);
    return {
      active_chat_id:'motion-chat',chats:[{id:'motion-chat',title:'Motion',message_count:2}],turn:null,
      messages:[{role:'user',text:'how does it open?'},{role:'assistant',text:'[Lid opening](cadpad:motion/0123456789abcdef), [older](cadpad:motion/fedcba9876543210), not [this](cadpad:motion/../x).'}],
    };
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const shown=()=>harness.viewer.filter(([name])=>name==='motion');
  const banner=()=>document.querySelector('.motion-banner');
  const entity={revision:'r1',instance_id:'base',entity_id:'face:1'};
  await act(async()=>harness.view.onmessage({id:'point',workspace_id:'workspace-1',revision:'r1',command:'point_out',arguments:{marks:[{label:'foot',entities:[entity]}]}}));await flush();
  await act(async()=>harness.view.onmessage({id:'move',workspace_id:'workspace-1',revision:'r1',command:'show_motion',arguments:{plan}}));await flush();
  const reply=harness.calls.findLast(([name,args])=>name==='complete_view'&&args.requestId==='move')[1].reply;
  assert.deepEqual(reply,{data:{workspace_id:'workspace-1',revision:'r1'}});
  assert.equal(document.querySelector('.clear-callouts'),null,'the movement takes the place of the labels');
  assert.equal(shown().at(-1)[1],plan);
  assert.match(banner().textContent,/Assumed movement/);
  await setValue(banner().querySelector('input[type=range]'),'1.5');
  assert.equal(shown().at(-1)[2],1.5);
  assert.match(banner().textContent,/Latch slides2\/2/);
  assert.equal(banner().querySelector('.motion-play').getAttribute('aria-label'),'Play','scrubbing pauses');
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
  assert.equal(banner(),null);
  assert.equal(shown().at(-1)[1],null,'the parts go back');
  const links=[...document.querySelectorAll('.chat-message.assistant button.is-motion')];
  assert.deepEqual(links.map(link=>link.textContent),['Lid opening','older']);
  await click(links[0]);await flush();
  assert.ok(banner());
  assert.deepEqual(harness.calls.findLast(([name])=>name==='replay_motion')[1],{workspace:'workspace-1',id:plan.id});
  await click(document.querySelector('.close-motion'));
  await click(links[1]);await flush();
  assert.equal(banner(),null);
  assert.match(document.body.textContent,/changed since this motion was made/);
});
test('the Movements menu plays a movement of the open model',async()=>{
  const button=()=>document.querySelector('.movement-picker');
  assert.equal(button(),null,'no movements, no button');
  const plan={id:'joint:lid',workspace_id:'workspace-1',revision:'r1',title:'Lid',assumed:false,duration_s:1,
    steps:[{label:'To one end',start_s:0,end_s:1,axes:[]}],frames:[{time_s:0,poses:{}},{time_s:1,poses:{}}]};
  const original=harness.invoke.bind(harness);
  let removed=false;
  harness.invoke=async(command,args)=>{
    if(command==='list_motions')return {workspace_id:'workspace-1',revision:'r1',motions:[...(removed?[]:[{id:'0123456789abcdef',title:'Lid opening',source:'saved'}]),{id:plan.id,title:plan.title,source:'joint'}]};
    if(command==='hide_motion'){harness.calls.push([command,args]);removed=true;return;}
    if(command==='replay_motion'){harness.calls.push([command,args]);return plan;}
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  const menu=()=>document.querySelector('.movement-menu'),titles=()=>[...menu().querySelectorAll('[role=menuitem]')].map(item=>item.textContent);
  await click(button());
  assert.deepEqual(titles(),['Lid opening','Lid']);
  assert.equal(menu().querySelectorAll('.movement-remove').length,1,'a joint belongs to the model');
  await click(menu().querySelectorAll('[role=menuitem]')[1]);await flush();
  assert.equal(menu(),null);
  assert.deepEqual(harness.calls.findLast(([name])=>name==='replay_motion')[1],{workspace:'workspace-1',id:plan.id});
  assert.ok(document.querySelector('.motion-banner'));
  assert.equal(document.querySelector('.motion-play').getAttribute('aria-label'),'Pause','it plays on its own');
  assert.ok(button().classList.contains('active'));
  await click(button());
  await click(menu().querySelector('.movement-remove'));await flush();
  assert.deepEqual(harness.calls.findLast(([name])=>name==='hide_motion')[1],{workspace:'workspace-1',id:'0123456789abcdef'});
  assert.deepEqual(titles(),['Lid'],'the menu stays open without the removed row');
  await act(async()=>document.activeElement.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
  assert.equal(menu(),null);
  assert.ok(document.querySelector('.motion-banner'),'Escape closes only the menu, and removing does not stop what is playing');
});
test('inline folder mentions render in the message text without repeating a summary chip at the end',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {
      active_chat_id:'folder-chat',
      chats:[{id:'folder-chat',title:'Folders',message_count:2}],
      messages:[
        {role:'user',text:'sorry it’s meant to be\n@parts/base/frame/v5',folders:['parts/base/frame/v5']},
        {role:'user',text:'also check this',folders:['parts/other']},
      ],
      turn:null,
    };
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const users=[...document.querySelectorAll('.chat-message.user')];
  assert.equal(users.length,2);
  assert.equal(users[0].querySelector('.req-chip.folder-chip')?.textContent,'@parts/base/frame/v5');
  assert.equal(users[0].querySelector('.message-references .folder-chip'),null);
  assert.equal(users[1].querySelector('.message-references .folder-chip')?.textContent,'parts/other');
});
test('Assistant @ mentions include STL and STEP model files from the source index',async()=>{
  const original=harness.invoke.bind(harness);
  const files=[
    {path:'parts/base/frame/v5/assembled/beam_near.stl',description:'beam_near.stl',builders:[{id:'$file',label:'beam_near.stl',available:true,reason:'',line:1,kind:'model_file'}],diagnostic:null},
    {path:'parts/base/frame/v5/assembled/beam_near.step',description:'beam_near.step',builders:[{id:'$file',label:'beam_near.step',available:true,reason:'',line:1,kind:'model_file'}],diagnostic:null},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  const prompt=document.getElementById('model-prompt');
  await act(async()=>{prompt.focus();});
  await setValue(prompt,'Check @beam');
  const picker=document.querySelector('.mention-picker');
  assert.ok(picker,'Typing @beam opens the mention picker');
  const options=[...picker.querySelectorAll('.mention-option')].map(option=>option.textContent);
  assert.ok(options.some(option=>option.includes('beam_near')&&option.includes('STL + STEP')),'Indexed STL/STEP models appear in @ mentions');
});
test('Assistant @ mentions include individual Python models from multi-model files',async()=>{
  const original=harness.invoke.bind(harness);
  const files=[
    {
      path:'towers/v3/modular_tower.py',
      description:'Modular tower parts',
      builders:[
        {id:'build_parts',label:'build_parts',available:true,reason:'',line:10,kind:'part'},
        {id:'cam_shoe',label:'cam_shoe',available:true,reason:'',line:30,kind:'part'},
        {id:'cartridge_body',label:'cartridge_body',available:true,reason:'',line:60,kind:'part'},
        {id:'chassis',label:'chassis',available:true,reason:'',line:90,kind:'part'},
      ],
      diagnostic:null,
    },
  ];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  const prompt=document.getElementById('model-prompt');
  await act(async()=>{prompt.focus();});
  await setValue(prompt,'fit into @cartridge body');
  const picker=document.querySelector('.mention-picker');
  assert.ok(picker,'Typing @cartridge body opens the mention picker');
  const row=picker.querySelector('.mention-option');
  assert.equal(row?.querySelector('.mention-option-name')?.textContent,'Cartridge body');
  assert.equal(row?.querySelector('.mention-option-path')?.textContent,'towers/v3/modular_tower.py');
  await click(row);
  assert.equal(document.querySelector('.mention-picker'),null,'Picking the Python model closes the picker');
  const chip=prompt.querySelector('.req-chip');
  assert.equal(chip?.textContent,'Cartridge body');
  assert.equal(chip?.dataset.raw,'@towers/v3/modular_tower.py#cartridge_body');
  harness.calls.length=0;
  await act(async()=>{document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true}));});await flush();
  const start=harness.calls.find(([name])=>name==='agent_start')?.[1];
  assert.equal(start?.prompt,'fit into @towers/v3/modular_tower.py#cartridge_body ');
  assert.deepEqual(start?.folders,['towers/v3']);
});
test('resending an edited chat message keeps its image and geometry references',async()=>{
  const image='iVBORw0KGgo=';
  const references=[{letter:'',instance_id:'rail',entity_id:'face:2',part:'rail',label:'Top'}];
  const original=harness.invoke.bind(harness);
  let messages=[{role:'user',text:'Use this reference',image,references,checkpoint_revision:'checkpoint'},{role:'assistant',text:'Original reply'}];
  const conversation=()=>({active_chat_id:'edit-chat',chats:[{id:'edit-chat',title:'Reference',message_count:messages.length}],messages,turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return conversation();
    if(command==='restore_checkpoint')return {id:'restore',state:'succeeded'};
    if(command==='project')return {...harness.project,revision:'restored'};
    if(command==='agent_chat'&&args.action==='rewind:0'){messages=[];return conversation();}
    if(command==='agent_start')messages=[{role:'user',text:args.prompt,image:args.image,references:args.references.length?references:[]}];
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  await click(document.querySelector('.user-message-actions .message-revert'));
  await setValue(document.querySelector('.message-edit textarea'),'Use this reference for the bracket');
  await click(document.querySelector('.message-edit .primary-button'));await flush();
  const start=harness.calls.findLast(([name])=>name==='agent_start')?.[1];
  assert.equal(start.prompt,'Use this reference for the bracket');
  assert.equal(start.chatId,'edit-chat');
  assert.equal(start.image,image);
  assert.deepEqual(start.references,[{revision:'restored',instance_id:'rail',entity_id:'face:2'}]);
  assert.equal(document.querySelector('.message-references img')?.getAttribute('src'),`data:image/png;base64,${image}`);
  assert.match(document.querySelector('.message-references')?.textContent,/railTop/);
  assert.equal(document.querySelectorAll('.chat-message.user .message-references').length,1,'Images and references share one group');
  const expand=document.querySelector('.message-references .image-chip-open');
  await click(expand);
  const preview=document.querySelector('dialog[aria-label="Attached image preview"]');
  assert.ok(preview?.open);
  assert.equal(preview.querySelector('img')?.getAttribute('src'),`data:image/png;base64,${image}`);
  await click(preview.querySelector('button[aria-label="Close image preview"]'));
  assert.equal(document.querySelector('dialog[aria-label="Attached image preview"]'),null);
  await click(expand);
  await act(async()=>document.querySelector('.message-image-preview').dispatchEvent(new dom.window.Event('cancel',{cancelable:true})));
  assert.equal(document.querySelector('dialog[aria-label="Attached image preview"]'),null);
});

test('dropping images onto the assistant pane attaches them all to the next prompt',async()=>{
  const originalCreate=globalThis.createImageBitmap;
  const originalGetContext=dom.window.HTMLCanvasElement.prototype.getContext;
  const originalToDataURL=dom.window.HTMLCanvasElement.prototype.toDataURL;
  globalThis.createImageBitmap=async()=>({width:8,height:8,close(){}});
  dom.window.HTMLCanvasElement.prototype.getContext=()=>({clearRect(){},drawImage(){}});
  const encoded=['iVBORw0KGgo=','iVBORw0KGgp=','iVBORw0KGgq='];let next=0;
  dom.window.HTMLCanvasElement.prototype.toDataURL=()=>`data:image/png;base64,${encoded[next++]}`;
  try{
    const pane=document.getElementById('panel-assistant-dock');
    assert.ok(pane);
    const file=new dom.window.File([Uint8Array.of(1,2,3)],'bracket.png',{type:'image/png'});
    const second=new dom.window.File([Uint8Array.of(4,5,6)],'bracket.png',{type:'image/png'});
    const transfer={types:['Files'],files:[file,second],items:[file,second].map(item=>({kind:'file',type:'image/png',getAsFile:()=>item})),dropEffect:'none'};
    const fire=(type)=>{const event=new dom.window.Event(type,{bubbles:true,cancelable:true});Object.defineProperty(event,'dataTransfer',{value:transfer});pane.dispatchEvent(event);};
    await act(async()=>{fire('dragenter');fire('dragover');await new Promise(resolve=>setTimeout(resolve,5));});
    assert.ok(pane.classList.contains('is-image-drop'));
    assert.match(pane.textContent,/Drop images to attach/);
    await act(async()=>{fire('drop');await new Promise(resolve=>setTimeout(resolve,30));});
    const names=()=>[...document.querySelectorAll('.composer-images .reference-part')].map(node=>node.textContent);
    assert.deepEqual(names(),['bracket.png','bracket 2.png']);
    transfer.files=[file];
    await act(async()=>{fire('drop');await new Promise(resolve=>setTimeout(resolve,30));});
    assert.deepEqual(names(),['bracket.png','bracket 2.png','bracket 3.png'],'A later drop adds to the attached images');
    await click(document.querySelector('button[aria-label="Remove attached image bracket 2.png"]'));
    assert.deepEqual(names(),['bracket.png','bracket 3.png']);
    const attach=document.querySelector('#panel-assistant-dock button[aria-label="Attach pictures"]'),picker=attach.nextElementSibling;
    let opened=0;picker.click=()=>{opened+=1;};
    await click(attach);assert.equal(opened,1,'The attach button opens the file picker');
    encoded.push('iVBORw0KGgr=');
    Object.defineProperty(picker,'files',{value:[new dom.window.File([Uint8Array.of(7)],'sketch.png',{type:'image/png'})],configurable:true});
    await act(async()=>{picker.dispatchEvent(new dom.window.Event('change',{bubbles:true}));await new Promise(resolve=>setTimeout(resolve,30));});
    assert.deepEqual(names(),['bracket.png','bracket 3.png','sketch.png'],'A chosen picture joins the attached images');
    await click(document.querySelector('button[aria-label="Remove attached image sketch.png"]'));
    await submitPrompt('Match this bracket silhouette');await flush();
    const start=harness.calls.findLast(([name])=>name==='agent_start')?.[1];
    assert.equal(start.image,'iVBORw0KGgo=');
    assert.deepEqual(start.images,['iVBORw0KGgo=','iVBORw0KGgq=']);
    assert.deepEqual(start.references,[]);
    assert.equal(document.querySelector('.composer-images'),null,'Sending clears the attached images');
  }finally{
    if(originalCreate)globalThis.createImageBitmap=originalCreate;else delete globalThis.createImageBitmap;
    dom.window.HTMLCanvasElement.prototype.getContext=originalGetContext;
    dom.window.HTMLCanvasElement.prototype.toDataURL=originalToDataURL;
  }
});

async function openAccountSettings(){
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  await click(document.querySelector('dialog.settings-dialog[open] [data-settings-tab="account"]')??document.querySelector('[data-settings-tab="account"]'));
}
const pastGeneration=()=>document.querySelector('.settings-cloud-history button');

test('Cadpad Cloud history loads past generations and opens the variant dialog for a selected one',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='cloud_settings')return {base_url:'https://api.cadpad.app',configured:true,credential_storage:'system_keychain'};
    if(command==='cloud_history'){
      harness.calls.push([command,args]);
      return [
        {id:'job-old',prompt:'old bracket',status:'succeeded',created_at:'2026-12-17T13:25:24Z'},
        {id:'job-failed',prompt:'failed run',status:'failed',created_at:'2026-12-17T12:00:00Z'},
      ];
    }
    if(command==='cloud_job'){
      harness.calls.push([command,args]);
      return {job_id:args.jobId,option_id:'opt_0',format:'step',entry_point:'model.step',source:'',assets:[],alternates:[]};
    }
    if(command==='cloud_prepare_variants'){
      harness.calls.push([command,args]);
      return [{option_id:'opt_0',label:'Option 1',error:'Couldn\'t import this option'}];
    }
    return original(command,args);
  };
  await mountWorkbench();
  assert.equal(document.getElementById('tab-image'),null,'there is no separate image tool');
  await openAccountSettings();
  const list=document.querySelector('.settings-cloud-history');
  assert.match(list?.textContent??'',/old bracket/);
  assert.doesNotMatch(list?.textContent??'',/failed run/);
  const item=pastGeneration();
  assert.ok(item,'completed generation renders in history');
  await click(item);
  await flush(30);
  const fetched=harness.calls.findLast(([name])=>name==='cloud_job');
  assert.ok(fetched,'selecting history fetches the generation');
  assert.equal(fetched[1].jobId,'job-old');
  assert.ok(harness.calls.some(([name])=>name==='cloud_prepare_variants'),'its variants are staged for preview');
  assert.match(document.querySelector('.cloud-variants-dialog')?.textContent??'',/Choose a generated model/);
});

test('a tab closes when its model file is deleted from disk, and stays marked while it has unsaved changes',async()=>{
  const original=harness.invoke.bind(harness),views=new Map(),gone=new Set();
  const files=['crank','lever'].map(id=>({path:`cad/${id}.py`,description:id,diagnostic:null,builders:[{id,label:`${id}()`,kind:'geometry_candidate',available:true,reason:'',line:1}]}));
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='missing_project_files')return args.paths.filter(file=>gone.has(file));
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id=`view-${args.builder}`;project.revision=`${args.builder}-r1`;project.saved_revision=project.revision;project.model_parent='workspace-1';project.model_source_dirty=args.builder==='lever';
      project.model_entry={entry:args.entry,builder:args.builder};
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.activity=[{id:'initial-build',state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();
  await flush(20);await expandModelFolders('cad');
  const open=async name=>{
    const row=[...document.querySelectorAll('#panel-model .library-part-link')].find(item=>item.querySelector('.library-model-name')?.textContent===name);
    assert.ok(row,`${name} is listed`);
    await act(async()=>row.dispatchEvent(new dom.window.MouseEvent('click',{bubbles:true,detail:2})));await flush(60);
  };
  const tab=name=>canvasTabs().find(item=>item.querySelector('span').textContent===name);
  await open('Crank');await open('Lever');
  assert.ok(tab('Crank')&&tab('Lever'));
  gone.add('cad/crank.py');gone.add('cad/lever.py');
  await act(async()=>window.dispatchEvent(new dom.window.Event('focus')));await flush(900);
  assert.equal(tab('Crank'),undefined,'a saved model closes');
  assert.match(document.querySelector('.app-toast').textContent,/Closed Crank\. Its file was deleted from disk\./);
  assert.match(tab('Lever').getAttribute('aria-label'),/deleted from disk/,'unsaved changes keep the tab');
  gone.clear();
  await act(async()=>window.dispatchEvent(new dom.window.Event('focus')));await flush(900);
  assert.equal(tab('Lever').getAttribute('aria-label'),null,'the mark goes when the file is back');
});

test('Cadpad Cloud history does not touch the focused model view',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'cad/crank.py',description:'Crank',diagnostic:null,builders:[{id:'crank',label:'crank()',kind:'geometry_candidate',available:true,reason:'',line:1}]}];
  let stageCalls=0;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id='view-crank';project.revision='crank-r1';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.model_entry={entry:args.entry,builder:args.builder};
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:'crank',instance_id:'crank',name:'crank'}];
      project.activity=[{id:'initial-build',state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    if(command==='cloud_settings')return {base_url:'https://api.cadpad.app',configured:true,credential_storage:'system_keychain'};
    if(command==='cloud_history')return [{id:'job-old',prompt:'old bracket',status:'succeeded',created_at:'2026-12-17T13:25:24Z'}];
    if(command==='cloud_job'){
      harness.calls.push([command,args]);
      return {job_id:args.jobId,option_id:'opt_0',format:'step',entry_point:'model.step',source:'',assets:[],alternates:[]};
    }
    if(command==='cloud_prepare_variants'){
      harness.calls.push([command,args]);
      return [{option_id:'opt_0',label:'Option 1',error:'Couldn\'t import this option'}];
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Crank'));
  await flush(30);
  assert.equal(harness.calls.findLast(([name])=>name==='open_project_model')?.[1].builder,'crank');
  await openAccountSettings();
  await click(pastGeneration());await flush(20);
  assert.equal(harness.calls.filter(([name])=>name==='cloud_job').length,1);
  assert.ok(document.querySelector('.cloud-variants-dialog'),'history opens the variant dialog instead of importing');
  assert.equal(harness.calls.some(([name])=>name==='cloud_import_variant'),false,'nothing is imported into the focused model view');
});

test('Cadpad Cloud variant dialog ranks multiple options in presented order and reports preview failures',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='cloud_settings')return {base_url:'https://api.cadpad.app',configured:true,credential_storage:'system_keychain'};
    if(command==='cloud_history')return [{id:'job-multi',prompt:'multi option',status:'succeeded',created_at:'2026-12-17T13:25:24Z'}];
    if(command==='cloud_job')return {job_id:'job-multi',option_id:'opt_0',format:'cadquery',geometry_format:'step',entry_point:'model.py',source:'',assets:[],alternates:[{option_id:'opt_1',format:'cadquery',geometry_format:'step',entry_point:'model.py',source:'',assets:[]},{option_id:'opt_2',format:'cadquery',geometry_format:'stl',entry_point:'model.py',source:'',assets:[]}],presented_order:['opt_2','opt_0','opt_1'],presentation_policy:'randomized',experiment_cohort:'evaluation'};
    if(command==='cloud_prepare_variants'){
      harness.calls.push([command,args]);
      return [{option_id:'opt_2',label:'Option 1',workspace:'w-2'},{option_id:'opt_0',label:'Option 2',workspace:'w-0'},{option_id:'opt_1',label:'Option 3',error:"Couldn't import this option"}];
    }
    if(command==='project'&&args?.workspace==='w-2'){const project=fixture();project.workspace_id='w-2';project.name='Option 1';return structuredClone(project);}
    if(command==='cloud_rate_generation'){harness.calls.push([command,args]);return {};}
    if(command==='forget_workspace')return {};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await openAccountSettings();
  await click(pastGeneration());await flush(30);
  const dialog=document.querySelector('.cloud-variants-dialog');
  assert.ok(dialog,'variant dialog opens');
  assert.doesNotMatch(dialog.textContent,/Best match|gencad|trellis|CADCODER/i,'no model identity or quality badge in the picker');
  const cards=[...dialog.querySelectorAll('.cloud-variant-card:not(.cloud-variant-none-card)')];
  assert.equal(cards.length,3);
  assert.match(cards[2].textContent,/Preview unavailable/,'preview failure is visible and neutral');
  assert.equal(cards[2].disabled,true);
  await click(cards[0]);await click(cards[1]);
  assert.match(cards[0].textContent,/Rank 1/);
  assert.match(cards[1].textContent,/Rank 2/);
  await click([...dialog.querySelectorAll('button')].find(button=>button.textContent==='Continue'));
  const create=[...dialog.querySelectorAll('button')].find(button=>button.textContent.includes('Create model'));
  await click(create);await flush(30);
  const rated=harness.calls.find(([name])=>name==='cloud_rate_generation');
  assert.ok(rated,'ranking is submitted after creation');
  assert.deepEqual(rated[1].ranking,['opt_2','opt_0'],'partial multi-option ranking preserves click order');
  assert.deepEqual(rated[1].presentedOrder,['opt_2','opt_0','opt_1'],'presented order comes from the backend result');
  assert.deepEqual(rated[1].previewFailures,['opt_1'],'local preview failures are reported separately');
  assert.deepEqual(rated[1].unavailableOptions,[]);
});

test('a chosen mesh option is saved as an STL model and never imported into a CAD model',async()=>{
  harness.project.project_directory='/projects/rail';
  const original=harness.invoke.bind(harness);
  const mesh={option_id:'opt_0',format:'cadquery',geometry_format:'stl',entry_point:'model.py',source:'',assets:[{path:'assets/generated.stl',content_base64:'AA=='}]};
  harness.invoke=async(command,args)=>{
    if(command==='cloud_settings')return {base_url:'https://api.cadpad.app',configured:true,credential_storage:'system_keychain'};
    if(command==='cloud_history')return [{id:'job-mesh',prompt:'mesh option',status:'succeeded',created_at:'2026-12-24T17:33:00Z'}];
    if(command==='cloud_job')return {job_id:'job-mesh',...mesh,alternates:[{option_id:'opt_1',format:'cadquery',entry_point:'model.py',source:'',assets:[]}],presented_order:['opt_0','opt_1']};
    if(command==='cloud_prepare_variants')return [{option_id:'opt_0',label:'Option 1',workspace:'w-mesh',mesh_entry:'assets/model.stl'},{option_id:'opt_1',label:'Option 2',error:'The file has no solid'}];
    if(command==='cloud_create_mesh_model'){harness.calls.push([command,args]);return {path:args.path};}
    if(command==='cloud_rate_generation')return {};
    if(command==='forget_workspace')return {};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await openAccountSettings();
  await click(pastGeneration());await flush(30);
  const dialog=document.querySelector('.cloud-variants-dialog');
  const cards=[...dialog.querySelectorAll('.cloud-variant-card:not(.cloud-variant-none-card)')];
  assert.equal(cards[0].disabled,false,'a mesh can be chosen');
  assert.match(cards[0].textContent,/Mesh \(STL\)/);
  assert.match(cards[1].textContent,/The file has no solid/,'the reason an option failed is shown');
  await click(cards[0]);
  await click([...dialog.querySelectorAll('button')].find(button=>button.textContent==='Continue'));
  const project=dialog.querySelectorAll('input[name="cloud-destination"]')[1];
  assert.ok(project,'a saved project is a destination');
  await click(project);
  assert.equal(dialog.querySelector('.cloud-file-field em').textContent,'.stl');
  await click([...dialog.querySelectorAll('button')].find(button=>button.textContent.includes('Create model')));await flush(30);
  const saved=harness.calls.find(([name])=>name==='cloud_create_mesh_model');
  assert.ok(saved,'the mesh is written to the project');
  assert.match(saved[1].path,/\.stl$/);
  assert.equal(saved[1].variant.option_id,'opt_0');
  assert.equal(harness.calls.some(([name])=>name==='create_project_model'||name==='cloud_import_variant'),false);
});

test('Cadpad Cloud variant dialog supports keyboard selection and none-fit with skipped options',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='cloud_settings')return {base_url:'https://api.cadpad.app',configured:true,credential_storage:'system_keychain'};
    if(command==='cloud_history')return [{id:'job-none',prompt:'none fit',status:'succeeded',created_at:'2026-12-17T13:25:24Z'}];
    if(command==='cloud_job')return {job_id:'job-none',option_id:'opt_0',format:'cadquery',entry_point:'model.py',source:'',assets:[],alternates:[{option_id:'opt_1',format:'cadquery',entry_point:'model.py',source:'',assets:[]}],presented_order:['opt_0','opt_1'],presentation_policy:'ranked'};
    if(command==='cloud_prepare_variants')return [{option_id:'opt_0',label:'Option 1',error:"Couldn't import this option"},{option_id:'opt_1',label:'Option 2'},{option_id:'opt_2',label:'Option 3',workspace:'w-2'}];
    if(command==='cloud_rate_generation'){harness.calls.push([command,args]);return {};}
    if(command==='forget_workspace')return {};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await openAccountSettings();
  await click(pastGeneration());await flush(30);
  const dialog=document.querySelector('.cloud-variants-dialog');
  assert.ok(dialog);
  const cards=[...dialog.querySelectorAll('.cloud-variant-card:not(.cloud-variant-none-card)')];
  assert.equal(cards.length,3);
  assert.equal(cards[0].disabled,true,'preview failure is not selectable');
  assert.match(cards[0].textContent,/Preview unavailable/);
  assert.equal(cards[1].disabled,true,'unavailable option is not selectable');
  assert.match(cards[1].textContent,/Unavailable/);
  assert.equal(document.activeElement,cards[2],'first usable option receives focus');
  await act(async()=>{cards[2].dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowLeft',bubbles:true}));});
  // Only usable option remains focused when there is no other selectable card.
  assert.equal(document.activeElement,cards[2]);
  await click([...dialog.querySelectorAll('.cloud-variant-none-card')][0]);
  const textarea=dialog.querySelector('textarea');
  await setValue(textarea,'holes were missing');
  await click([...dialog.querySelectorAll('button')].find(button=>button.textContent==='Send feedback'));
  await flush(30);
  const rated=harness.calls.find(([name])=>name==='cloud_rate_generation');
  assert.ok(rated);
  assert.deepEqual(rated[1].ranking,[]);
  assert.equal(rated[1].noneFit,true);
  assert.deepEqual(rated[1].presentedOrder,['opt_0','opt_1']);
  assert.deepEqual(rated[1].previewFailures,['opt_0']);
  assert.deepEqual(rated[1].unavailableOptions,['opt_1']);
  assert.equal(rated[1].comment,'holes were missing');
});

test('an expired Cadpad Cloud key signs the account out in Settings',async()=>{
  const original=harness.invoke.bind(harness);
  let signedIn=true;
  harness.invoke=async(command,args)=>{
    if(command==='cloud_settings')return {base_url:'https://api.cadpad.app',configured:signedIn,credential_storage:'system_keychain'};
    if(command==='cloud_history'){signedIn=false;throw {code:'LLM_NOT_CONFIGURED',message:'Your Cadpad Cloud session expired. Sign in again.'};}
    return original(command,args);
  };
  await openAccountSettings();
  const panel=document.getElementById('settings-panel-account');
  assert.match(panel.textContent,/Sign in with browser/);
  assert.equal(panel.querySelector('.settings-account-card'),null,'the account is shown as signed out');
});

test('outbound user messages stay visible while a streamed reply is in flight',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  const conversation=deferred();
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return conversation.promise;}
    if(command==='agent_start'){harness.calls.push([command,args]);turn={...agentTurn('stream-2','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:'First request'},{role:'assistant',text:'Done.'},{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  await setValue(document.getElementById('model-prompt'),'');
  await act(async()=>{harness.agent.onmessage({kind:'refresh'});});
  // Seed the first exchange without racing the deferred conversation read.
  conversation.resolve({messages:[{role:'user',text:'First request'},{role:'assistant',text:'Done.'}],turn:null});
  await flush(20);
  const next=deferred();
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return next.promise;}
    if(command==='agent_start'){harness.calls.push([command,args]);turn={...agentTurn('stream-2','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:'First request'},{role:'assistant',text:'Done.'},{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  await submitPrompt('Second request');
  assert.match(document.querySelector('.conversation').textContent,/Second request/,'The second prompt must appear before the conversation refresh settles');
  await act(async()=>{harness.agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:'stream-2',turn});});
  await act(async()=>{harness.agent.onmessage({kind:'text_delta',workspace_id:'workspace-1',turn_id:'stream-2',delta:'Working'});});
  await act(async()=>{next.resolve({messages,turn});await new Promise(resolve=>setTimeout(resolve,20));});
  await flush();
  assert.match(document.querySelector('.conversation').textContent,/Second request/);
  assert.equal([...document.querySelectorAll('.chat-message.user p')].map(node=>node.textContent.trim()).at(-1),'Second request');
});

test('sending a message scrolls the conversation to the latest reply',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn};
    if(command==='agent_start'){turn={...agentTurn('scroll-1','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  const conversation=document.querySelector('.conversation');
  Object.defineProperty(conversation,'scrollHeight',{configurable:true,get:()=>1200});
  Object.defineProperty(conversation,'clientHeight',{configurable:true,get:()=>400});
  conversation.scrollTop=0;
  await submitPrompt('Scroll me to the bottom');
  assert.equal(conversation.scrollTop,1200,'The conversation must jump to the bottom when a message is sent');
});

test('sending a message scrolls down even after the user scrolled up',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn};
    if(command==='agent_start'){turn={...agentTurn('scroll-2','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  const conversation=document.querySelector('.conversation');
  Object.defineProperty(conversation,'scrollHeight',{configurable:true,get:()=>1200});
  Object.defineProperty(conversation,'clientHeight',{configurable:true,get:()=>400});
  await act(async()=>{
    conversation.dispatchEvent(new window.Event('wheel',{bubbles:true}));
    conversation.scrollTop=100;
    conversation.dispatchEvent(new window.Event('scroll'));
  });
  await submitPrompt('Scroll me down after reading history');
  assert.equal(conversation.scrollTop,1200,'Sending a message must re-enable follow and scroll to the bottom');
});

test('a small upward scroll stops following streamed text until the user returns to the bottom',async()=>{
  const conversation=document.querySelector('.conversation');
  let height=1200,top=0;
  Object.defineProperty(conversation,'scrollHeight',{configurable:true,get:()=>height});
  Object.defineProperty(conversation,'clientHeight',{configurable:true,get:()=>400});
  Object.defineProperty(conversation,'scrollTop',{configurable:true,get:()=>top,set:value=>{top=Math.max(0,Math.min(value,height-400));}});
  const grow=(by=20)=>act(async()=>{height+=by;conversation.scrollTop=top;conversation.firstElementChild.appendChild(document.createElement('i'));await new Promise(resolve=>setTimeout(resolve,5));});
  const scroll=(deltaY,moved=true)=>act(async()=>{
    conversation.dispatchEvent(new window.WheelEvent('wheel',{bubbles:true,deltaY}));
    if(moved){conversation.scrollTop+=deltaY;conversation.dispatchEvent(new window.Event('scroll'));}
  });
  await grow();assert.equal(top,820,'New text is followed by default');
  await scroll(-10,false);await grow();
  assert.equal(top,820,'Text arriving before the scroll event must not pull the view down');
  await scroll(-10);await grow();
  assert.equal(top,810,'A small scroll up must hold its position');
  await scroll(200);await grow();
  assert.equal(top,880,'Returning to the bottom resumes following');
  conversation.scrollTop-=10;await grow();
  assert.equal(top,870,'Dragging the scroll bar holds its position, even before any scroll event');
  await scroll(200);await grow(-60);await grow();
  assert.equal(top,height-400,'Thinking text that shrinks does not stop following');
});

test('a long sent message is cut short until it is opened',async()=>{
  const invoke=harness.invoke.bind(harness),proto=dom.window.HTMLElement.prototype;
  const height=Object.getOwnPropertyDescriptor(proto,'offsetHeight'),computed=dom.window.getComputedStyle;
  Object.defineProperty(proto,'offsetHeight',{configurable:true,get(){return this.textContent.includes('Long request')?400:18;}});
  dom.window.getComputedStyle=(...args)=>args[0].classList.contains('message-body')?{lineHeight:'17.5px'}:computed.call(dom.window,...args);
  try{
    harness.invoke=async(command,args)=>command==='agent_conversation'
      ?{active_chat_id:'long-chat',chats:[{id:'long-chat',title:'Long',message_count:2}],messages:[{role:'user',text:'Long request'},{role:'user',text:'Short request'}],turn:null}
      :invoke(command,args);
    await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
    const [long,short]=[...document.querySelectorAll('.chat-message.user')].map(node=>node.querySelector('.message-body'));
    const state=()=>[long.classList.contains('is-long'),long.classList.contains('is-open')];
    const press=key=>act(async()=>{long.dispatchEvent(new window.KeyboardEvent('keydown',{key,bubbles:true}));});
    assert.equal(short.classList.contains('is-long'),false,'A short message has nothing to open');
    assert.deepEqual(state(),[true,false]);
    assert.doesNotMatch(long.parentElement.textContent,/Show (more|less)/);
    await click(long.querySelector('p'));assert.deepEqual(state(),[true,true],'Clicking the message opens it');
    await click(long.querySelector('p'));assert.deepEqual(state(),[true,false],'Clicking it again shortens it');
    await press('Enter');assert.deepEqual(state(),[true,true],'Enter opens a focused message');
    await press('Escape');assert.deepEqual(state(),[true,false],'Escape shortens it');
  }finally{
    Object.defineProperty(proto,'offsetHeight',height);dom.window.getComputedStyle=computed;
  }
});

test('agent replies stream thinking, tool hints and markdown, then collapse into a finished reply',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn};
    if(command==='agent_start'){harness.calls.push([command,args]);turn={...agentTurn('steps-1','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  const panel=()=>document.getElementById('panel-assistant');
  assert.ok(document.querySelector('.assistant-chat-pane.is-empty'),'An empty conversation starts with the composer at the top');
  assert.doesNotMatch(panel().textContent,/Describe a change/,'No welcome copy is shown for an empty conversation');
  await submitPrompt('Remove the floating cube');await flush();
  assert.equal(document.querySelector('.assistant-chat-pane.is-empty'),null,'The composer moves to the bottom once a message is sent');
  const send=async(kind,next,delta)=>{if(next)turn=next;await act(async()=>{harness.agent.onmessage({kind,workspace_id:'workspace-1',turn_id:'steps-1',turn:next||undefined,delta});await new Promise(resolve=>setTimeout(resolve,5));});};
  await send('step',{...turn,activity:'Thinking',steps:[{kind:'thinking',text:'Looking for',done:false}]});
  await send('thinking_delta',null,' the stop cube');
  assert.match(panel().querySelector('.step-thinking.is-active').textContent,/Thinking.*Looking for the stop cube/);
  await send('tool_started',{...turn,activity:'Reading the source',steps:[{kind:'thinking',text:'Looking for the stop cube',done:true},
    {kind:'text',text:"I'll open `model.py`."},{kind:'tool',id:'t1',name:'read_source',label:'Reading the source',detail:'Find the cube',state:'running'}]});
  await send('text_delta',null,'');
  const tool=panel().querySelector('.step-tool.is-running');
  assert.match(tool.textContent,/Reading the source….*Find the cube/);
  assert.equal(panel().querySelector('.markdown code').textContent,'model.py','Inline code renders as code, not backticks');
  assert.equal(panel().querySelector('.agent-status'),null,'A running tool row is the only progress line; it is not repeated below');
  await send('tool_finished',{...turn,activity:'Reading the source',steps:[{kind:'thinking',text:'Looking for the stop cube',done:true},
    {kind:'text',text:"I'll open `model.py`."},{kind:'tool',id:'t1',name:'read_source',label:'Reading the source',detail:'Find the cube',state:'done'}]});
  assert.match(panel().querySelector('.agent-status').textContent,/^Thinking…/,'Between steps the bottom line only says Thinking');
  // Finished: the reply text leads, and the work collapses into a summary.
  messages=[{role:'user',text:'Remove the floating cube'},{role:'assistant',text:"I'll open `model.py`.\n\nRemoved the **stop** cube.",
    steps:[{kind:'thinking',text:'Looking for the stop cube',done:true},{kind:'tool',name:'read_source',label:'Reading the source',state:'done',started_at:100,finished_at:121},{kind:'tool',name:'build',label:'Building geometry',state:'failed',error:'REVISION_CONFLICT: get_project before continuing',started_at:200,finished_at:233}]}];
  await send('turn_finished',{...turn,state:'succeeded',activity:'Finished'});await flush();
  const reply=[...panel().querySelectorAll('.chat-message.assistant')].pop();
  assert.equal(reply.querySelector('details.step-summary .step-summary-label').textContent,'2 steps · 1 needed another try');
  assert.equal(reply.querySelector('details.step-summary .step-toggle-nested').textContent,'Expand all');
  assert.equal(reply.querySelector('details.step-tool-group'),null,'A finished reply lists tool calls without a nested disclosure');
  assert.equal(reply.querySelectorAll('details.step-summary .step-tool').length,2);
  assert.match(reply.querySelector('.step-tool.is-failed .step-detail.is-error').textContent,/REVISION_CONFLICT: get_project before continuing/);
  assert.equal(reply.querySelector('.markdown > p:last-child strong').textContent,'stop');
  assert.equal(panel().querySelector('.agent-status'),null,'No live status after the turn ends');
});

test('the same call made several times in a row takes one row that names what it covered',async()=>{
  const read=(detail,extra={})=>({kind:'tool',name:'get_native_document',label:'Reading the native model',detail,state:'done',started_at:100,finished_at:110,...extra});
  const messages=[{role:'user',text:'Fix the jaw'},{role:'assistant',text:'Done.',steps:[
    read('skin 0'),{kind:'thinking',text:'',done:true},read('skin 0'),read('lever'),
    read('post',{state:'failed',error:'Unknown feature'}),
    read('knob'),
    {kind:'tool',name:'check_interference',label:'Checking clearances',state:'done'},
    ...['a','b','c','d','e','f','g','h'].map(name=>read(name)),
    // Replies saved before calls had names still fold.
    {kind:'tool',name:'search_source',label:'Searching the source',state:'done'},{kind:'tool',name:'search_source',label:'Searching the source',state:'done'},
  ]}];
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='agent_conversation'?{messages,turn:null}:invoke(command,args);
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'repeats'});await flush();});
  const reply=[...document.querySelectorAll('#panel-assistant .chat-message.assistant')].pop();
  const rows=[...reply.querySelectorAll('.step-tool')].map(row=>[row.querySelector('.step-label').textContent,row.querySelector('.step-time')?.textContent,row.querySelector('.step-detail')?.textContent]);
  assert.deepEqual(rows,[
    ['Reading the native model ×3','30ms','skin 0 · lever'],
    ['Reading the native model','10ms','Unknown feature'],
    ['Reading the native model','10ms','knob'],
    ['Checking clearances',undefined,undefined],
    ['Reading the native model ×8','80ms','a · b · c · d · e · f · 2 more'],
    ['Searching the source ×2',undefined,undefined],
  ]);
  assert.equal(reply.querySelector('.step-summary-label').textContent,'16 steps · 1 needed another try','every call still counts');
});

test('finished reply can expand and collapse every nested steps disclosure',async()=>{
  let messages=[];
  const panel=()=>document.getElementById('panel-assistant');
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='agent_conversation'?{messages,turn:null}:invoke(command,args);
  messages=[
    {role:'user',text:'Trim the pad'},
    {role:'assistant',text:'Done.',steps:[
      {kind:'thinking',text:'Inspect the pad face first.',done:true},
      {kind:'tool',name:'inspect',label:'Reading your selection',state:'done',started_at:100,finished_at:200},
      {kind:'tool',name:'stage_mesh_edit',label:'Staging the mesh edit',state:'done',started_at:200,finished_at:280},
      {kind:'thinking',text:'Verify the cut against C.',done:true},
    ]},
  ];
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'nested-steps'});await flush();});
  const reply=[...panel().querySelectorAll('.chat-message.assistant')].pop();
  const summary=reply.querySelector('details.step-summary');
  const toggle=summary.querySelector('.step-toggle-nested');
  assert.equal(summary.querySelector('.step-summary-label').textContent,'2 steps');
  assert.equal(toggle.textContent,'Expand all');
  summary.open=true;
  const nested=()=>[...summary.querySelectorAll('.agent-steps details')];
  assert.equal(nested().length,2);
  assert.ok(nested().every(item=>!item.open));
  await click(toggle);await flush();
  assert.ok(nested().every(item=>item.open),'Expand all opens Thought details');
  assert.equal(toggle.textContent,'Collapse all');
  assert.equal(summary.open,true,'Expand all must not toggle the outer steps bundle');
  await click(toggle);await flush();
  assert.ok(nested().every(item=>!item.open),'Collapse all closes nested disclosures again');
  assert.equal(toggle.textContent,'Expand all');
});

test('assistant replies render LaTeX math and leave prices, code and unfinished math as text',async()=>{
  let messages=[];
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='agent_conversation'?{messages,turn:null}:invoke(command,args);
  messages=[
    {role:'user',text:'Which gears fit?'},
    {role:'assistant',text:String.raw`For module-2 gears:
\[
\text{centre distance}=\frac{2(N_\text{pinion}+N_\text{wheel})}
{2}=48\text{ mm}
\]
Therefore \(N_1+N_2=48\) and $m=2$.

They cost $5 and $10, or $5-$10. Run ${'`'}\(raw\)${'`'}.

| Size | Value |
|---|---|
| \(|x|\) | 3 |

Broken \(\frac{1\) stays.

\[
\frac{a}{b`},
  ];
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'math-1'});await flush();});
  const reply=[...document.querySelectorAll('#panel-assistant .chat-message.assistant')].pop();
  const display=reply.querySelectorAll('.md-math.is-display');
  assert.equal(display.length,1);
  assert.ok(display[0].querySelector('math mfrac'));
  assert.equal(reply.querySelectorAll('.md-math:not(.is-display) math').length,3);
  assert.match(reply.textContent,/They cost \$5 and \$10, or \$5-\$10\./);
  assert.equal(reply.querySelector('p code').textContent,String.raw`\(raw\)`);
  assert.ok(reply.querySelector('td math'),'Pipes inside math do not split a table cell');
  assert.equal(reply.querySelectorAll('tbody td').length,2);
  assert.ok(reply.textContent.includes(String.raw`Broken \(\frac{1\) stays.`),'Invalid math shows its source');
  assert.ok(reply.textContent.includes(String.raw`\frac{a}{b`),'Math still streaming shows its source');
});
test('assistant replies render markdown tables instead of raw pipes',async()=>{
  let messages=[];
  const panel=()=>document.getElementById('panel-assistant');
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='agent_conversation'?{messages,turn:null}:invoke(command,args);
  messages=[
    {role:'user',text:'How many triangles?'},
    {role:'assistant',text:'The twelve parts are saved.\n\n| File | Triangles |\n|---|---|\n| `printed_M8x12_bolt_v2.stl` | 8,878 |\n| `printed_M8_nut_v2.stl` | 6,184 |\n\nThe v1 files are unchanged. Quote one as name | count.\n\n```\n| A | B |\n|---|---|\n| 1 | 2 |\n```\n'},
  ];
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'table-1'});await flush();});
  const reply=[...panel().querySelectorAll('.chat-message.assistant')].pop();
  const table=reply.querySelector('table.md-table');
  assert.equal(reply.querySelectorAll('table.md-table').length,1);
  assert.deepEqual([...table.querySelectorAll('th')].map(cell=>cell.textContent),['File','Triangles']);
  assert.equal(table.querySelector('th').dataset.align,'left');
  assert.equal(table.querySelector('th:last-child').dataset.align,'right','A column of counts lines up on the right');
  const rows=[...table.querySelectorAll('tbody tr')];
  assert.equal(rows.length,2);
  assert.equal(rows[0].querySelector('code').textContent,'printed_M8x12_bolt_v2.stl');
  assert.equal(rows[0].querySelector('td:last-child').textContent,'8,878');
  assert.equal(rows[0].querySelector('td:last-child').dataset.align,'right');
  assert.equal(rows[1].querySelector('td:last-child').textContent,'6,184');
  assert.doesNotMatch(table.textContent,/\|---/,'The separator row is structure, not text');
  const prose=[...reply.querySelectorAll('.markdown > p')].map(node=>node.textContent);
  assert.match(prose[0],/twelve parts are saved/);
  assert.match(prose.at(-1),/unchanged/);
  assert.match(prose.at(-1),/name \| count/,'A pipe in a sentence stays a sentence');
  assert.match(reply.querySelector('pre.md-code').textContent,/\| A \| B \|/,'A fenced table stays a code block');
});

test('failed and cancelled turns stay visible with their reason after finishing',async()=>{
  let messages=[];
  const panel=()=>document.getElementById('panel-assistant');
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='agent_conversation'?{messages,turn:null}:invoke(command,args);
  messages=[
    {role:'user',text:'Remove the cylinder'},
    {role:'assistant',text:"I'll inspect the model first.",state:'failed',error:{code:'LLM_UNAVAILABLE',message:'CLI produced no output for too long'},
      steps:[{kind:'tool',name:'get_project',label:'Reading the project',state:'done'}]},
    {role:'user',text:'Try again'},
    {role:'assistant',text:'Upstream stream stalled',state:'failed',error:{code:'LLM_UNAVAILABLE',message:'Upstream stream stalled'}},
    {role:'user',text:'Stop this'},
    {role:'assistant',text:'Stopped.',state:'cancelled'},
  ];
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'failed-1'});await flush();});
  const replies=[...panel().querySelectorAll('.chat-message.assistant')];
  assert.equal(replies.length,3);
  assert.match(replies[0].querySelector('.markdown').textContent,/inspect the model first/);
  assert.equal(replies[0].querySelector('.agent-failure').textContent,'CLI produced no output for too long');
  assert.equal(replies[1].querySelector('.markdown').textContent,'','Error-only failure is not duplicated as normal markdown');
  assert.equal(replies[1].querySelector('.agent-failure').textContent,'Upstream stream stalled');
  assert.equal(replies[2].querySelector('.markdown').textContent,'','Default stopped text is not duplicated');
  assert.match(replies[2].querySelector('p.muted').textContent,/Stopped\. The last committed model is still available\./);
});

test('rebuild stays blocked while a build is queued and blocks overlapping model edits',async()=>{
  const invoke=harness.invoke.bind(harness);
  const rebuild=deferred();
  harness.invoke=async(command,args)=>{
    if(command==='rebuild'){
      harness.calls.push([command,args]);
      return rebuild.promise;
    }
    return invoke(command,args);
  };
  await act(async()=>harness.menu.onmessage('rebuild'));
  await flush();
  assert.equal(harness.calls.filter(([name])=>name==='rebuild').length,1);
  await act(async()=>harness.menu.onmessage('rebuild'));
  assert.equal(harness.calls.filter(([name])=>name==='rebuild').length,1,'Overlapping rebuild must not start a second build');
  await act(async()=>rebuild.resolve({id:'job-1',state:'queued',diagnostics:null,actor:'local-user'}));
  await flush();
  await act(async()=>harness.menu.onmessage('rebuild'));
  assert.equal(harness.calls.filter(([name])=>name==='rebuild').length,1,'Queued builds keep owning the workspace');
});

test('cold inspect recovery mismatch appears in the geometry inspector',async()=>{
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='inspect'){
      harness.calls.push([command,args]);
      throw {code:'RECOVERY_GEOMETRY_CHANGED',message:'Rebuilding the committed inputs produced different geometry or publication metadata. The committed model is unchanged; create a new build revision to accept the new result',details:null};
    }
    return invoke(command,args);
  };
  await act(async()=>{harness.select({revision:'r1',instance_id:'rail',entity_id:'part:0'});});
  await flush(200);
  assert.equal(document.querySelector('.error-banner'),null,'Restored or automatic inspect must not raise the action banner');
  assert.ok(document.querySelector('[aria-label="Geometry inspector"]').closest('.sidebar-section'));
  assert.match(document.querySelector('.pick-inspector').textContent,/Exact inspection needs a new build revision/);
  assert.ok(button('Rebuild as new revision'));
});


test('sidebar Assistant and Explorer toggles preserve the draft',async()=>{
  assert.ok(document.querySelector('.app-header #tab-assistant'));
  assert.ok(!document.querySelector('.activity-rail #tab-assistant'));
  assert.ok(document.querySelector('.activity-rail #tab-model'));
  assert.equal(document.querySelector('.viewport-tools #tab-model'),null);
  await setValue(document.getElementById('model-prompt'),'Keep this draft');
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.getElementById('panel-assistant-dock').hidden,true);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'false');
  await click(document.getElementById('tab-model'));
  assert.equal(document.getElementById('panel-model').hidden,true);
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.getElementById('model-prompt').textContent,'Keep this draft');
  await click(document.querySelector('.assistant-heading'));
  assert.equal(document.activeElement.id,'model-prompt');
  await click(document.querySelector('[aria-label="Hide Assistant panel"]'));
  assert.equal(document.activeElement.id,'tab-assistant');
  await click(document.getElementById('tab-model'));
  assert.equal(document.getElementById('panel-model').hidden,false);
});

test('panel dividers resize in the expected direction, clamp, reset and retain sizes',async()=>{
  await openMotion();
  for(const [panel,axis,initial,next] of [['model','clientX',320,400],['assistant','clientX',320,260],['motion','clientX',320,400]]){
    if(panel==='model'&&document.getElementById('panel-model').hidden)await click(document.getElementById('tab-model'));
    if(panel==='motion')await openMotion();
    const handle=document.querySelector(`[aria-label="Resize ${panel} panel"]`);
    handle.setPointerCapture=()=>{};handle.hasPointerCapture=()=>false;
    handle.parentElement.getBoundingClientRect=()=>({width:initial,height:initial});
    handle.parentElement.parentElement.getBoundingClientRect=()=>({width:1200,height:900});
    const pointer=(type,position)=>{const event=new dom.window.MouseEvent(type,{bubbles:true,button:0,[axis]:position});Object.defineProperty(event,'pointerId',{value:1});handle.dispatchEvent(event);};
    await act(async()=>{pointer('pointerdown',100);pointer('pointermove',180);pointer('pointerup',180);});
    assert.equal(handle.getAttribute('aria-valuenow'),String(next));
    assert.equal(document.querySelector('.app').style.getPropertyValue(`--${panel+'-width'}`),`${next}px`);
  }
  assert.deepEqual(JSON.parse(localStorage.getItem('cadpad.panel-sizes.v2')),{model:400,assistant:260,motion:400});
  const modelHandle=document.querySelector('[aria-label="Resize model panel"]');
  await act(async()=>modelHandle.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Home',bubbles:true})));
  assert.equal(modelHandle.getAttribute('aria-valuenow'),'260');
  await act(async()=>modelHandle.dispatchEvent(new dom.window.MouseEvent('dblclick',{bubbles:true})));
  assert.equal(modelHandle.getAttribute('aria-valuenow'),'320');
  await act(async()=>root.unmount());root=createRoot(document.getElementById('root'));
  await act(async()=>root.render(React.createElement(App)));await flush();
  assert.equal(document.querySelector('[aria-label="Resize assistant panel"]').getAttribute('aria-valuenow'),'260');
});

test('Assistant creates fresh chats and resumes old messages and per-chat drafts',async()=>{
  const chats=[{id:'chat-1',title:'Rail dimensions',created_at:1,updated_at:2,message_count:2},{id:'chat-2',title:'Motor setup',created_at:3,updated_at:4,message_count:2}];
  const messages={'chat-1':[{role:'user',text:'Make the rail longer'},{role:'assistant',text:'Rail updated.'}],'chat-2':[{role:'user',text:'Set up the motor'},{role:'assistant',text:'Motor configured.'}]};
  let activeId='chat-1';const original=harness.invoke.bind(harness);
  const reply=()=>({active_chat_id:activeId,chats:structuredClone(chats.filter(chat=>chat.message_count>0)),messages:structuredClone(messages[activeId]||[]),turn:null});
  const chatTab=title=>[...document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]')].find(b=>b.textContent.trim()===title);
  const newChat=()=>document.querySelector('#panel-assistant-dock [aria-label="New chat"]');
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return reply();
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='new'){activeId='chat-3';messages[activeId]=[];}
      else activeId=args.chatId;
      return reply();
    }
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  assert.match(document.querySelector('.conversation').textContent,/Rail updated/);
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-tab').length,2);
  await setValue(document.getElementById('model-prompt'),'Unsaved rail follow-up');
  await click(newChat());await flush(20);
  assert.equal(document.querySelector('.conversation .chat-message'),null);
  assert.equal(document.getElementById('model-prompt').textContent,'Unsaved rail follow-up');
  assert.ok(document.querySelector('.assistant-chat-pane.is-empty'));
  assert.equal(document.activeElement.id,'model-prompt','Opening a new chat tab focuses the message textbox');
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-tab').length,3,'The empty chat appears as its own tab');
  assert.equal(chatTab('New chat').getAttribute('aria-selected'),'true');
  const face={revision:'r1',instance_id:'rail',entity_id:'face:2'};
  await act(async()=>harness.select(face));
  await setValue(document.getElementById('model-prompt'),'Fresh chat draft');
  await click(chatTab('Rail dimensions'));
  assert.match(document.querySelector('.conversation').textContent,/Rail updated/);
  assert.equal(document.getElementById('model-prompt').textContent,'');
  assert.ok(chatTab('New chat'),'Switching away keeps the draft tab open');
  await click(chatTab('New chat'));
  assert.equal(document.getElementById('model-prompt').textContent,'Fresh chat draft');
  assert.match(document.querySelector('.composer-references').textContent,/rail/i);
  await click(chatTab('Motor setup'));
  assert.match(document.querySelector('.conversation').textContent,/Motor configured/);
  await setValue(document.getElementById('model-prompt'),'Continue with this motor');await click(document.querySelector('[aria-label="Send message"]'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].chatId,'chat-2');
});

test('forking a message opens a new chat with the earlier history and the message as a draft',async()=>{
  const image='iVBORw0KGgo=';
  const chats=[{id:'chat-1',title:'Rail',created_at:1,updated_at:2,message_count:4}];
  const messages={'chat-1':[{role:'user',text:'Make a rail'},{role:'assistant',text:'Rail made.'},{role:'user',text:'Make it longer',image},{role:'assistant',text:'Rail lengthened.'}]};
  let activeId='chat-1';const original=harness.invoke.bind(harness);
  const reply=()=>({active_chat_id:activeId,chats:structuredClone(chats),messages:structuredClone(messages[activeId]),turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return reply();
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='fork:2'){activeId='chat-2';messages[activeId]=messages[args.chatId].slice(0,2);chats.push({id:'chat-2',title:'Rail (fork)',created_at:3,updated_at:3,message_count:2});}
      else activeId=args.chatId;
      return reply();
    }
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const forks=[...document.querySelectorAll('.user-message-actions .message-revert')].filter(button=>button.textContent==='Fork');
  assert.equal(forks.length,2);
  await click(forks[1]);await flush(20);
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_chat').map(([,args])=>[args.action,args.chatId]),[['fork:2','chat-1']]);
  const conversation=document.querySelector('.conversation').textContent;
  assert.match(conversation,/Rail made/);
  assert.doesNotMatch(conversation,/Rail lengthened/);
  assert.equal(document.getElementById('model-prompt').textContent,'Make it longer');
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-tab').length,2,'The original chat stays open');
  await click(document.querySelector('[aria-label="Send message"]'));await flush();
  const start=harness.calls.findLast(([name])=>name==='agent_start')[1];
  assert.equal(start.chatId,'chat-2');
  assert.equal(start.image,image);
});

test('chat selection failures retain messages and draft, and running work prevents chat changes',async()=>{
  const original=harness.invoke.bind(harness);let running=null;
  const newChat=()=>document.querySelector('#panel-assistant-dock [aria-label="New chat"]');
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {active_chat_id:'chat-1',chats:[{id:'chat-1',title:'Current chat',created_at:1,updated_at:1,message_count:1}],messages:[{role:'user',text:'Keep this conversation'}],turn:running};
    if(command==='agent_chat')throw new Error('Could not save chat');
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  await setValue(document.getElementById('model-prompt'),'Keep this draft');await click(newChat());
  assert.match(document.querySelector('.conversation').textContent,/Keep this conversation/);assert.equal(document.getElementById('model-prompt').textContent,'Keep this draft');
  running={id:'busy-chat',chat_id:'chat-1',workspace_id:'workspace-1',state:'running',text:'',activity:'Working',artifacts:[]};
  await act(async()=>harness.agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:'busy-chat',turn:running}));
  assert.equal(newChat().disabled,false,'Other chats can still be opened while a turn runs');
});

test('closing the active chat leaves it in the history to reopen without changing the model',async()=>{
  const summary={id:'chat-remove',title:'Rail conversation',created_at:1,updated_at:2,message_count:2};
  const history=[{role:'user',text:'Review the rail'},{role:'assistant',text:'Rail reviewed.'}];
  let activeId=summary.id,removed=false;
  const original=harness.invoke.bind(harness);
  const reply=()=>({active_chat_id:activeId,chats:[{...summary,archived:removed}],messages:activeId===summary.id?history:[],turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return reply();
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='remove'){removed=true;activeId='empty-chat';}
      if(args.action==='restore')removed=false;
      if(args.action==='select')activeId=args.chatId;
      return reply();
    }
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  await click(document.querySelector('[aria-label="Close Rail conversation tab"]'));
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]').length,0);
  assert.equal(document.querySelector('.conversation .chat-message'),null);
  assert.doesNotMatch(document.querySelector('#panel-assistant-dock').textContent,/removed|Undo/,'closing a tab needs no notice');
  await click(document.querySelector('.chat-history-trigger'));
  await click(document.querySelector('.chat-history-row'));await flush();
  assert.deepEqual([...document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]')].map(b=>b.textContent.trim()),['Rail conversation']);
  await click([...document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]')].find(b=>b.textContent.trim()==='Rail conversation'));
  assert.match(document.querySelector('.conversation').textContent,/Rail reviewed/);
  assert.equal(harness.calls.some(([name])=>['undo','rebuild','parameter'].includes(name)),false);
});

test('authoritative status recovers a missed assistant completion without overlapping polls',async()=>{
  const original=harness.invoke.bind(harness),status=deferred();let state=agentTurn('missed-completion','workspace-1'),reads=0;
  harness.invoke=async(command,args)=>{
    if(command==='agent_start'){harness.calls.push([command,args]);return state;}
    if(command==='agent_turn'){reads++;return status.promise;}
    if(command==='agent_conversation')return {messages:state.state==='succeeded'?[{role:'user',text:'Create the clamp'},{role:'assistant',text:'Created the clamp.'}]:[],turn:state};
    return original(command,args);
  };
  await submitPrompt('Create the clamp');
  assert.ok(stopAssistant(),'running turn exposes Stop');
  await flush(2100);assert.equal(reads,1);
  await flush(2100);assert.equal(reads,1,'A slow read cannot create a queue of status polls');
  state={...state,state:'succeeded',text:'Created the clamp.',activity:'Finished'};
  await act(async()=>status.resolve(state));await flush();
  assert.equal(document.querySelector('.chat-message.streaming'),null);
  assert.match(document.querySelector('.conversation').textContent,/Created the clamp/);
  assert.equal(document.querySelector('#panel-assistant-dock [aria-label="New chat"]').disabled,false);
  await setValue(document.getElementById('model-prompt'),'Refine the jaws');
  assert.equal(document.querySelector('[aria-label="Send message"]').disabled,false);
});

test('empty model offers one combined import action and project opening',async()=>{
  harness.project.model.parts=[];harness.project.parameters={};harness.project.motion.joints=[];
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(['open_project','import_model'].includes(command)){harness.calls.push([command,args]);return {cancelled:true};}
    return original(command,args);
  };
  await click(document.querySelector('.empty [aria-label="Import model"]'));
  const call=harness.calls.findLast(([name])=>name==='import_model');assert.ok(call);
  assert.deepEqual(call[1],{workspace:'workspace-1',revision:'r1'});
  assert.equal(button('Describe a part'),undefined);
  assert.equal(button('Model from image…'),undefined);
  assert.equal(document.querySelectorAll('.empty .start-file-actions button').length,1);
  assert.ok(document.getElementById('start-model-prompt'));
  assert.equal(document.querySelector('.start-composer [aria-label="Send message"]').disabled,true);
  assert.equal(document.querySelector('.empty .start-or').textContent,'or');
});

test('empty model composer starts a new chat from the typed prompt',async()=>{
  harness.project.model.parts=[];harness.project.parameters={};harness.project.motion.joints=[];
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await setValue(document.getElementById('start-model-prompt'),'A 20 mm bracket with two holes');
  assert.equal(document.querySelector('.start-composer [aria-label="Send message"]').disabled,false);
  await click(document.querySelector('.start-composer [aria-label="Send message"]'));
  await flush();
  const start=harness.calls.findLast(([name])=>name==='agent_start');
  assert.ok(start);
  assert.equal(start[1].prompt,'A 20 mm bracket with two holes');
  assert.equal(start[1].chatId,undefined);
  assert.deepEqual(start[1].references,[]);
  assert.equal(document.getElementById('start-model-prompt').textContent,'');
  assert.equal(harness.calls.some(([name,args])=>name==='agent_chat'&&args.action==='new'),false);
});

test('empty model composer opens a new chat when one is already going',async()=>{
  let activeId='chat-1';
  const chats=[{id:'chat-1',title:'Earlier',created_at:1,updated_at:1,message_count:1}];
  const conversation=()=>({active_chat_id:activeId,chats:structuredClone(chats),messages:activeId==='chat-1'?[{role:'user',text:'Earlier idea'}]:[],turn:null});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='new'&&!chats.some(chat=>chat.id==='chat-2')){activeId='chat-2';chats.push({id:'chat-2',title:'New chat',created_at:2,updated_at:2,message_count:0});}
      return conversation();
    }
    if(command==='agent_conversation')return conversation();
    if(command==='agent_start'){harness.calls.push([command,args]);return {id:'turn-new',workspace_id:'workspace-1',chat_id:args.chatId,state:'succeeded',text:'Done',activity:'Ready',artifacts:[]};}
    return original(command,args);
  };
  harness.project.model.parts=[];harness.project.parameters={};harness.project.motion.joints=[];
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await setValue(document.getElementById('start-model-prompt'),'Make a lid');
  await click(document.querySelector('.start-composer [aria-label="Send message"]'));
  await flush();
  assert.ok(harness.calls.some(([name,args])=>name==='agent_chat'&&args.action==='new'),'An open conversation is not reused');
  const start=harness.calls.findLast(([name])=>name==='agent_start');
  assert.equal(start[1].prompt,'Make a lid');
  assert.equal(start[1].chatId,'chat-2');
  assert.equal(document.getElementById('start-model-prompt').textContent,'');
});


test('sidebar defaults match and legacy default widths migrate without changing custom sizes',async()=>{
  for(const panel of ['model','assistant','motion'])assert.equal(document.querySelector(`[aria-label="Resize ${panel} panel"]`).getAttribute('aria-valuenow'),'320');
  await act(async()=>root.unmount());
  await act(async()=>root.unmount());
  localStorage.removeItem('cadpad.panel-sizes.v2');
  localStorage.setItem('cadpad.panel-sizes',JSON.stringify({model:230,assistant:360,motion:420}));
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
  assert.deepEqual(JSON.parse(localStorage.getItem('cadpad.panel-sizes.v2')),{model:320,assistant:320,motion:420});
});


async function mountWorkbench(){
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(Workbench));});await flush(30);
}
const canvasTabs=()=>[...document.querySelectorAll('.dock-canvas [role="tab"]')];

async function closeWorkbenchTabs(){
  for(let count=0;count<8&&!document.querySelector('.dock-welcome');count++){
    await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  }
  assert.ok(document.querySelector('.dock-welcome'));
}
async function cmdW(){
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'w',metaKey:true,bubbles:true,cancelable:true})));
  await flush();
}

test('Settings changes, reassigns and resets keyboard shortcuts',async()=>{
  await mountWorkbench();
  const mac=/Mac|iPhone|iPad/.test(navigator.platform),label=key=>mac?`⌘${key}`:`Ctrl+${key}`;
  const applied=()=>harness.calls.findLast(([name])=>name==='set_menu_shortcuts')[1].shortcuts;
  const press=async(key,init={})=>{await act(async()=>document.activeElement.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key,code:`Key${key.toUpperCase()}`,metaKey:mac,ctrlKey:!mac,bubbles:true,cancelable:true,...init})));await flush();};
  const row=id=>document.querySelector(`.settings-dialog[open] [data-shortcut="${id}"]`);
  const keys=id=>row(id).querySelector('.shortcut-keys');
  const text=(scope,name)=>[...scope.querySelectorAll('button')].find(item=>item.textContent===name);
  assert.equal(applied()['close-tab'],'CmdOrCtrl+W');
  assert.equal(applied()['quick-open'],undefined,'shortcuts handled in the page are not menu accelerators');
  await act(async()=>harness.menu.onmessage('settings'));await flush();
  await click(document.querySelector('.settings-dialog[open] [data-settings-tab="shortcuts"]'));

  // A plain letter is refused, and recording keeps the pressed keys away from the app.
  const tabs=canvasTabs().length;
  await click(keys('close-tab'));
  await press('k',{metaKey:false,ctrlKey:false});
  assert.match(row('close-tab').querySelector('[role="alert"]').textContent,/Include/);
  await press('w');
  assert.equal(canvasTabs().length,tabs);
  await click(keys('close-tab'));
  await press('Escape',{code:'Escape',metaKey:false,ctrlKey:false});
  assert.equal(keys('close-tab').textContent,label('W'));
  assert.ok(document.querySelector('.settings-dialog[open]'));

  await click(keys('close-tab'));await press('k');
  assert.equal(keys('close-tab').textContent,label('K'));
  assert.equal(applied()['close-tab'],'CmdOrCtrl+K');
  assert.deepEqual(JSON.parse(localStorage.getItem('cadpad.shortcuts.v1')),{'close-tab':'CmdOrCtrl+K'});

  // A shortcut in use moves only after the user agrees.
  await click(keys('save'));await press('k');
  assert.match(row('save').querySelector('[role="alert"]').textContent,/is used by Close tab/);
  assert.equal(applied().save,'CmdOrCtrl+S');
  await click(text(row('save'),'Use it here'));
  assert.equal(applied().save,'CmdOrCtrl+K');assert.equal(applied()['close-tab'],null);

  // The menu reports a key press the page never saw. It is recorded, not run.
  await click(keys('rebuild'));
  await act(async()=>harness.menu.onmessage('next-tab'));await flush();
  assert.match(row('rebuild').querySelector('[role="alert"]').textContent,/is used by Switch tabs forward/);

  await click(row('save').querySelector('[aria-label="Reset Save shortcut"]'));
  assert.equal(applied().save,'CmdOrCtrl+S');
  await click(keys('close-tab'));await press('j');
  const dialog=document.querySelector('.settings-dialog[open]');
  await click(document.querySelector('.settings-dialog[open] [aria-label="Close settings"]'));await flush();
  assert.equal(dialog.open,false);
  await cmdW();assert.equal(canvasTabs().length,tabs,'the old shortcut no longer closes a tab');
  await press('j');assert.equal(canvasTabs().length,tabs-1,'the new shortcut does');

  await flush(160); // A menu command right after recording counts as the same key press.
  await act(async()=>harness.menu.onmessage('settings'));await flush();
  await click(document.querySelector('.settings-dialog[open] [data-settings-tab="shortcuts"]'));
  await click(text(document.querySelector('.settings-dialog[open]'),'Reset all to defaults'));
  await click(text(document.querySelector('.settings-dialog[open]'),'Reset all shortcuts'));
  assert.equal(applied()['close-tab'],'CmdOrCtrl+W');
  assert.equal(localStorage.getItem('cadpad.shortcuts.v1'),null);
  assert.equal(text(document.querySelector('.settings-dialog[open]'),'Reset all to defaults').disabled,true);
});
test('Cmd+W preserves vertical navigation and sidebar panels after a click on panel content',async()=>{
  await mountWorkbench();
  await act(async()=>canvasTabs()[0].focus());
  const section=document.querySelector('[data-sidebar-section="model"]');
  await dockPointer(section,'pointerdown',100,100);
  await cmdW();
  assert.equal(document.querySelector('[data-sidebar-section="model"]'),section);
  assert.ok(document.getElementById('tab-model'),'The vertical Explorer navigation tab stays available');
  assert.ok(document.getElementById('tab-tests'));
  assert.equal(canvasTabs().length,1);
  assert.equal(document.querySelector('.dock-welcome'),null);
});

test('closing the last chat keeps the project open with an empty canvas',async()=>{
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('split-right'));await flush();
  await setValue(document.getElementById('model-prompt'),'Keep this draft');
  await dockPointer(document.querySelectorAll('.dock-canvas .dock-body')[0],'pointerdown',100,100);
  const first=canvasTabs()[0].dataset.tab,second=canvasTabs()[1].dataset.tab;
  await cmdW();
  assert.deepEqual(canvasTabs().map(tab=>tab.dataset.tab),[second]);
  assert.notEqual(first,second);
  await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('.dock-welcome'),null);
  assert.equal(document.getElementById('model-prompt').textContent,'Keep this draft');
  await dockPointer(document.querySelector('.assistant-chat-pane .conversation'),'pointerdown',100,100);
  await cmdW();
  assert.equal(document.querySelectorAll('.assistant-chat-dock [role="tab"]').length,0);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'false');
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('.dock-welcome'),null);
  assert.equal(document.querySelector('.document-name')?.textContent,'Rail assembly');
  await act(async()=>harness.menu.onmessage(`workspace:${harness.project.workspace_id}`));await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly']);
});

test('native Close Tab and Cmd+W both close the active chat without closing the model',async()=>{
  let chats=[{id:'chat-1',title:'First chat',created_at:1,updated_at:1,message_count:1},{id:'chat-2',title:'Second chat',created_at:2,updated_at:2,message_count:1}];
  let activeId='chat-1';
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='remove'){chats=chats.filter(chat=>chat.id!==args.chatId);activeId=chats[0]?.id??'empty';}
      if(args.action==='select')activeId=args.chatId;
      if(args.action==='new'){activeId='fresh-chat';chats.push({id:activeId,title:'New chat',created_at:3,updated_at:3,message_count:0});}
    }
    if(command==='agent_conversation'||command==='agent_chat')return {active_chat_id:activeId,chats:structuredClone(chats),messages:chats.some(chat=>chat.id===activeId&&chat.message_count)?[{role:'user',text:'Hello'}]:[],turn:null};
    return original(command,args);
  };
  await mountWorkbench();
  const body=document.querySelector('.assistant-chat-dock .dock-body');
  dockBounds(body,0,0,400,600);
  const drop=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperties(drop,{dataTransfer:{value:{types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab:'chat-2',area:'chats'})}},clientX:{value:390},clientY:{value:300}});
  await act(async()=>body.dispatchEvent(drop));await flush();
  assert.equal(document.querySelectorAll('.assistant-chat-dock .dock-group').length,2);
  await click(document.querySelector('.assistant-chat-dock [data-tab="chat-2"]'));
  await dockPointer(document.querySelector('.assistant-chat-pane[data-chat-id="chat-2"] .conversation'),'pointerdown',100,100);
  await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  assert.deepEqual(chats.map(chat=>chat.id),['chat-1']);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'true');
  await cmdW();
  assert.deepEqual(chats,[]);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'false');
  assert.ok(document.querySelector('[data-sidebar-section="model"]'));
  assert.ok(document.getElementById('tab-model'));
  assert.equal(document.querySelectorAll('.assistant-chat-dock [role="tab"]').length,0);
  assert.equal(canvasTabs().length,1);
  assert.equal(document.querySelector('.dock-welcome'),null);
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'true');
  assert.deepEqual([...document.querySelectorAll('.assistant-chat-dock [role="tab"]')].map(tab=>tab.dataset.tab),['fresh-chat']);
  assert.equal(document.getElementById('model-prompt').textContent,'');
  await click(document.getElementById('tab-assistant'));
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.querySelector('.assistant-chat-dock [role="tab"]').dataset.tab,'fresh-chat');
  assert.equal(harness.calls.filter(([command,args])=>command==='agent_chat'&&args.action==='new').length,1);
  assert.deepEqual(harness.calls.filter(([command,args])=>command==='agent_chat'&&args.action==='remove').map(([,args])=>args.chatId),['chat-2','chat-1']);
});

test('closing an assistant chat tab removes it immediately and queues rapid consecutive closes',async()=>{
  let chats=[
    {id:'chat-1',title:'First chat',created_at:1,updated_at:1,message_count:1},
    {id:'chat-2',title:'Second chat',created_at:2,updated_at:2,message_count:1},
    {id:'chat-3',title:'Third chat',created_at:3,updated_at:3,message_count:1},
  ];
  let activeId='chat-3';
  const pending=[];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='remove'){
        await new Promise(resolve=>pending.push(resolve));
        chats=chats.filter(chat=>chat.id!==args.chatId);
        if(activeId===args.chatId)activeId=chats.at(-1)?.id??'empty';
      }
      if(args.action==='select')activeId=args.chatId;
    }
    if(command==='agent_conversation'||command==='agent_chat')return {active_chat_id:activeId,chats:structuredClone(chats),messages:chats.some(chat=>chat.id===activeId&&chat.message_count)?[{role:'user',text:'Hello'}]:[],turn:null};
    return original(command,args);
  };
  await mountWorkbench();
  const chatTabs=()=>[...document.querySelectorAll('.assistant-chat-dock [role="tab"]')].map(tab=>tab.dataset.tab);
  assert.deepEqual(chatTabs(),['chat-1','chat-2','chat-3']);
  await click(document.querySelector('.assistant-chat-dock [data-tab="chat-3"]').closest('.dock-tab').querySelector('.tab-close'));
  assert.deepEqual(chatTabs(),['chat-1','chat-2']);
  assert.equal(pending.length,1);
  await click(document.querySelector('.assistant-chat-dock [data-tab="chat-2"]').closest('.dock-tab').querySelector('.tab-close'));
  assert.deepEqual(chatTabs(),['chat-1']);
  while(pending.length){pending.shift()();await flush();}
  assert.deepEqual(chatTabs(),['chat-1']);
  assert.deepEqual(harness.calls.filter(([command,args])=>command==='agent_chat'&&args.action==='remove').map(([,args])=>args.chatId),['chat-3','chat-2']);
});

test('a model can reopen from the remaining sidebar session after its canvas tab closes',async()=>{
  await mountWorkbench();
  await setValue(document.getElementById('model-prompt'),'Retained draft');
  const constructions=harness.constructions;
  await click(document.querySelector('.dock-canvas .tab-close'));
  assert.equal(canvasTabs().length,0);
  await act(async()=>harness.menu.onmessage(`workspace:${harness.project.workspace_id}`));await flush();
  assert.equal(canvasTabs().length,1);
  assert.equal(harness.constructions,constructions);
  assert.equal(document.getElementById('model-prompt').textContent,'Retained draft');
});

test('dock tree moves and reorders tabs, collapses empty splits and bounds resizing',()=>{
  const a=docking.group(['model','move'],'model');
  let tree=docking.placeTab(a,'model',a.id,'bottom');
  assert.equal(tree.kind,'split');assert.equal(tree.axis,'vertical');
  assert.deepEqual(docking.groups(tree).map(g=>g.tabs),[['move'],['model']]);
  const target=docking.groups(tree)[0].id;
  tree=docking.placeTab(tree,'model',target,'center','move');
  assert.equal(tree.kind,'group');assert.deepEqual(tree.tabs,['model','move']);
  tree=docking.placeTab(tree,'tests',tree.id,'right');
  assert.equal(docking.resizeSplit(tree,tree.id,3).ratio,.85);
  assert.equal(docking.resizeSplit(tree,tree.id,-3).ratio,.15);
  const moved=docking.placeTab(tree,'move',docking.groups(tree)[1].id,'bottom');
  assert.equal(docking.groups(moved).flatMap(g=>g.tabs).filter(id=>id==='move').length,1);
  assert.equal(docking.validateDock({kind:'group',id:'g',tabs:['model','model','unknown'],active:'unknown'},new Set(['model'])).active,'model');
});

test('canvas tabs retain independent sessions and focus routes save to the selected model',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();
  second.workspace_id='workspace-2';second.name='Clamp';second.revision='r2';second.motion={...second.motion,workspace_id:'workspace-2',revision:'r2'};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return second;
    if(command==='project'&&args.workspace==='workspace-2')return structuredClone(second);
    return original(command,args);
  };
  await mountWorkbench();
  const first=harness.viewports.at(-1);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Clamp']);
  assert.equal(document.querySelector('.document-name')?.textContent,'Rail assembly','shared chrome header keeps the project identity');
  const created=harness.constructions;
  await click(canvasTabs()[0]);await flush();
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='save_project')[1].workspace,'workspace-1');
  assert.ok(harness.viewports.includes(first));
  assert.equal(harness.constructions,created,'switching tabs must retain the existing viewport');
  await click(canvasTabs()[1]);await flush();
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='save_project')[1].workspace,'workspace-2');
  await click(document.querySelector('[aria-label="Close Rail assembly tab"]'));await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Clamp']);
  await click(document.querySelector('[aria-label="Assistant model"]'));
  await click(document.querySelector('.searchable-select-settings'));
  assert.ok(document.querySelector('.settings-dialog[open]'));
  await click(document.querySelector('[aria-label="Close settings"]'));
  assert.equal(document.querySelector('.settings-dialog[open]'),null);
});

test('right-clicking a tab can close it, the other tabs in its strip, or the whole strip',async()=>{
  const original=harness.invoke.bind(harness);
  const models=['Clamp','Bracket'].map((name,index)=>{const model=fixture();model.workspace_id=`workspace-${index+2}`;model.name=name;model.motion={...model.motion,workspace_id:model.workspace_id};return model;});
  let created=0;
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(models[Math.min(created++,models.length-1)]);
    if(command==='project'){const model=models.find(item=>item.workspace_id===args.workspace);if(model)return structuredClone(model);}
    return original(command,args);
  };
  await mountWorkbench();
  const openMenu=async tab=>{
    await act(async()=>tab.closest('.dock-tab').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:28,clientY:16})));
    await flush();
  };
  await openMenu(canvasTabs()[0]);
  const menuLabel=item=>item.childNodes[0].textContent;
  assert.deepEqual([...document.querySelectorAll('.tab-menu [role="menuitem"]')].map(menuLabel),['Close','Close others','Close all']);
  assert.equal(document.querySelector('.tab-menu-shortcut')?.textContent,/Mac|iPhone|iPad/.test(navigator.platform)?'⌘W':'Ctrl+W');
  assert.equal(document.querySelector('.tab-menu button:disabled').textContent,'Close others');
  await act(async()=>document.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true})));
  await flush();
  assert.equal(document.querySelector('.tab-menu'),null);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Clamp','Bracket']);
  await openMenu(canvasTabs().find(tab=>tab.textContent==='Clamp'));
  await click([...document.querySelectorAll('.tab-menu button')].find(item=>item.childNodes[0].textContent==='Close'));
  await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Bracket']);
  assert.equal(document.querySelector('.tab-menu'),null);
  await openMenu(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));
  await click([...document.querySelectorAll('.tab-menu button')].find(item=>item.textContent==='Close others'));
  await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly']);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  await openMenu(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));
  await click([...document.querySelectorAll('.tab-menu button')].find(item=>item.textContent==='Close all'));
  await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
  assert.equal(canvasTabs().length,1);
  assert.equal(canvasTabs()[0].textContent,'Bracket');
});

test('Ctrl+Tab shows a switcher until Ctrl is released',async()=>{
  const original=harness.invoke.bind(harness);
  const models=['Clamp','Bracket'].map((name,index)=>{const model=fixture();model.workspace_id=`workspace-${index+2}`;model.name=name;model.motion={...model.motion,workspace_id:model.workspace_id};return model;});
  let created=0;
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(models[Math.min(created++,models.length-1)]);
    if(command==='project'){const model=models.find(item=>item.workspace_id===args.workspace);if(model)return structuredClone(model);}
    return original(command,args);
  };
  await mountWorkbench();
  const selected=()=>canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent;
  const highlighted=()=>document.querySelector('.tab-switcher [aria-selected="true"] span')?.textContent;
  const switcherTitles=()=>[...document.querySelectorAll('.tab-switcher [role="option"] span')].map(node=>node.textContent);
  const assistantTitle=()=>document.querySelector('.assistant-chat-dock [role="tab"] span').textContent;
  const down=(shift=false)=>act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Tab',code:'Tab',ctrlKey:true,shiftKey:shift,bubbles:true,cancelable:true})));
  const up=()=>act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keyup',{key:'Control',code:'ControlLeft',bubbles:true})));
  assert.equal(selected(),'Rail assembly');
  await down();await flush();
  assert.deepEqual(switcherTitles(),['Rail assembly',assistantTitle()],'the switcher lists the model and the assistant tab');
  assert.equal(selected(),'Rail assembly','the open tab stays put while Ctrl is held');
  assert.equal(highlighted(),assistantTitle());
  assert.match(document.querySelector('.tab-switcher p').textContent,/Release to switch/);
  await up();await flush();
  assert.equal(document.querySelector('.tab-switcher'),null);
  assert.equal(selected(),'Rail assembly','releasing on the assistant tab leaves the model tab in place');
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Clamp','Bracket']);
  assert.equal(selected(),'Bracket');
  await dockPointer(document.querySelector('.dock-canvas .dock-body'),'pointerdown',30,80);
  await down();await flush();
  assert.equal(selected(),'Bracket','the open tab stays put while Ctrl is held');
  assert.deepEqual(switcherTitles(),['Rail assembly','Clamp','Bracket',assistantTitle()]);
  assert.equal(highlighted(),assistantTitle());
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keyup',{key:'Tab',code:'Tab',ctrlKey:true,bubbles:true})));await flush();
  assert.equal(highlighted(),assistantTitle(),'releasing Tab leaves the switcher open');
  await flush(20);
  await down();await flush();
  assert.equal(highlighted(),'Rail assembly');
  await up();await flush();
  assert.equal(document.querySelector('.tab-switcher'),null);
  assert.equal(selected(),'Rail assembly');
  await down(true);await flush();
  assert.equal(selected(),'Rail assembly');
  assert.equal(highlighted(),assistantTitle(),'Ctrl+Shift+Tab moves backward onto the assistant tab');
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));await flush();
  assert.equal(document.querySelector('.tab-switcher'),null);
  assert.equal(selected(),'Rail assembly','Escape dismisses the switcher without changing tabs');
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:']',code:'BracketRight',metaKey:true,shiftKey:true,bubbles:true,cancelable:true})));await flush();
  assert.equal(document.querySelector('.tab-switcher'),null);
  assert.equal(selected(),'Clamp','Command-Shift-] still switches immediately');
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Control',code:'ControlLeft',ctrlKey:true,bubbles:true})));
  await act(async()=>harness.menu.onmessage('next-tab'));await flush();
  assert.equal(selected(),'Clamp');
  assert.equal(highlighted(),'Bracket','the menu shortcut opens the switcher while Ctrl is held');
  await up();await flush();
  assert.equal(selected(),'Bracket');
  document.getElementById('model-prompt').focus();
  await flush(20);
  await down();await flush();
  assert.equal(selected(),'Bracket');
  assert.deepEqual(switcherTitles(),[assistantTitle(),'Rail assembly','Clamp','Bracket'],'the composer starts the cycle at the assistant tabs');
  assert.equal(highlighted(),'Rail assembly','Ctrl+Tab still opens the switcher from the composer');
  await up();await flush();
  assert.equal(selected(),'Rail assembly');
});

test('Ctrl+Tab shows the assistant switcher until Ctrl is released',async()=>{
  const chats=[
    {id:'chat-1',title:'First chat',created_at:1,updated_at:1,message_count:1},
    {id:'chat-2',title:'Second chat',created_at:2,updated_at:2,message_count:1},
    {id:'chat-3',title:'Third chat',created_at:3,updated_at:3,message_count:1},
  ];
  let activeId='chat-3';
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'&&args.action==='select')activeId=args.chatId;
    if(command==='agent_conversation'||command==='agent_chat')return {active_chat_id:activeId,chats:structuredClone(chats),messages:[{role:'user',text:'Hello'}],turn:null};
    return original(command,args);
  };
  await mountWorkbench();
  const selected=()=>document.querySelector('.assistant-chat-dock [role="tab"][aria-selected="true"]').dataset.tab;
  const canvasSelected=()=>canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent;
  const highlighted=()=>document.querySelector('.tab-switcher [aria-selected="true"] span')?.textContent;
  const switcherTitles=()=>[...document.querySelectorAll('.tab-switcher [role="option"] span')].map(node=>node.textContent);
  const down=(shift=false)=>act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Tab',code:'Tab',ctrlKey:true,shiftKey:shift,bubbles:true,cancelable:true})));
  const up=()=>act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keyup',{key:'Control',code:'ControlLeft',bubbles:true})));
  assert.equal(selected(),'chat-3');
  await dockPointer(document.querySelector('.assistant-chat-dock .dock-body'),'pointerdown',30,80);
  await down(true);await flush();
  assert.equal(selected(),'chat-3','the chat stays put while Ctrl is held');
  assert.deepEqual(switcherTitles(),['First chat','Second chat','Third chat','Rail assembly']);
  assert.equal(highlighted(),'Second chat','Ctrl+Shift+Tab moves backward through assistant tabs');
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));await flush();
  assert.equal(selected(),'chat-3');
  await down();await flush();
  assert.equal(highlighted(),'Rail assembly','the cycle continues into the canvas tab');
  await up();await flush();
  assert.equal(document.querySelector('.tab-switcher'),null);
  assert.equal(selected(),'chat-3');
  assert.equal(canvasSelected(),'Rail assembly');
  await down();await flush();
  assert.deepEqual(switcherTitles(),['Rail assembly','First chat','Second chat','Third chat'],'a canvas selection lists models before assistant tabs');
  assert.equal(highlighted(),'First chat');
  assert.equal(canvasSelected(),'Rail assembly','the model stays put while Ctrl is held');
  await up();await flush();
  assert.equal(selected(),'chat-1');
  assert.equal(canvasSelected(),'Rail assembly');
});

test('New Project replaces open model tabs while New Model adds another tab',async()=>{
  const original=harness.invoke.bind(harness);let opens=0;
  const second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.motion={...second.motion,workspace_id:'workspace-2'};
  const third=fixture();third.workspace_id='workspace-3';third.name='Bracket';third.motion={...third.motion,workspace_id:'workspace-3'};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(opens++?third:second);
    if(command==='save_project'&&args.workspace===third.workspace_id)return structuredClone(third);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Clamp']);
  await act(async()=>harness.menu.onmessage('new-project'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Bracket']);
  assert.match(document.querySelector('.workbench-header-slot')?.textContent||'',/Bracket/);
});

test('canvas right and down splits retain viewports, resize and close without deleting workspaces',async()=>{
  await mountWorkbench();
  const first=harness.viewports.at(-1);
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.ok(harness.viewports.includes(first));
  const separator=document.querySelector('[aria-label="Resize canvas split"]');
  await act(async()=>separator.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true})));
  assert.equal(document.querySelector('[aria-label="Resize canvas split"]').getAttribute('aria-valuenow'),'55');
  await click(document.querySelectorAll('.dock-canvas .dock-group')[1].querySelector('[role="tab"]'));await act(async()=>harness.menu.onmessage('split-down'));await flush(20);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,3);
  await click(document.querySelectorAll('.dock-canvas .tab-close')[2]);await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.equal(harness.calls.some(([name])=>/delete.*workspace|remove.*workspace/.test(name)),false);
});

test('sidebar sections collapse independently and move between sidebars without replacing content',async()=>{
  await mountWorkbench();
  assert.equal(document.querySelectorAll('.sidebar-sections[data-dock-area="left"] > .sidebar-section').length,1,'activity rail keeps one exclusive left tool');
  assert.ok(!document.querySelector('.docked-sidebar > .dock-area > .dock-group > .dock-tabs [role="tablist"]'),'Unsplit sidebars use section headings; nested assistant tabs are allowed');
  const assistant=document.getElementById('model-prompt');
  await click(document.getElementById('tab-tests'));await flush();
  assert.equal(document.querySelectorAll('.sidebar-sections[data-dock-area="left"] > .sidebar-section').length,1);
  assert.ok(document.querySelector('.docked-sidebar.left [data-sidebar-section="test"]'));
  const target=document.querySelector('.sidebar-sections[data-dock-area="left"]');
  const event=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperty(event,'dataTransfer',{value:{types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab:'assistant',area:'right'})}});
  await act(async()=>target.dispatchEvent(event));await flush();
  assert.ok(!document.querySelector('.docked-sidebar.right'),'Moving the last right tool closes the right sidebar');
  assert.ok(document.getElementById('model-prompt')===assistant,'Moving the assistant preserves its composer node');
  assert.ok(document.querySelector('.docked-sidebar.left [data-sidebar-section="assistant"]'));
});

test('split views keep separate selections and restore the saved tab and split layout',async()=>{
  await mountWorkbench();
  const first=harness.viewports.at(-1);
  await act(async()=>first.onSelect({revision:'r1',instance_id:'rail',entity_id:'part:0'}));await flush();
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  const second=harness.viewports.at(-1);
  assert.notEqual(first,second);
  await act(async()=>second.onSelect({revision:'r1',instance_id:'carriage',entity_id:'part:0'}));await flush();
  assert.match(document.querySelector('#panel-model .part-row.selected').textContent,/carriage/);
  await click(canvasTabs()[0]);await flush();
  assert.match(document.querySelector('#panel-model .part-row.selected').textContent,/rail/);
  await flush(230);
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.canvas.kind,'split');
  assert.equal(saved.documents.length,2);
  await mountWorkbench();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.equal(canvasTabs().length,2);
});

test('Open Recent lists other saved projects, most recently used first',async()=>{
  const original=harness.invoke.bind(harness);
  const saved=(id,name,folder)=>({workspace_id:id,name,running:0,project_directory:folder});
  harness.invoke=async(command,args)=>{
    if(command==='workspaces')return [
      saved('workspace-2','Alpha','/Users/me/Code/Alpha'),saved('workspace-3','Bracket','/Users/me/Work/big/jobs/2026/Bracket'),saved('workspace-4','Bracket','/c/Bracket'),
      saved('workspace-1','Rail assembly','/r/Rail assembly'),
      {...saved('view-1','Alpha','/Users/me/Code/Alpha'),model_parent:'workspace-2'},{workspace_id:'draft',name:'Draft',running:0},
    ];
    if(command==='project'&&args.workspace==='workspace-4')return {...structuredClone(harness.project),workspace_id:'workspace-4',name:'Bracket',project_directory:'/c/Bracket'};
    return original(command,args);
  };
  const listed=()=>harness.calls.findLast(([name])=>name==='set_recent_projects')[1].projects;
  await mountWorkbench();
  assert.deepEqual(listed(),[{id:'workspace-2',name:'Alpha — ~/Code'},{id:'workspace-3',name:'Bracket — …/jobs/2026'},{id:'workspace-4',name:'Bracket — /c'}]);
  await act(async()=>harness.menu.onmessage('workspace:workspace-4'));await flush(30);
  assert.deepEqual(listed().map(item=>item.id),['workspace-1','workspace-2','workspace-3']);
});

test('closing all tabs shows recent models and relaunch reopens the focused workspace',async()=>{
  const original=harness.invoke.bind(harness);let newCalls=0;
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){newCalls++;return structuredClone(harness.project);}return original(command,args);};
  await mountWorkbench();
  const bar=document.querySelector('.app-status-bar');
  await click(document.querySelector('.dock-canvas .tab-close'));await flush();
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('.app-status-bar'),bar);
  assert.equal(bar.querySelector('.footer-meta'),null);
  assert.ok(bar.querySelector('.status-indicator'));
  assert.ok(bar.querySelector('.footer-unit'));
  await closeWorkbenchTabs();
  assert.equal(document.querySelector('.app-status-bar'),bar);
  assert.match(document.querySelector('.dock-welcome')?.textContent||'',/Cadpad|Open folder|Recent/);
  assert.ok(document.querySelector('.dock-welcome-recent .dock-welcome-open'),'closed tabs should still offer recent workspaces');
  await flush(230);await mountWorkbench();
  assert.equal(canvasTabs().length,1,'relaunch should reopen the focused workspace instead of a blank splash');
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(newCalls,0);
  await click(document.querySelector('.dock-canvas .tab-close'));await flush();
  await closeWorkbenchTabs();
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.equal(newCalls,1);
  assert.equal(canvasTabs().length,1);
});

test('welcome recent list can remove one workspace or clear all',async()=>{
  const original=harness.invoke.bind(harness);
  const second={workspace_id:'workspace-2',name:'Clamp',running:0,project_directory:'/projects/fixtures/Clamp'};
  harness.invoke=async(command,args)=>{
    if(command==='workspaces')return [{workspace_id:harness.project.workspace_id,name:harness.project.name,running:0},second];
    if(command==='forget_workspace'){harness.calls.push([command,args]);return;}
    if(command==='forget_workspaces'){harness.calls.push([command,args]);return 2;}
    return original(command,args);
  };
  await mountWorkbench();
  await click(document.querySelector('.dock-canvas .tab-close'));await flush();
  await closeWorkbenchTabs();
  assert.equal(document.querySelectorAll('.dock-welcome-recent .dock-welcome-open').length,2);
  const path=document.querySelector('.dock-welcome-path');
  assert.equal(path.textContent,second.project_directory);
  assert.equal(path.title,second.project_directory);
  assert.equal(document.querySelectorAll('.dock-welcome-path').length,1);
  await click(document.querySelector('[aria-label="Remove Clamp from recent"]'));await flush();
  assert.equal(harness.calls.some(([name,args])=>name==='forget_workspace'&&args.workspace==='workspace-2'),true);
  assert.equal(document.querySelectorAll('.dock-welcome-recent .dock-welcome-open').length,1);
  await click(button('Clear all'));await flush();
  assert.equal(harness.calls.some(([name])=>name==='forget_workspaces'),true);
  assert.equal(document.querySelector('.dock-welcome-recent'),null);
});

test('tab keyboard navigation selects the next model without losing its assistant draft',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.motion={...second.motion,workspace_id:'workspace-2'};
  harness.invoke=async(command,args)=>command==='new_scratchpad'?second:original(command,args);
  await mountWorkbench();
  await setValue(document.getElementById('model-prompt'),'Draft for rail');
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.equal(document.getElementById('model-prompt').textContent,'Draft for rail');
  await act(async()=>canvasTabs()[1].dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowLeft',bubbles:true})));await flush();
  assert.equal(canvasTabs()[0].getAttribute('aria-selected'),'true');
  assert.equal(document.getElementById('model-prompt').textContent,'Draft for rail');
});

test('clicking inside an inactive portaled canvas focuses its pane and viewport routing remains scoped',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.revision='r2';second.motion={...second.motion,workspace_id:'workspace-2',revision:'r2'};
  second.model.parts=second.model.parts.slice(0,1);
  harness.invoke=async(command,args)=>command==='new_scratchpad'?second:original(command,args);
  await mountWorkbench();
  const bar=document.querySelector('.docked-main + .app-status-bar');
  assert.ok(bar);
  assert.equal(bar.querySelector('.footer-meta').textContent,'2 parts');
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(20);
  assert.deepEqual([...document.querySelectorAll('.app-status-bar')],[bar]);
  assert.equal(bar.querySelector('.footer-meta').textContent,'1 part');
  const secondReadout=bar.querySelector('.hover-status');
  assert.equal(harness.viewer.findLast(([name])=>name==='statusContainer')[1],secondReadout);
  const panes=document.querySelectorAll('.dock-canvas .dock-group');
  await act(async()=>panes[0].querySelector('.workspace').dispatchEvent(new dom.window.Event('pointerdown',{bubbles:true})));await flush();
  assert.equal(bar.querySelector('.footer-meta').textContent,'2 parts');
  assert.equal(secondReadout.isConnected,false);
  assert.equal(harness.viewer.findLast(([name])=>name==='statusContainer')[1],bar.querySelector('.hover-status'));
  assert.ok(panes[0].classList.contains('focused'));
  assert.equal(panes[0].querySelector('[role="tab"]').getAttribute('aria-selected'),'true');
  await act(async()=>harness.view.onmessage({id:'second-view',workspace_id:'workspace-2',revision:'r2',command:'dimensions',arguments:{visible:true,scope:'all'}}));await flush();
  const reply=harness.calls.findLast(([name,args])=>name==='complete_view'&&args.requestId==='second-view')[1].reply;
  assert.equal(reply.data.workspace_id,'workspace-2');
  assert.equal(reply.data.revision,'r2');
  assert.match(document.querySelector('.workbench-header-slot').textContent,/Rail assembly/);
});

test('a capture of a model without a canvas is drawn offscreen and leaves the tabs alone',async()=>{
  const original=harness.invoke.bind(harness),unopened=fixture();unopened.workspace_id='workspace-2';unopened.revision='r2';unopened.motion={...unopened.motion,workspace_id:'workspace-2',revision:'r2'};
  harness.invoke=async(command,args)=>{
    if(command==='project'&&args?.workspace==='workspace-2'){harness.calls.push([command,args]);return structuredClone(unopened);}
    return original(command,args);
  };
  harness.capture=viewport=>({image:'png',revision:viewport.presented.revision});
  await mountWorkbench();
  const tabs=canvasTabs().map(tab=>tab.textContent),viewers=harness.constructions;
  const send=(id,revision)=>harness.view.onmessage({id,workspace_id:'workspace-2',revision,command:'capture',arguments:{width:640,height:480,motion:unopened.motion}});
  const reply=id=>harness.calls.find(([name,args])=>name==='complete_view'&&args.requestId===id)[1].reply;
  await act(async()=>{send('first-angle','r2');send('second-angle','r2');});await flush(20);
  for(const id of ['first-angle','second-angle'])assert.equal(reply(id).data?.revision,'r2',reply(id).error?.message);
  assert.equal(harness.constructions,viewers+1,'one viewer serves every angle');
  assert.equal(harness.viewer.filter(call=>call[0]==='load'&&call[4]==='workspace-2').length,1,'the scene is loaded once');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),tabs);
  await act(async()=>send('old-revision','r1'));await flush(20);
  assert.equal(reply('old-revision').error.code,'STALE_ENTITY');
  assert.ok(document.querySelector('.offscreen-capture'));
  await act(async()=>root.render(null));
  assert.equal(document.querySelector('.offscreen-capture'),null,'closing the window releases the viewer');
});

test('a capture of a background tab draws a revision the tab has not shown yet',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.revision='r2';second.motion={...second.motion,workspace_id:'workspace-2',revision:'r2'};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(second);
    if(command==='project'&&args?.workspace==='workspace-2')return structuredClone(second);
    return original(command,args);
  };
  harness.capture=viewport=>({image:'png',revision:viewport.presented.revision});
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  await click(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));await flush(20);
  second.revision='r3';second.motion={...second.motion,revision:'r3'};
  await act(async()=>{for(const stream of harness.streams.values())stream.onmessage?.({workspace_id:'workspace-2',kind:'refresh'});});await flush(30);
  await act(async()=>harness.view.onmessage({id:'background-view',workspace_id:'workspace-2',revision:'r3',command:'capture',arguments:{width:640,height:480,motion:second.motion}}));await flush(20);
  const reply=harness.calls.findLast(([name,args])=>name==='complete_view'&&args.requestId==='background-view')[1].reply;
  assert.equal(reply.data?.revision,'r3',reply.error?.message);
  assert.ok(document.querySelector('.offscreen-capture'));
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Rail assembly');
});

test('viewport capture routes to a model tab that is open but not frontmost',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.revision='r2';second.motion={...second.motion,workspace_id:'workspace-2',revision:'r2'};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return second;
    if(command==='project'&&args?.workspace==='workspace-2')return structuredClone(second);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.equal(canvasTabs().length,2);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Clamp');
  await click(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));await flush(20);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Rail assembly');
  await act(async()=>harness.view.onmessage({id:'hidden-tab-view',workspace_id:'workspace-2',revision:'r2',command:'dimensions',arguments:{visible:true,scope:'all'}}));await flush();
  const reply=harness.calls.findLast(([name,args])=>name==='complete_view'&&args.requestId==='hidden-tab-view')[1].reply;
  assert.equal(reply.error,undefined,reply.error?.message||'hidden tab should still accept viewport requests');
  assert.equal(reply.data.workspace_id,'workspace-2');
  assert.equal(reply.data.revision,'r2');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Rail assembly','routing must not steal the frontmost tab');
});

test('pane headers omit add and split controls while native canvas splitting stays available',async()=>{
  await mountWorkbench();
  assert.equal(document.querySelector('.dock-open-menu'),null);
  assert.equal(document.querySelector('[aria-label^="Split canvas"]'),null);
  assert.equal(document.querySelector('[aria-label="Add sidebar panel"]'),null);
  await act(async()=>harness.menu.onmessage('split-right'));await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.equal(document.querySelector('.docked-sidebar .dock-divider'),null);
});

test('moving a model tab collapses its old group and retains the actual canvas instance',async()=>{
  await mountWorkbench();
  const canvas=document.querySelector('.dock-canvas .workspace'),tab=canvasTabs()[0].getAttribute('data-tab');
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  const count=harness.constructions;
  const target=document.querySelectorAll('.dock-canvas .dock-body')[1];
  const event=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperty(event,'dataTransfer',{value:{types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab,area:'canvas'})}});
  await act(async()=>target.dispatchEvent(event));await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
  assert.equal(canvasTabs().length,2);
  assert.ok(document.querySelector('.dock-canvas .dock-body').contains(canvas));
  assert.equal(harness.constructions,count);
  await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  assert.equal(canvasTabs().length,1);
});

test('build failures are attached to the affected canvas with concise diagnostics',async()=>{
  harness.project.external_tracking=true;
  await mountWorkbench();
  const diagnostics={code:'BUILD_FAILED',message:"Operation not permitted: '/app/runs/source/out'",details:{traceback:'Traceback:\n  File "/app/runs/source/front_fender.py", line 343, in <module>\n    main()\n  File "/app/runs/source/front_fender.py", line 307, in main\n    OUT.mkdir()\nPermissionError: Operation not permitted',logs:''}};
  await act(async()=>harness.activity.onmessage({workspace_id:'workspace-1',kind:'job_failed',job:{id:'failed-export',state:'failed',actor:'local-user',diagnostics}}));await flush();
  const drawer=document.querySelector('.dock-canvas .workspace>.build-diagnostics');
  assert.ok(drawer);assert.equal(drawer.open,true);
  assert.match(drawer.querySelector('summary').textContent,/front_fender.py:307/);
  assert.match(drawer.querySelector('[role="alert"]').textContent,/tried to write files/);
  assert.equal(drawer.querySelector('.build-error-technical').open,false);
  assert.equal(button('Set up entry point…'),undefined);
});

test('restoring a model with a failed latest build retains its model-scoped diagnostics',async()=>{
  const project=structuredClone(harness.project);
  project.activity=[{id:'previous-failure',state:'failed',diagnostics:{message:'Missing builder output'}}];
  harness.invoke=async(command,args)=>{
    if(command==='initialize'||command==='project')return project;
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    if(command==='agent_conversation')return {messages:[],turn:null};
    return {id:'unused',state:'succeeded'};
  };
  await mountWorkbench();
  assert.match(document.querySelector('.build-diagnostics').textContent,/Missing builder output/);
});

async function dockPointer(target,type,x,y){
  await act(async()=>{const event=new dom.window.MouseEvent(type,{bubbles:true,cancelable:true,button:0,clientX:x,clientY:y});Object.defineProperty(event,'pointerId',{value:41});target.dispatchEvent(event);});
}
function dockBounds(element,left=100,top=100,width=600,height=400){element.getBoundingClientRect=()=>({left,top,width,height,right:left+width,bottom:top+height,x:left,y:top,toJSON(){}});}

test('pointer dragging a lone model tab onto an edge creates a split view with clear previews',async()=>{
  await mountWorkbench();
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;dockBounds(body);
  document.elementFromPoint=()=>body;
  try{
    await dockPointer(canvasTabs()[0],'pointerdown',20,20);
    await dockPointer(window,'pointermove',110,300);
    assert.match(document.querySelector('.dock-drag-ghost').textContent,/Split left/);
    assert.ok(document.querySelector('.dock-canvas .dock-drop-preview.left'));
    assert.equal(document.querySelectorAll('.dock-drop-compass>span').length,5);
    await dockPointer(window,'pointerup',110,300);await flush(20);
    assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
    assert.equal(canvasTabs().length,2);
    assert.equal(document.querySelector('.dock-drag-ghost'),null);
    assert.equal(document.body.classList.contains('dock-dragging'),false);
  }finally{document.elementFromPoint=old;}
});

test('dragging a compact sidebar heading moves its section and keeps its content',async()=>{
  await mountWorkbench();
  const original=document.getElementById('panel-model');
  const stack=document.querySelector('.sidebar-sections[data-dock-area="right"]');
  const section=document.querySelector('[data-sidebar-section="assistant"]');
  const target=stack.querySelector('.sidebar-view-heading'),old=document.elementFromPoint;
  dockBounds(stack,900,100,300,400);dockBounds(section,900,100,300,400);dockBounds(target,900,100,300,40);
  document.elementFromPoint=()=>target;
  try{
    await dockPointer(document.querySelector('[aria-label="Move Explorer view"]'),'pointerdown',50,50);
    // Exact stack center — nearby compass bands would advertise a split.
    await dockPointer(window,'pointermove',1050,300);
    assert.match(document.querySelector('.dock-drag-ghost').textContent,/Move section/);
    await dockPointer(window,'pointerup',1050,300);await flush();
    assert.deepEqual([...document.querySelectorAll('.docked-sidebar.right .sidebar-sections[data-dock-area="right"] > [data-sidebar-section]')].map(section=>section.dataset.sidebarSection),['assistant','model']);
    assert.equal(document.getElementById('panel-model'),original);
    assert.equal(document.getElementById('sidebar-content-model').hidden,false);
  }finally{document.elementFromPoint=old;}
});

test('dragging a sidebar tool onto another pane edge splits that sidebar',async()=>{
  await mountWorkbench();
  const stack=document.querySelector('.sidebar-sections[data-dock-area="right"]');
  // Headings occupy the top strip; splits must still win on edge zones there.
  const target=stack.querySelector('.sidebar-view-heading');
  const old=document.elementFromPoint;dockBounds(stack,900,100,300,400);dockBounds(target,900,100,300,40);
  document.elementFromPoint=()=>target;
  try{
    await dockPointer(document.querySelector('[aria-label="Move Explorer view"]'),'pointerdown',50,50);
    await dockPointer(window,'pointermove',910,120);
    assert.match(document.querySelector('.dock-drag-ghost').textContent,/Split left/);
    assert.ok(document.querySelector('.sidebar-sections .dock-drop-preview.left'));
    await dockPointer(window,'pointerup',910,120);await flush();
    assert.equal(document.querySelectorAll('.dock-right > .dock-split > .dock-branch > .dock-group').length,2);
    assert.deepEqual([...document.querySelectorAll('.dock-right > .dock-split > .dock-branch > .dock-group > .dock-tabs [data-tab]')].map(tab=>tab.dataset.tab).sort(),['assistant','model']);
    assert.equal(document.querySelector('.docked-sidebar.left'),null);
    assert.ok(document.querySelector('.docked-sidebar.right .dock-divider'));
  }finally{document.elementFromPoint=old;}
});

test('dragging Requirements from the activity rail onto the Explorer pane creates a left split',async()=>{
  await mountWorkbench();
  const stack=document.querySelector('.sidebar-sections[data-dock-area="left"]');
  const heading=document.querySelector('[data-sidebar-section="model"] .sidebar-section-heading');
  assert.ok(stack);assert.ok(heading);
  const old=document.elementFromPoint;dockBounds(stack,80,80,280,420);dockBounds(heading,80,80,280,36);
  document.elementFromPoint=()=>heading;
  try{
    await dockPointer(document.getElementById('tab-tests'),'pointerdown',30,90);
    await dockPointer(window,'pointermove',330,200);
    assert.match(document.querySelector('.dock-drag-ghost')?.textContent||'',/Requirements/);
    assert.match(document.querySelector('.dock-drag-ghost')?.textContent||'',/Split right|Split below|Split left|Split above/);
    assert.ok(document.querySelector('.sidebar-sections .dock-drop-preview'));
    await dockPointer(window,'pointerup',330,200);await flush();
    assert.equal(document.querySelectorAll('.docked-sidebar.left .dock-group').length,2,'Requirements should split beside Model instead of replacing it');
    assert.deepEqual([...document.querySelectorAll('.docked-sidebar.left [data-tab]')].map(tab=>tab.dataset.tab).sort(),['model','test']);
    assert.ok(document.querySelector('.docked-sidebar.left .dock-divider'));
    assert.equal(document.getElementById('panel-model')?.closest('.docked-sidebar.left')!=null,true);
    assert.equal(document.getElementById('panel-test')?.closest('.docked-sidebar.left')!=null,true);
  }finally{document.elementFromPoint=old;}
});

test('stacked sidebar sections expose a vertical resize handle between expanded tools',async()=>{
  await mountWorkbench();
  const stack=document.querySelector('.sidebar-sections[data-dock-area="left"]');
  const model=document.querySelector('[data-sidebar-section="model"]');
  const old=document.elementFromPoint;dockBounds(stack,80,80,280,500);dockBounds(model,80,80,280,500);
  document.elementFromPoint=()=>model;
  try{
    // Stay outside edge bands and the docking-compass cross so this joins the accordion.
    await dockPointer(document.getElementById('tab-tests'),'pointerdown',30,160);
    await dockPointer(window,'pointermove',220,400);
    await dockPointer(window,'pointerup',220,400);await flush();
    const joined=document.querySelector('.sidebar-sections[data-dock-area="left"]');
    assert.ok(joined?.classList.contains('is-stacked'));
    assert.deepEqual([...joined.querySelectorAll(':scope > [data-sidebar-section]')].map(section=>section.dataset.sidebarSection),['model','test']);
    const resizer=joined.querySelector('[aria-label="Resize Explorer and Requirements"]');
    assert.ok(resizer);
    const modelSection=joined.querySelector('[data-sidebar-section="model"]');
    const testSection=joined.querySelector('[data-sidebar-section="test"]');
    dockBounds(modelSection,80,80,280,220);dockBounds(testSection,80,300,280,220);
    await dockPointer(resizer,'pointerdown',220,300);
    await dockPointer(window,'pointermove',220,360);await flush();
    const style=element=>Number(dom.window.getComputedStyle(element).getPropertyValue('--section-weight'));
    assert.ok(style(modelSection)>style(testSection));
    await dockPointer(window,'pointerup',220,360);await flush();
    await act(async()=>resizer.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));await flush();
    assert.equal(style(modelSection),1);
    assert.equal(style(testSection),1);
  }finally{document.elementFromPoint=old;}
});

test('Escape cancels a pointer drag without changing the split layout',async()=>{
  await mountWorkbench();
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;dockBounds(body);document.elementFromPoint=()=>body;
  try{
    await dockPointer(canvasTabs()[0],'pointerdown',20,20);
    await dockPointer(window,'pointermove',690,300);
    assert.ok(document.querySelector('.dock-drop-preview.right'));
    await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
    await dockPointer(window,'pointerup',690,300);await flush();
    assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
    assert.equal(canvasTabs().length,1);
    assert.equal(document.querySelector('.dock-drag-ghost'),null);
    assert.equal(document.body.classList.contains('dock-dragging'),false);
  }finally{document.elementFromPoint=old;}
});

test('pointer dragging a section can reopen a closed sidebar at the window edge',async()=>{
  await mountWorkbench();await click(document.getElementById('tab-assistant'));await flush();
  assert.ok(!document.querySelector('.docked-sidebar.right'),'Moving the last right tool closes the right sidebar');
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;document.elementFromPoint=()=>body;
  try{
    await dockPointer(document.querySelector('[aria-label="Move Explorer view"]'),'pointerdown',60,20);
    await dockPointer(window,'pointermove',990,300);
    const target=document.querySelector('.dock-outer-target.right');assert.ok(target);dockBounds(target,970,0,30,600);
    await dockPointer(window,'pointermove',990,300);
    await dockPointer(window,'pointerup',990,300);await flush();
    assert.ok(document.querySelector('.docked-sidebar.right [data-sidebar-section="model"]'));
    assert.equal(document.querySelector('.docked-sidebar.left [data-sidebar-section="model"]'),null);
  }finally{document.elementFromPoint=old;}
});

test('whole groups preserve tab order and selection when moved to a new split',()=>{
  const a=docking.group(['a','b'],'b'),b=docking.group(['c'],'c');
  const tree={kind:'split',id:'root',axis:'horizontal',ratio:.4,first:a,second:b};
  const next=docking.placeTabs(tree,['a','b'],b.id,'bottom',undefined,'b');
  assert.deepEqual(docking.groups(next).map(g=>g.tabs),[['c'],['a','b']]);
  assert.equal(docking.groups(next)[1].active,'b');
  const rect={left:0,top:0,width:500,height:300};
  for(const [x,y,edge] of [[10,150,'left'],[490,150,'right'],[250,10,'top'],[250,290,'bottom'],[250,150,'center'],[280,150,'right'],[250,120,'top']])assert.equal(docking.dockEdgeAt(x,y,rect),edge);
});

test('pointer dragging cancels when the app loses focus and restores ordinary clicks',async()=>{
  await mountWorkbench();
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;dockBounds(body);document.elementFromPoint=()=>body;
  try{
    await dockPointer(canvasTabs()[0],'pointerdown',20,20);
    await dockPointer(window,'pointermove',110,300);
    assert.ok(document.querySelector('.dock-drag-ghost'));
    await act(async()=>window.dispatchEvent(new dom.window.Event('blur')));
    await dockPointer(window,'pointerup',110,300);await flush();
    assert.equal(document.querySelector('.dock-drag-ghost'),null);
    assert.equal(document.body.classList.contains('dock-dragging'),false);
    assert.equal(canvasTabs().length,1);
    await click(document.querySelector('.dock-canvas .tab-close'));
    assert.equal(canvasTabs().length,0);
  }finally{document.elementFromPoint=old;}
});

test('Cmd+O replaces every model view with the selected project and cancellation preserves it',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();
  second.workspace_id='workspace-opened';second.name='Stringer';second.motion={...second.motion,workspace_id:second.workspace_id};
  let cancel=false;
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return cancel?{cancelled:true}:{project:structuredClone(second),job:null};
    if(command==='save_project'&&args.workspace===second.workspace_id){harness.calls.push([command,args]);return structuredClone(second);}
    if(command==='project'&&args.workspace===second.workspace_id)return structuredClone(second);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  assert.equal(canvasTabs().length,2);
  await act(async()=>harness.menu.onmessage('open'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Stringer']);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='save_project')[1].workspace,'workspace-opened');
  cancel=true;
  await act(async()=>harness.menu.onmessage('open'));await flush(20);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Stringer']);
  await flush(230);
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.projectWorkspace,'workspace-opened');
  assert.ok(saved.documents.every(doc=>doc.workspace==='workspace-opened'));
});

test('Explorer has independent CAD sections in the actual docked view',async()=>{
  localStorage.clear();
  await mountWorkbench();
  const panel=document.getElementById('panel-model');
  assert.equal(document.querySelector('.docked-sidebar.left .sidebar-view-heading button').textContent,'Explorer');
  const buttons=[...panel.querySelectorAll('.sidebar-content-sections>.sidebar-section>.sidebar-section-heading button')];
  assert.ok(buttons.some(button=>button.textContent==='Models'));
  assert.ok(buttons.some(button=>button.textContent==='Parts'));
  const project=buttons.find(button=>button.textContent==='Models');
  const model=buttons.find(button=>button.textContent==='Parts');
  assert.equal(project.getAttribute('aria-expanded'),'true');
  assert.equal(model.getAttribute('aria-expanded'),'false');
  await click(model);
  assert.equal(model.getAttribute('aria-expanded'),'true');
  await click(project);
  assert.equal(project.getAttribute('aria-expanded'),'false');
  assert.equal(document.getElementById(project.getAttribute('aria-controls')).hidden,true);
  assert.equal(document.getElementById(model.getAttribute('aria-controls')).hidden,false);
  await click(model);
  assert.equal(model.getAttribute('aria-expanded'),'false');
  await click(project);
  assert.equal(document.getElementById(project.getAttribute('aria-controls')).hidden,false);
  assert.equal(document.getElementById(model.getAttribute('aria-controls')).hidden,true);
  await click(project);
  await click(model);
  await mountWorkbench();
  assert.ok(document.querySelector('#panel-model [aria-label="Expand Models section"]'));
  assert.ok(document.querySelector('#panel-model [aria-label="Collapse Parts section"]'));
});

test('external file changes open a workspace tab with filters and conflict resolution',async()=>{
  const original=harness.invoke.bind(harness),path='alpha/playground/mechanism/model.py';
  harness.project.external_tracking=true;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed:true,fingerprint:'disk-change-1',changes:{[path]:'modified','parts/new.py':'added','parts/old.py':'deleted'},conflicts:[path]};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  const trigger=document.querySelector('[aria-label="Review files changed outside Cadpad"]');
  assert.ok(trigger);
  assert.equal(document.querySelector('.workspace-notices .external-changes'),null);
  assert.equal(document.querySelector('.external-changes-panel'),null,'disk checks do not open the changes tab automatically');
  await click(trigger);
  let dialog=document.querySelector('.external-changes-panel');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Files changed');
  assert.equal(document.querySelector('dialog.external-changes-panel'),null);
  await click(trigger);
  assert.equal(canvasTabs().filter(tab=>tab.textContent==='Files changed').length,1,'reopening focuses the existing overview tab');
  await click(canvasTabs().find(tab=>tab.textContent!=='Files changed'));
  assert.equal(active(dialog),false,'the overview leaves the model usable');
  await click(canvasTabs().find(tab=>tab.textContent==='Files changed'));
  assert.equal(active(dialog),true);

  assert.match(dialog.textContent,/Files changed/);
  assert.equal(dialog.querySelector('.external-review-path').getAttribute('aria-label'),path);
  assert.equal(dialog.querySelector('.external-review-stat.external-status-conflict strong').textContent,'1');
  assert.equal(dialog.querySelector('.external-review-badge').textContent,'Needs review');
  await click([...dialog.querySelectorAll('.external-review-stat')].find(node=>node.textContent.includes('Added')));
  assert.equal(dialog.querySelectorAll('[aria-label="Changed files"] li').length,1);
  assert.equal(dialog.querySelector('.external-review-path').getAttribute('aria-label'),'parts/new.py');
  assert.ok(button('Apply choices and rebuild').disabled,'filtering does not bypass hidden conflicts');
  await setValue(dialog.querySelector('[aria-label="Filter changed files"]'),'NO-MATCH');
  assert.match(dialog.textContent,/No files match your filters/);
  await click(button('Clear filters'));
  await setValue(dialog.querySelector('[aria-label="Filter changed files"]'),'PARTS/');
  assert.equal(dialog.querySelectorAll('[aria-label="Changed files"] li').length,2);
  await click(button('Clear filters'));

  assert.ok(button('Apply choices and rebuild').disabled);
  await flush(450);
  assert.equal(harness.calls.some(([name])=>name==='reload_project'),false,'conflicts require explicit choices');
  await setValue(dialog.querySelector('select'),'use_external','change');
  assert.equal(button('Apply choices and rebuild').disabled,false);
  await click(document.querySelector('[aria-label="Close file change review"]'));
  assert.equal(document.querySelector('.external-changes-panel'),null);
  assert.equal(harness.calls.some(([name])=>name==='reload_project'),false);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  dialog=document.querySelector('.external-changes-panel');
  assert.equal(dialog.querySelector('select').value,'use_external','closing the tab preserves reviewed choices');
  await click(button('Apply choices and rebuild'));
  const reload=harness.calls.findLast(([name])=>name==='reload_project');
  assert.equal(reload[1].fingerprint,'disk-change-1');
  assert.deepEqual(reload[1].resolutions,{[path]:'use_external'});
  assert.ok(document.querySelector('.external-changes-panel'),'applying choices keeps the overview in its workspace tab');
});

test('the status bar opens a process panel that stops builds and restarts idle workers',async()=>{
  const original=harness.invoke.bind(harness);const sent=[];
  let processes=[
    {workspace:'ws-a',job:'job-9',name:'rotor.cadpad',activity:'building',detail:'Crank → teeth',elapsed_ms:83000,memory_bytes:640*1024*1024},
    {workspace:'ws-b',worker:'worker-1',name:'plate.cadpad',activity:'idle',elapsed_ms:500000,memory_bytes:120*1024*1024},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='processes')return structuredClone({processes,memory_limit_bytes:4*1024**3});
    if(command==='stop'){sent.push([command,args]);return {};}
    if(command==='restart_worker'){sent.push([command,args]);processes=processes.filter(item=>item.worker!==args.worker);return null;}
    return original(command,args);
  };
  await mountWorkbench();
  const trigger=()=>document.querySelector('.status-indicator-trigger'),panel=()=>document.querySelector('.process-popover');
  assert.equal(panel(),null);
  await click(trigger());await flush();
  assert.match(panel().textContent,/rotor\.cadpadBuilding · Crank → teeth1m 23s · 640 MB/);
  assert.match(panel().textContent,/plate\.cadpadIdle120 MB/);
  await click(panel().querySelector('[aria-label="Stop rotor.cadpad"]'));await flush();
  assert.deepEqual(sent.at(-1),['stop',{workspace:'ws-a',jobId:'job-9'}]);
  assert.equal(panel().querySelector('[aria-label="Stop rotor.cadpad"]').textContent,'Stopping…','a build stays marked until it is gone');
  await click(panel().querySelector('[aria-label="Restart plate.cadpad"]'));await flush();
  assert.deepEqual(sent.at(-1),['restart_worker',{worker:'worker-1'}]);
  assert.equal(panel().querySelector('[aria-label="Restart plate.cadpad"]'),null);
  await act(async()=>trigger().dispatchEvent(new window.KeyboardEvent('keydown',{key:'Escape',bubbles:true})));
  assert.equal(panel(),null);
});

test('STL export reports preparation, destination, saving, and the outcome',async()=>{
  const original=harness.invoke.bind(harness);
  let pending;
  harness.invoke=(command,args)=>{
    if(command!=='export')return original(command,args);
    return new Promise((resolve,reject)=>{pending={args,resolve,reject};});
  };
  await mountWorkbench();
  const toast=()=>document.querySelector('.app-toast')?.textContent;
  const status=()=>document.querySelector('.app-status-bar .status-indicator')?.textContent;
  const exportStl=()=>act(async()=>harness.menu.onmessage('export-stl'));

  assert.equal(document.querySelector('.app-header .status-indicator'),null);
  assert.equal(status(),'Ready');
  await exportStl();
  assert.equal(toast(),'Preparing STL export…');
  assert.equal(status(),'Preparing STL export…');
  const first=pending;
  assert.equal(first.args.format,'STL');
  assert.equal(first.args.revision,harness.project.revision);
  await exportStl();
  assert.equal(pending,first,'a second click cannot start another export while this one is pending');
  await act(async()=>first.args.channel.onmessage('choose-destination'));
  assert.equal(toast(),'Choose where to save the STL file.');
  assert.equal(status(),'Choose where to save the STL file.');
  await act(async()=>first.args.channel.onmessage('saving'));
  assert.equal(toast(),'Saving STL file…');
  assert.equal(status(),'Saving STL file…');
  await act(async()=>first.resolve({name:'rail.stl'}));
  assert.equal(toast(),'Exported rail.stl.');
  assert.equal(status(),'Ready');

  await exportStl();
  await act(async()=>pending.resolve({cancelled:true}));
  assert.equal(toast(),'STL export canceled.');

  await exportStl();
  await act(async()=>pending.reject({code:'INVALID_GEOMETRY',message:'STL is empty'}));
  assert.equal(toast(),undefined);
  assert.match(document.querySelector('.app-alert-toast').textContent,/STL export failed\. STL is empty/);

  await exportStl();
  assert.equal(document.querySelector('.app-alert-toast'),null);
  await act(async()=>pending.resolve({name:'rail.stl'}));
  assert.equal(toast(),'Exported rail.stl.');
});

test('action alerts stay unobtrusive until reviewed and can be minimized or dismissed',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='export')throw new Error('Destination contains external edits');
    return original(command,args);
  };
  await mountWorkbench();
  const composer=document.getElementById('model-prompt');await act(async()=>composer.focus());
  await act(async()=>harness.menu.onmessage('export-step'));await flush(20);
  assert.ok(document.querySelector('.app-alert-toast'));
  assert.equal(document.activeElement,composer,'background alerts do not steal focus');
  assert.equal(document.querySelector('.app-alert-dialog').open,false,'alerts do not automatically open a modal');
  assert.equal(document.querySelector('.error-banner'),null);
  await click(document.querySelector('[aria-label="Review alert"]'));
  let dialog=document.querySelector('.app-alert-dialog');
  assert.ok(dialog.open);
  assert.match(dialog.textContent,/Destination contains external edits/);
  await click(dialog.querySelector('[aria-label="Minimize alert"]'));
  assert.equal(dialog.open,false);
  assert.ok(document.querySelector('.app-alert-toast'));
  await click(document.querySelector('[aria-label="Review alert"]'));
  dialog=document.querySelector('.app-alert-dialog');
  await act(async()=>dialog.dispatchEvent(new dom.window.Event('cancel',{cancelable:true})));
  assert.equal(dialog.open,false,'Escape minimizes the review');
  await click(document.querySelector('[aria-label="Dismiss notification"]'));
  assert.equal(document.querySelector('.app-alert-toast'),null);
  assert.equal(document.querySelector('.app-alert-dialog'),null);
});

test('canvas picking and dimension tools are shown only for a loaded model',async()=>{
  assert.ok(document.querySelector('[aria-label="Model tools"]'));
  assert.ok(document.querySelector('[aria-label="Selection kind"]'));
  harness.project.model.parts=[];
  harness.project.parameters={};
  await act(async()=>harness.menu.onmessage('save'));await flush(20);
  assert.equal(document.querySelector('[aria-label="Model tools"]'),null);
  assert.equal(document.querySelector('[aria-label="Selection kind"]'),null);
  assert.equal(document.querySelector('[aria-label="Camera views"]'),null);
  assert.equal(document.querySelector('[aria-label="3D modeling canvas"]').classList.contains('has-model'),false);
});

test('activity rail and assistant stay mounted when switching model canvas tabs',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','axle'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index'){harness.calls.push([command,args]);return {files};}
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:args.builder,instance_id:args.builder,name:args.builder}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    if(command==='agent_conversation')return {messages:[],turn:null,active_chat_id:null,chats:[]};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await doubleClick([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  const explorer=document.getElementById('panel-model');
  const models=document.querySelector('[aria-label="Indexed models"]');
  const modelRow=[...models.querySelectorAll('.library-part-link')].find(row=>row.querySelector('.library-model-name')?.textContent==='Wheel');
  const sections=()=>[...explorer.querySelectorAll('.sidebar-content-sections>.sidebar-section')];
  const filesSection=sections().find(section=>section.querySelector('.sidebar-section-heading button').textContent==='Parts');
  const filesToggle=filesSection.querySelector('.sidebar-section-heading button');
  if(filesToggle.getAttribute('aria-expanded')!=='true')await click(filesToggle);
  const resizer=explorer.querySelector('[aria-label="Resize Models and Parts"]');
  await act(async()=>resizer.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true})));
  const weight=sections()[0].style.getPropertyValue('--section-weight');
  models.closest('.explorer-section-host').scrollTop=29;
  const indexRequests=harness.calls.filter(([command])=>command==='project_source_index').length;
  await choose('Wheel');await choose('Pin');
  assert.equal(document.getElementById('panel-model'),explorer);
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models,'project catalog stays mounted when new model tabs open');
  assert.equal([...models.querySelectorAll('.library-part-link')].find(row=>row.querySelector('.library-model-name')?.textContent==='Wheel'),modelRow,'catalog rows are reused');
  assert.equal(filesSection.querySelector(':scope > div[id]').hidden,false,'Files expansion is global');
  assert.equal(sections()[0].style.getPropertyValue('--section-weight'),weight,'section sizes are global');
  assert.equal(models.closest('.explorer-section-host').scrollTop,29,'project scroll position survives model opening');
  assert.equal(harness.calls.filter(([command])=>command==='project_source_index').length,indexRequests,'model tabs reuse the project index without reloading it');
  const rail=document.querySelector('.activity-rail');
  const prompt=document.getElementById('model-prompt');
  assert.ok(rail);assert.ok(prompt);
  await setValue(prompt,'Shared draft across model tabs');
  await click(sections()[0].querySelector('.sidebar-section-heading button'));
  await click(canvasTabs().find(tab=>tab.textContent==='Wheel'));await flush(25);
  assert.equal(sections()[0].querySelector(':scope > div[id]').hidden,false,'focusing a model reveals the Models section');
  assert.equal(document.querySelector('.activity-rail'),rail,'activity rail node is reused');
  assert.equal(document.getElementById('model-prompt'),prompt,'assistant composer node is reused');
  assert.equal(document.getElementById('model-prompt').textContent,'Shared draft across model tabs');
  assert.match(document.querySelector('#panel-model .explorer-parts')?.textContent||'',/wheel/i);
  await click(canvasTabs().find(tab=>tab.textContent==='Pin'));await flush(25);
  assert.equal(document.getElementById('model-prompt'),prompt);
  assert.equal(document.getElementById('model-prompt').textContent,'Shared draft across model tabs');
  assert.match(document.querySelector('#panel-model .explorer-parts')?.textContent||'',/pin/i);
  await click(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));
  await act(async()=>harness.menu.onmessage('close-tab'));await flush(25);
  assert.ok(!canvasTabs().some(tab=>tab.textContent==='Rail assembly'));
  assert.equal(document.getElementById('panel-model'),explorer,'closing the project canvas does not replace its global panes');
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models);
  assert.equal(document.getElementById('model-prompt'),prompt,'closing the root canvas retains the project composer');
  await click(canvasTabs().find(tab=>tab.textContent==='Wheel'));await flush(25);
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models);
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"] .library-model-name')?.textContent,'Wheel');
  await choose('Axle');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Axle','global Explorer can open another model after the root canvas closes');
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models);
});

test('the project requirement editor picks from the focused model tab',async()=>{
  const original=harness.invoke.bind(harness);
  const model=fixture();
  model.workspace_id='view-axle';model.revision='axle-r';model.model_parent='workspace-1';
  model.model_entry={entry:'cad/axle.py',builder:'axle'};
  model.motion={...model.motion,workspace_id:model.workspace_id,revision:model.revision};
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/axle.py',builders:[{id:'axle',label:'axle()',kind:'geometry_candidate',available:true,line:1}]}]};
    if(command==='open_project_model')return {project:structuredClone(model)};
    if(command==='project'&&args.workspace===model.workspace_id)return structuredClone(model);
    return original(command,args);
  };
  await mountWorkbench();
  await expandModelFolders('cad');
  await click(document.querySelector('#panel-model .library-part-link'));await flush(25);
  const axle=harness.viewports.find(viewport=>viewport.presented?.workspace===model.workspace_id);
  assert.ok(axle);
  await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="New requirement"]'));
  await setValue(document.getElementById('test-intent'),'Face 1 must stay level.');
  await click(document.querySelector('.rq-pick-faces'));
  const face={revision:'axle-r',instance_id:'rail',entity_id:'face:1'};
  await act(async()=>axle.pickFace(face));
  // Hovering the face chip previews the part it lies on, like model and part chips.
  const chip=document.querySelector('#test-intent .req-face-chip');
  assert.equal(chip.dataset.entry,'cad/axle.py');
  await act(async()=>chip.firstChild.dispatchEvent(new dom.window.MouseEvent('mouseover',{bubbles:true})));
  assert.ok(document.querySelector('.req-chip-preview'),'hovering a face chip opens the thumbnail preview');
  assert.equal(document.querySelector('.req-chip-preview-path')?.textContent,'cad/axle.py');
  await act(async()=>document.getElementById('test-intent').dispatchEvent(new dom.window.MouseEvent('mouseout',{bubbles:true})));
  await click(button('Prepare requirement'));
  const request=harness.calls.findLast(([name])=>name==='agent_start')[1];
  assert.equal(request.modelWorkspace,'view-axle');
  assert.deepEqual(request.references,[{...face,workspace_id:'view-axle'}]);
});

test('focused canvas selections attach to the shared Assistant and send the model context',async()=>{
  const original=harness.invoke.bind(harness),views=new Map(),sentMessages=[];
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','axle'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='agent_start'){
      sentMessages.push({
        role:'user',text:args.prompt,image:args.image,images:args.images,
        references:(args.references||[]).map((ref,i)=>({letter:String.fromCharCode(65+i),instance_id:ref.instance_id,entity_id:ref.entity_id,part:ref.instance_id,label:'top',workspace_id:ref.workspace_id})),
      });
      return original(command,args);
    }
    if(command==='agent_conversation'&&sentMessages.length){
      return {active_chat_id:'chat-1',chats:[{id:'chat-1',title:'Multi-model',message_count:sentMessages.length}],messages:sentMessages,turn:null};
    }
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.model_parent='workspace-1';
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:args.builder,instance_id:args.builder,name:args.builder,features:{top:['face:2']},source:{file:'cad/widgets.py',line:3}}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  const chips=()=>[...document.querySelectorAll('.composer-references .reference-chip')];
  await choose('Wheel');const wheel=harness.viewports.at(-1);
  const face={revision:'wheel-r',instance_id:'wheel',entity_id:'face:2'};
  const object={revision:'wheel-r',instance_id:'wheel',entity_id:'part:0'};
  await act(async()=>wheel.onSelect(face));
  assert.match(chips()[0]?.textContent||'',/^Awheeltop.*cad\/widgets.py/,'a single canvas pick gets label A on the canvas and in the global composer');
  assert.deepEqual(wheel.referenceLabels,['A'],'single selection still shows badge label A on the model canvas');
  await act(async()=>wheel.onSelect(object,'additive'));
  assert.equal(chips().length,2,'multiple selections propagate in order');
  assert.match(chips()[0].textContent,/^A/);assert.match(chips()[1].textContent,/^B/);
  assert.deepEqual(wheel.referenceLabels,['A','B']);
  await click(document.querySelector('[aria-label="Leave wheel top out of the message"]'));
  assert.ok(chips()[0].classList.contains('is-omitted'));
  await choose('Pin');const pin=harness.viewports.at(-1);
  assert.equal(chips().length,2,'selections from Wheel stay available in the shared Assistant context');
  assert.ok(chips()[0].classList.contains('is-omitted'),'omissions stay with their canvas');
  const pinFace={revision:'pin-r',instance_id:'pin',entity_id:'face:2'};
  await act(async()=>pin.onSelect(pinFace));
  assert.equal(chips().length,3,'faces from multiple models combine in the same assistant context');
  assert.deepEqual(wheel.referenceLabels,['','A']);
  assert.deepEqual(pin.referenceLabels,['B'],'second model canvas receives sequential global badge label B');
  await click(document.querySelector('[aria-label="Include wheel top"]'));
  assert.match(chips()[0].textContent,/^A/);assert.match(chips()[1].textContent,/^B/);assert.match(chips()[2].textContent,/^C/);
  assert.deepEqual(wheel.referenceLabels,['A','B']);
  assert.deepEqual(pin.referenceLabels,['C'],'re-including a face on the first model updates the second canvas badge to C');
  wheel.capture=()=>({image:'iVBORw0KGgoAAA=='});
  pin.capture=()=>({image:'iVBORw0KGgoBBB=='});
  await submitPrompt('Make A flush with C');await flush();
  const start=harness.calls.filter(([command])=>command==='agent_start').at(-1)[1];
  assert.equal(start.workspace,'workspace-1','conversation stays global to the project');
  assert.equal(start.modelWorkspace,'view-pin','the focused model is the modeling target');
  assert.deepEqual(start.references,[
    {...face,workspace_id:'view-wheel'},
    {...object,workspace_id:'view-wheel'},
    {...pinFace,workspace_id:'view-pin'},
  ]);
  assert.equal(start.image,'iVBORw0KGgoAAA==','primary image comes from the first referenced canvas');
  assert.deepEqual(start.images,['iVBORw0KGgoAAA==','iVBORw0KGgoBBB=='],'captures from every referenced canvas are attached');
  assert.equal(document.querySelectorAll('.chat-message.user .message-references .image-chip').length,2,'chat bubble renders preview images for every referenced model');
  assert.equal(chips().length,0,'sending clears references across all contributing canvases');
  assert.equal(wheel.selection,null);
  assert.equal(pin.selection,null);
  // Next selection in the same conversation continues lettering at D instead of restarting at A.
  await act(async()=>pin.onSelect(pinFace));
  assert.deepEqual(pin.referenceLabels,['D'],'canvas badge continues lettering past earlier messages in the chat');
  assert.match(chips()[0]?.textContent||'',/^D/,'composer chip continues lettering at D');
});

test('project canvas tab uses the published model name when a single root object is open',async()=>{
  const project=fixture();
  project.name='stringer';project.dirty=true;project.unsaved_changes=false;
  project.model.parts=[{...project.model.parts[0],id:'model',instance_id:'model',name:'model',source:{file:'cadpad_view_0.py'}}];
  harness.project=project;
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='initialize'||command==='project')return structuredClone(project);
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Model'],'tab follows the open model, not the project folder name');
  assert.match(document.querySelector('.document-name').textContent,/stringer/);
  assert.equal(canvasTabs()[0].querySelector('.tab-dirty'),null,'the original workspace also ignores view-only revision changes');
  assert.equal(document.querySelector('.document-edited'),null);
});

test('boot keeps a generated project adapter out of the canvas and Explorer selection',async()=>{
  const project=fixture();
  project.name='stringer';project.unsaved_changes=false;project.external_tracking=true;
  project.model_entry={entry:'alpha/output/modular_tower/superseded_metal_m5/modular_tower_reference.py',builder:'chassis'};
  project.model.parts=[{...project.model.parts[0],id:'model',instance_id:'model',name:'model',source:{file:'cadpad_view_0.py'}}];
  harness.project=project;
  const files=[{path:project.model_entry.entry,description:'Tower',diagnostic:null,builders:[{id:'chassis',label:'chassis()',kind:'geometry_candidate',available:true,reason:'',line:1}]}];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='initialize'||command==='project')return structuredClone(project);
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    if(command==='project_source_index')return {files};
    return original(command,args);
  };
  localStorage.setItem('cadpad.dock-layout.v2',JSON.stringify({projectWorkspace:project.workspace_id,documents:[{id:'doc-root',workspace:project.workspace_id,name:'Chassis',dirty:false}],canvas:{kind:'group',id:'g',tabs:['doc-root'],active:'doc-root'},left:{kind:'group',id:'l',tabs:['model'],active:'model'},right:{kind:'group',id:'r',tabs:['assistant'],active:'assistant'},focus:'doc-root',leftWidth:320,rightWidth:320,expanded:['model','assistant'],locations:{},sectionWeights:{}}));
  await mountWorkbench();await flush(30);
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"]'),null);
  const empty=document.querySelector('[aria-label="Project canvas"]');
  assert.match(empty.textContent,/No model open/);
  assert.equal(empty.querySelector('button'),null);
  assert.equal(document.querySelector('[aria-label="canvas tabs"]'),null);
  assert.equal(harness.viewer.some(call=>call[0]==='load'&&call[1].parts?.some(part=>part.name==='model')),false);
});

test('boot ignores an old failed build of a generated placeholder entry',async()=>{
  const project=fixture();
  project.name='native';project.external_tracking=true;project.saved_revision=project.revision;project.model_entry=null;
  project.entry_point='cadpad_view_0.py';project.model.parts=[];project.files=['cadpad_view_0.py','model.cadpad'];
  project.activity=[{id:'old',draft_id:'old',actor:'local-user',state:'failed',diagnostics:{code:'WORKER_UNAVAILABLE',message:'Python models require the Python worker; this runtime is native-only'}}];
  harness.project=project;
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='initialize'||command==='project')return structuredClone(project);
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    return original(command,args);
  };
  localStorage.setItem('cadpad.dock-layout.v2',JSON.stringify({projectWorkspace:project.workspace_id,documents:[{id:'doc-root',workspace:project.workspace_id,name:'native',dirty:false}],canvas:{kind:'group',id:'g',tabs:['doc-root'],active:'doc-root'},left:{kind:'group',id:'l',tabs:['model'],active:'model'},right:{kind:'group',id:'r',tabs:['assistant'],active:'assistant'},focus:'doc-root',leftWidth:320,rightWidth:320,expanded:['model','assistant'],locations:{},sectionWeights:{}}));
  await mountWorkbench();await flush(30);
  assert.equal(canvasTabs().length,0);
  assert.match(document.querySelector('[aria-label="Project canvas"]').textContent,/No model open/);
  assert.doesNotMatch(document.body.textContent,/Build failed|could not build|Python worker/);
});

test('a folder with STL files opens without an import prompt',async()=>{
  const original=harness.invoke.bind(harness),folder=fixture();
  folder.workspace_id='stl-folder';folder.name='Prints';folder.saved_revision=folder.revision;folder.external_tracking=true;
  folder.motion={...folder.motion,workspace_id:folder.workspace_id};
  folder.model.parts=[];folder.files=['model.cadpad'];folder.import_candidates=['/prints/box.stl'];
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return {project:structuredClone(folder),job:null};
    if(command==='project'&&args.workspace===folder.workspace_id)return structuredClone(folder);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('open'));await flush();
  assert.equal(document.querySelector('[role="dialog"][aria-modal="true"]'),null);
  assert.match(document.querySelector('[aria-label="Project canvas"]').textContent,/No model open/);
});

test('opening a project with no model shows a canvas message without tabs or buttons',async()=>{
  const original=harness.invoke.bind(harness),empty=fixture();
  empty.workspace_id='empty-project';empty.name='Empty project';empty.saved_revision=empty.revision;empty.external_tracking=true;
  empty.motion={...empty.motion,workspace_id:empty.workspace_id};
  empty.model.parts=[];
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return {project:structuredClone(empty),job:null};
    if(command==='project'&&args.workspace===empty.workspace_id)return structuredClone(empty);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('open'));await flush();
  const canvas=document.querySelector('[aria-label="Project canvas"]');
  assert.match(canvas.textContent,/No model open/);
  assert.equal(canvas.querySelector('button'),null);
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('.document-name')?.textContent,'Empty project');
  assert.equal(document.querySelector('.dock-welcome'),null);
});

test('sidebar models open independent project tabs and clicking again focuses the existing tab',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  harness.project.external_tracking=true;
  const scanned=[];
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','stringer'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='check_external'){scanned.push(args.workspace);return {changed:true,fingerprint:'model-tab-change',changes:{'cad/widgets.py':'modified'},conflicts:['cad/widgets.py']};}
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.external_tracking=true;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      // Adapters publish a root object named "model"; the tab should keep the selected entry name.
      const partName=args.builder==='stringer'?'model':args.builder;
      project.model.parts=[{...project.model.parts[0],id:partName,instance_id:partName,name:partName}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await doubleClick([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  const rootView=harness.viewports.at(-1);
  await choose('Wheel');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel']);
  assert.match(document.querySelector('#panel-model .explorer-parts').textContent,/wheel/);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  const review=document.querySelector('.external-changes-panel');
  assert.ok(review,'the shared header opens file review while a model canvas owns focus');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Files changed');
  assert.equal(review.querySelector('.external-review-path').getAttribute('aria-label'),'cad/widgets.py');
  assert.equal(review.querySelector('.external-review-badge').textContent,'Needs review');
  assert.equal(document.querySelectorAll('.external-changes-panel').length,1);
  await click(document.querySelector('[aria-label="Close file change review"]'));
  assert.equal(document.querySelector('.external-changes-panel'),null);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  await setValue(document.querySelector('.external-changes-panel select'),'use_external','change');
  await click(button('Apply choices and rebuild'));
  assert.equal(harness.calls.findLast(([name])=>name==='reload_project')[1].workspace,'workspace-1','review reloads the project owning the header, not the focused child model');
  await click(document.querySelector('[aria-label="Close file change review"]'));
  const wheelView=harness.viewports.at(-1);
  await choose('Pin');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel','Pin']);
  assert.match(document.querySelector('#panel-model .explorer-parts').textContent,/pin/);
  scanned.length=0;
  await act(async()=>window.dispatchEvent(new window.Event('focus')));
  assert.ok(scanned.includes('workspace-1'),'the project keeps watching for external changes');
  assert.ok(scanned.includes('view-pin'),'the visible model keeps watching for external changes');
  assert.ok(!scanned.includes('view-wheel'),'a hidden model does not scan the project again');
  scanned.length=0;
  await choose('Wheel');
  assert.ok(scanned.includes('view-wheel'),'refocusing a model refreshes its external changes');
  await choose('Stringer');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel','Pin','Stringer'],'tab title keeps the selected model identity even when geometry is named model');
  assert.match(document.querySelector('#panel-model .explorer-parts').textContent,/model/);
  assert.equal(document.querySelector('#panel-model .explorer-parts').closest('details'),null);
  const loadsBeforeReturn=harness.viewer.filter(([name])=>name==='load').length;
  await choose('Wheel');
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loadsBeforeReturn,'returning to a loaded tab reuses its rendered scene');
  assert.equal(canvasTabs().length,4);
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,3,'reopening a model focuses its existing tab');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Wheel');
  assert.ok(harness.viewports.includes(rootView));assert.ok(harness.viewports.includes(wheelView));
  await flush(500);
  assert.equal(harness.calls.some(([name,args])=>name==='save_project'&&args.workspace.startsWith('view-')),false,'opening model tabs does not autosave their private entry adapters');
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.projectWorkspace,'workspace-1');
  assert.equal(saved.documents.filter(doc=>doc.modelEntry?.project==='workspace-1').length,3);
  await mountWorkbench();await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel','Pin','Stringer'],'model tabs restore within the project');
  await choose('Pin');
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,3);
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"] .library-model-name')?.textContent,'Pin','restored focus selects the Explorer entry');
  assert.ok(document.querySelector('[aria-label="Indexed models"] [aria-current="true"]')?.closest('details')?.open,'restored focus expands the model folder');
  const newProject=fixture();newProject.workspace_id='new-project';newProject.name='Other project';newProject.motion={...newProject.motion,workspace_id:'new-project'};
  const previous=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='open_project'?{project:newProject,job:null}:previous(command,args);
  await act(async()=>harness.menu.onmessage('open'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Other project'],'Cmd+O replaces the whole project including its model tabs');

});

test('boot resolves a focused model-view workspace back to the project and restores Explorer selection',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'alpha/hook_rack/mono_parts.py',description:'Hook rack',diagnostic:null,builders:[{id:'axle_carrier',label:'axle_carrier()',kind:'geometry_candidate',available:true,reason:'',line:1}]}];
  const root=fixture();root.name='stringer';root.model.parts=[{...root.model.parts[0],id:'model',instance_id:'model',name:'model'}];
  root.model_entry={entry:files[0].path,builder:'axle_carrier'};
  harness.project=root;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'stringer',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.name='stringer';project.model_source_dirty=false;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:'model',instance_id:'model',name:'model'}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='initialize'){
      const focused=[...views.values()].at(-1);
      return structuredClone(focused||root);
    }
    if(command==='project'){
      if(args.workspace==='workspace-1')return structuredClone(root);
      if(views.has(args.workspace))return structuredClone(views.get(args.workspace));
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('alpha','hook_rack');
  await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Axle carrier'));await flush(25);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Axle carrier']);
  await flush(500);
  await mountWorkbench();await flush(40);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Axle carrier'],'model tabs survive a relaunch that resumes from the focused view workspace');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Axle carrier');
  assert.equal(document.querySelector('.document-name')?.textContent,'stringer');
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"] .library-model-name')?.textContent,'Axle carrier');
  assert.ok(document.querySelector('[aria-label="Indexed models"] [aria-current="true"]')?.closest('details')?.open);
  await click(document.querySelector('[aria-label="Close Axle carrier tab"]'));
  assert.match(document.querySelector('[aria-label="Project canvas"]').textContent,/No model open/);
  assert.equal(document.querySelector('.dock-welcome'),null);
});

test('Cmd+Shift+O opens a quick model selector from the current project',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','axle'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:args.builder,instance_id:args.builder,name:args.builder}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'O',code:'KeyO',metaKey:true,shiftKey:true,bubbles:true})));await flush();
  const dialog=document.querySelector('[aria-label="Quick model selector"]');
  assert.ok(dialog);
  assert.deepEqual([...dialog.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Wheel','Pin','Axle']);
  await act(async()=>[...dialog.querySelectorAll('.quick-model-row')].find(button=>button.textContent.includes('Pin')).click());await flush(25);
  assert.equal(document.querySelector('[aria-label="Quick model selector"]'),null);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Pin']);
  assert.deepEqual(harness.calls.filter(([name])=>name==='open_project_model').map(([,args])=>[args.entry,args.builder]),[['cad/widgets.py','pin']]);
  await click(document.querySelector('[aria-label="Close Pin tab"]'));await flush();
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'O',code:'KeyO',metaKey:true,shiftKey:true,bubbles:true})));await flush();
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Pin','Wheel','Axle']);
});

test('quick open shares the boot index across model tabs and selects a part inside the chosen model',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const file=(name,parts)=>({path:`cad/${name}.cadpad`,description:'Native CAD model',diagnostic:null,recommended:'$native',
    builders:[{id:'$native',label:name,kind:'model_file',available:true,reason:'',line:1}],
    native:{name,available:true,outputs:[{id:'main',name}],part_list:parts.map(part=>({id:part,name:part})),occurrences:parts.map(part=>({id:'occ-'+part,name:part+' 1',part}))}});
  const files=[file('drone',['bolt','bracket']),file('frame',['rail','plate'])];
  let indexed=0;
  harness.invoke=async(command,args)=>{
    if(command==='native_document')return {workspace_id:args.workspace,revision:args.revision,document:{name:'Model',parts:[],occurrences:[]},parameters:{},parts_list:[],pending_approvals:[]};
    if(command==='project_source_index'){if(!args.fingerprint)indexed+=1;return args.fingerprint?{unchanged:true,fingerprint:args.fingerprint}:{files,fingerprint:'f1'};}
    if(command==='open_project_model'){
      const name=args.entry.split('/').pop().replace('.cadpad','');
      const project=fixture();project.workspace_id='view-'+name;project.model_entry={entry:args.entry,builder:args.builder};project.revision=name+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      const parts=files.find(item=>item.path===args.entry).native.occurrences;
      project.model.parts=parts.map(part=>({...project.model.parts[0],id:part.id,instance_id:part.name,name:part.name}));
      project.activity=[{id:'build-'+name,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  const selected=[];
  const onSelected=event=>{if(event.detail.entity)selected.push([event.detail.workspace,event.detail.entity.instance_id]);};
  window.addEventListener('cadpad-canvas-selection-changed',onSelected);
  const pick=async(query,label)=>{
    await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'O',code:'KeyO',metaKey:true,shiftKey:true,bubbles:true})));await flush();
    assert.equal(document.querySelectorAll('[aria-label="Quick model selector"]').length,1);
    const input=document.querySelector('[aria-label="Search native project"]');
    await act(async()=>{Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(input,query);input.dispatchEvent(new dom.window.Event('input',{bubbles:true}));});
    await click([...document.querySelectorAll('.quick-model-row')].find(row=>row.querySelector('strong').textContent===label&&row.querySelector('.quick-model-kind').textContent==='part'));await flush(40);
  };
  try{
    await mountWorkbench();await flush(20);
    assert.equal(indexed,1,'the project is indexed at boot');
    await pick('bracket','bracket');
    assert.deepEqual(selected.at(-1),['view-drone','bracket 1'],'a newly opened model lands on the part');
    await pick('plate','plate');
    assert.deepEqual(selected.at(-1),['view-frame','plate 1'],'quick open works from a focused model tab');
    await pick('bolt','bolt');
    assert.deepEqual(selected.at(-1),['view-drone','bolt 1'],'an already open model lands on the part');
    assert.equal(indexed,1,'model tabs reuse the boot index');
  }finally{window.removeEventListener('cadpad-canvas-selection-changed',onSelected);}
});

test('requirement picking explains that the canvas model is still loading',async()=>{
  const original=harness.invoke.bind(harness);
  let accept;
  const project=fixture();
  project.workspace_id='view-stringer';project.model_parent='workspace-1';
  project.model_entry={entry:'cad/models.py',builder:'stringer'};project.model.parts=[];
  project.activity=[{id:'build-stringer',state:'queued',diagnostics:{}}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/models.py',description:'Models',diagnostic:null,builders:[{id:'stringer',label:'stringer()',kind:'geometry_candidate',available:true,reason:'',line:1}]}]};
    if(command==='open_project_model')return new Promise(resolve=>{accept=resolve;});
    if(command==='project'&&args.workspace===project.workspace_id)return structuredClone(project);
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Stringer'));
  await flush(20);
  await chooseMotionTask('Requirements');
  await click(document.querySelector('button[aria-label="New requirement"]'));
  const pick=document.querySelector('.rq-pick-faces');
  const hint=document.getElementById('rq-pick-blocked');
  assert.equal(pick.disabled,true);
  assert.match(hint?.textContent??'',/still loading/);
  assert.match(pick.getAttribute('title')??'',/still loading/);
  assert.equal(hint?.getAttribute('role'),'status');
  let finishDisplay;
  harness.load=(model,revision,artifact,workspace)=>workspace===project.workspace_id&&model.parts.length?new Promise(resolve=>{finishDisplay=resolve;}):undefined;
  project.model.parts=[{...fixture().model.parts[0],name:'model'}];project.activity[0].state='succeeded';
  project.display_generation='built-stringer';
  await act(async()=>accept({project:structuredClone(project),job:project.activity[0]}));await flush(20);
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'job_finished',job:project.activity[0]}));await flush(25);
  assert.equal(typeof finishDisplay,'function');
  await act(async()=>finishDisplay());await flush(20);
  harness.load=undefined;
  assert.equal(document.querySelector('.rq-pick-faces').disabled,false,'picking returns once the model is visible');
  assert.equal(document.getElementById('rq-pick-blocked'),null);
});

test('opening an Explorer model shows progress until its geometry finishes building',async()=>{
  const original=harness.invoke.bind(harness);
  let accept,allocations=0;
  const project=fixture();project.workspace_id='view-stringer';project.model_parent='workspace-1';project.model_entry={entry:'cad/models.py',builder:'stringer'};project.model.parts=[];
  project.dirty=true;project.model_source_dirty=false;
  project.activity=[{id:'build-stringer',state:'queued',diagnostics:{}}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/models.py',description:'Models',diagnostic:null,builders:[{id:'stringer',label:'stringer()',kind:'geometry_candidate',available:true,reason:'',line:1}]}]};
    if(command==='open_project_model'){allocations++;return new Promise(resolve=>{accept=resolve;});}
    if(command==='project'&&args.workspace===project.workspace_id)return structuredClone(project);
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const row=[...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Stringer');
  await click(row);
  assert.equal(row.disabled,false,'the Explorer row stays clickable while the model opens');
  assert.equal(row.getAttribute('aria-busy'),'true');
  assert.ok(document.querySelector('[aria-label="Opening Stringer"]'));
  const opening=document.querySelector('.model-opening');
  assert.ok(opening?.querySelector('.model-opening-spinner'),'the canvas shows loading as soon as the model is clicked');
  await click(row);
  assert.equal(allocations,1,'clicking the same model again while it is opening does not start another build');
  await act(async()=>accept({project:structuredClone(project),job:project.activity[0]}));await flush(20);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Stringer');
  assert.equal(document.querySelector('.model-opening'),opening,'the same indicator stays mounted while geometry builds');
  assert.equal(document.querySelectorAll('.model-opening').length,1);
  let finishDisplay;
  harness.load=(model,revision,artifact,workspace)=>workspace===project.workspace_id&&model.parts.length?
    new Promise(resolve=>{finishDisplay=resolve;}):undefined;
  project.model.parts=[{...fixture().model.parts[0],name:'model'}];project.activity[0].state='succeeded';
  project.display_generation='built-stringer';
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'job_finished',job:project.activity[0]}));await flush(25);
  assert.equal(document.querySelector('.model-opening'),opening,'the same indicator stays mounted during viewer load');
  assert.ok(!document.querySelector('.view-recovery'),'the viewer does not add another loading screen');
  assert.ok(document.querySelector('[aria-label="Opening Stringer"]'));
  assert.equal(typeof finishDisplay,'function');
  await act(async()=>finishDisplay());await flush();
  harness.load=undefined;
  assert.equal(document.querySelector('.model-opening'),null);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Stringer','the generic geometry name cannot replace the model entry title');
  assert.equal(document.querySelector('[aria-label="Opening Stringer"]'),null);
  const selectedTab=()=>canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true');
  assert.equal(selectedTab().querySelector('.tab-dirty'),null,'opening and building a private adapter is not an unsaved user edit');
  project.model_source_dirty=true;
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'refresh'}));await flush(20);
  assert.ok(selectedTab().querySelector('[aria-label="Unsaved changes"]'),'real project edits still show the dot');
  project.model_source_dirty=false;
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'refresh'}));await flush(20);
  assert.equal(selectedTab().querySelector('.tab-dirty'),null,'saving user changes clears the dot even if adapter revisions remain dirty');

  const disposed=harness.viewer.filter(([name])=>name==='dispose').length;
  await act(async()=>harness.menu.onmessage('close-tab'));await flush(20);
  assert.ok(!canvasTabs().some(tab=>tab.textContent==='Stringer'));
  assert.equal(harness.viewer.filter(([name])=>name==='dispose').length,disposed+1,'closing the model releases its viewport');
  for(let cycle=0;cycle<12;cycle++){
    await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Stringer'));await flush(15);
    assert.equal(selectedTab().textContent,'Stringer');
    await act(async()=>harness.menu.onmessage('close-tab'));await flush(15);
  }
  assert.equal(allocations,1,'reopening the same model must reuse its native workspace rather than accumulate histories and native registries');
  assert.equal(harness.streams.size,4,'repeated model open/close cycles retain only the root session streams and shared view bridge');
  assert.deepEqual(harness.calls.filter(([command])=>command==='retain_workspace_memory').at(-1)[1].workspaces,['workspace-1'],'hidden and closed model workers are removed from the warm cache policy');

});

test('project STL opens in one selectable viewer and attaches a surface to the Assistant',async(t)=>{
  const log=t.mock.method(console,'info',()=>{});
  Object.defineProperty(document,'hidden',{value:false,configurable:true});
  const original=harness.invoke.bind(harness);
  let accept,preview;
  harness.load=async(model,revision,artifact,workspace,onStage)=>{
    if(workspace==='view-bracket'&&model.parts.length){onStage('buffers');onStage('draw');}
  };
  const project=fixture();
  project.workspace_id='view-bracket';
  project.revision='bracket-r';
  project.model_parent='workspace-1';
  project.model.parts=[];
  project.activity=[{id:'build-bracket',state:'queued',diagnostics:{}}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='open_project_model'){preview=args.preview;return new Promise(resolve=>{accept=resolve;});}
    if(command==='project'&&args.workspace===project.workspace_id)return structuredClone(project);
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const before=harness.constructions;
  await click(document.querySelector('#panel-model .library-part-link'));await flush();
  assert.equal(harness.constructions,before,'the interactive viewer waits for the native open request');
  await act(async()=>{preview.onmessage(new ArrayBuffer(36));preview.onmessage(new ArrayBuffer(72));});
  assert.deepEqual(harness.previewChunks,[36,72]);
  assert.equal(performance.getEntriesByName('cadpad.stl.open-to-preview').length,1);
  await act(async()=>accept({project:structuredClone(project),job:project.activity[0]}));await flush(20);
  assert.equal(log.mock.callCount(),0,'the empty scene does not count as a model frame');
  project.model.parts=fixture().model.parts.map(part=>({...part,accuracy:'mesh'}));
  project.display_generation='bracket-display';
  project.activity[0].state='succeeded';
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'job_finished',job:project.activity[0]}));await flush(25);
  const loads=harness.viewer.filter(([name,model,, ,workspace])=>name==='load'&&model.parts.length&&workspace===project.workspace_id);
  assert.equal(loads.length,1,'the first visible STL scene already supports selection');
  assert.equal(performance.getEntriesByName('cadpad.stl.open-to-buffers').length,1);
  await flush(50);
  assert.equal(performance.getEntriesByName('cadpad.stl.open-to-frame').length,1);
  assert.equal(log.mock.callCount(),1);
  const [tag,json]=log.mock.calls[0].arguments;
  assert.equal(tag,'[cadpad:model-open]');
  const sample=JSON.parse(json);
  assert.equal(sample.entry,'cad/bracket.stl');
  assert.equal(sample.reusedWorkspace,false);
  assert.ok(sample.elapsedMs.preview<=sample.elapsedMs.backend);
  assert.ok(harness.previewDisposed);
  assert.equal(document.querySelector('[data-model-open-time]').textContent,
    `Opened in ${sample.elapsedMs.frame.toLocaleString()} ms`);
  assert.ok(sample.elapsedMs.frame>=sample.elapsedMs.draw&&sample.elapsedMs.draw>=sample.elapsedMs.backend);
  const viewport=harness.viewports.find(view=>view.hasScene(project.workspace_id,project.revision));
  assert.ok(viewport);
  const face={revision:project.revision,instance_id:project.model.parts[0].instance_id,entity_id:'face:0'};
  viewport.capture=()=>({image:'iVBORw0KGgo='});
  await act(async()=>viewport.onSelect(face));
  assert.ok(document.querySelector('.composer-references .reference-chip'));
  await submitPrompt('Use this surface as a reference');await flush();
  const start=harness.calls.filter(([command])=>command==='agent_start').at(-1)[1];
  assert.equal(start.modelWorkspace,project.workspace_id);
  assert.deepEqual(start.references,[face]);
});

test('reselecting or reopening a project STL checks the disk-backed cache',async()=>{
  harness.project.external_tracking=true;
  const original=harness.invoke.bind(harness);
  const opens=[];
  const view=(version)=>({
    ...fixture(),workspace_id:`bracket-${version}`,revision:`r-${version}`,model_parent:'workspace-1',
    activity:[{id:`job-${version}`,state:'succeeded',diagnostics:{}}],
  });
  let current=view(1);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='open_project_model'){
      opens.push(args.cachedView);
      return {project:structuredClone(current),job:current.activity[0]};
    }
    if(command==='project'&&args.workspace===current.workspace_id)return structuredClone(current);
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const select=async()=>{
    await click(document.querySelector('#panel-model .library-part-link'));
    await flush(30);
  };
  await select();
  const constructions=harness.constructions;
  await select();
  assert.equal(harness.constructions,constructions,'unchanged STL keeps its viewport');
  current=view(2);
  await select();
  assert.deepEqual(opens,[undefined,'bracket-1','bracket-1']);
  assert.equal(canvasTabs().filter(tab=>tab.textContent==='bracket.stl').length,1);
  assert.ok(harness.viewports.some(viewport=>viewport.hasScene('bracket-2','r-2')));

  await act(async()=>harness.menu.onmessage('close-tab'));await flush(20);
  assert.ok(!canvasTabs().some(tab=>tab.textContent==='bracket.stl'));
  current=view(3);
  await select();
  assert.equal(opens.at(-1),'bracket-2','a closed tab still revalidates its cached workspace');
  assert.ok(harness.viewports.some(viewport=>viewport.hasScene('bracket-3','r-3')));

});

test('selecting another Explorer model preserves loading tabs and the latest selection',async()=>{
  const original=harness.invoke.bind(harness);
  const resolvers=new Map();
  const files=[{path:'cad/models.py',description:'Models',diagnostic:null,builders:['stringer','pin'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  const view=(builder)=>({...(()=>{const project=fixture();project.workspace_id='view-'+builder;project.model_parent='workspace-1';project.model.parts=[];project.activity=[{id:'build-'+builder,state:'queued',diagnostics:{}}];return project;})()});
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='open_project_model'){
      const project=view(args.builder);
      return new Promise(resolve=>resolvers.set(args.builder,()=>resolve({project:structuredClone(project),job:project.activity[0]})));
    }
    if(command==='stop'||command==='forget_workspace'){harness.calls.push([command,args]);return;}
    if(command==='project'&&String(args?.workspace||'').startsWith('view-'))return structuredClone(view(String(args.workspace).slice(5)));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const row=name=>[...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('span')?.textContent===name);
  await doubleClick(row('Stringer'));
  assert.equal(row('Stringer').disabled,false);
  assert.equal(row('Stringer').getAttribute('aria-busy'),'true');
  assert.ok(document.querySelector('.model-opening .model-opening-spinner'));
  assert.ok(canvasTabs().some(tab=>tab.textContent==='Stringer'),'the tab opens before the native request resolves');
  await doubleClick(row('Pin'));
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin');
  assert.ok(document.querySelector('.model-opening .model-opening-spinner'),'the next model takes over the canvas loading state immediately');
  await act(async()=>resolvers.get('pin')());await flush(20);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin');
  await act(async()=>resolvers.get('stringer')());await flush(20);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Stringer','Pin']);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin','an earlier open resolving late does not steal focus');
  assert.ok(document.querySelector('.model-opening .model-opening-spinner'),'queued geometry keeps its loading state');
  await click(row('Stringer'));
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Stringer');
  assert.ok(canvasTabs().some(tab=>tab.textContent==='Pin'),'switching back keeps the other loading tab');
  await click(row('Pin'));
  assert.equal(canvasTabs().length,3,'reopening a loading model focuses its existing tab');
  assert.equal(harness.calls.some(([name])=>name==='stop'||name==='forget_workspace'),false,'both builds are allowed to finish');
});

test('browsing models in Explorer reuses one preview tab until the user works with it',async()=>{
  const original=harness.invoke.bind(harness),names=['stringer','pin','wheel','axle'],pending=new Map();
  let hold=false;
  const files=[{path:'cad/models.py',description:'Models',diagnostic:null,builders:names.map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  const view=id=>{const project=fixture();project.workspace_id='view-'+id;project.model_parent='workspace-1';project.activity=[{id:'build-'+id,state:'succeeded',diagnostics:{}}];return project;};
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [...await original(command,args),...names.map(id=>({workspace_id:'view-'+id,name:id,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      if(hold)await new Promise(resolve=>pending.set(args.builder,resolve));
      const project=view(args.builder);return {project,job:project.activity[0]};
    }
    if(command==='stop'||command==='forget_workspace'){harness.calls.push([command,args]);return;}
    if(command==='project'&&String(args?.workspace||'').startsWith('view-'))return view(args.workspace.slice(5));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const row=name=>[...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('span')?.textContent===name);
  const choose=async name=>{await click(row(name));await flush(25);};
  const titles=()=>canvasTabs().map(tab=>tab.textContent);
  const previews=()=>canvasTabs().filter(tab=>tab.closest('.dock-tab').classList.contains('preview')).map(tab=>tab.textContent);
  const body=()=>[...document.querySelectorAll('.dock-canvas .dock-mount')].find(mount=>!mount.hidden);
  await choose('Stringer');
  assert.deepEqual(titles(),['Rail assembly','Stringer']);assert.deepEqual(previews(),['Stringer']);
  await choose('Pin');
  assert.deepEqual(titles(),['Rail assembly','Pin'],'the next model replaces an untouched preview');
  assert.deepEqual(previews(),['Pin']);
  await act(async()=>body().dispatchEvent(new dom.window.Event('pointerdown',{bubbles:true})));
  assert.deepEqual(previews(),[],'using the canvas keeps the model open');
  await choose('Wheel');
  assert.deepEqual(titles(),['Rail assembly','Pin','Wheel']);assert.deepEqual(previews(),['Wheel']);
  await act(async()=>body().dispatchEvent(new dom.window.Event('wheel',{bubbles:true})));
  assert.deepEqual(previews(),[],'zooming keeps the model open');
  await choose('Axle');
  await act(async()=>canvasTabs().at(-1).dispatchEvent(new dom.window.MouseEvent('dblclick',{bubbles:true})));
  assert.deepEqual(previews(),[],'double-clicking the tab keeps it');
  await choose('Pin');
  assert.deepEqual(titles(),['Rail assembly','Pin','Wheel','Axle'],'an open model is focused, not opened as a preview');
  assert.deepEqual(previews(),[]);
  await doubleClick(row('Stringer'));await flush(25);
  assert.deepEqual(titles(),['Rail assembly','Pin','Wheel','Axle','Stringer']);
  assert.deepEqual(previews(),[],'double-clicking a model opens a normal tab');
  // A preview replaced while it is still loading is abandoned.
  for(const name of ['Pin','Wheel','Axle','Stringer'])await click(document.querySelector(`[aria-label="Close ${name} tab"]`));
  await act(async()=>window.dispatchEvent(new window.Event('focus')));
  harness.calls.length=0;hold=true;
  await click(row('Wheel'));await click(row('Axle'));
  assert.deepEqual(titles(),['Rail assembly','Axle']);
  for(const id of ['axle','wheel'])await act(async()=>pending.get(id)?.());
  await flush(25);
  assert.deepEqual(titles(),['Rail assembly','Axle'],'a late response does not bring the replaced preview back');
  assert.deepEqual(previews(),['Axle']);
  assert.equal(canvasTabs().at(-1).getAttribute('aria-selected'),'true');
  await flush(230);await mountWorkbench();
  assert.deepEqual(previews(),['Axle'],'a preview is still a preview after a restart');
});

test('filesystem notifications refresh Explorer meshes and external review through a shared watch',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.workspace_id='workspace-watch';
  harness.project.motion={...harness.project.motion,workspace_id:'workspace-watch'};
  harness.project.external_tracking=true;
  let changed=false,sourceReads=0,externalReads=0;
  const watches=[];
  harness.invoke=async(command,args)=>{
    if(command==='connect_project_files'){watches.push(args.channel);return;}
    if(command==='project_source_index'){
      sourceReads++;
      const fingerprint=changed?'new':'old';
      return args.fingerprint===fingerprint?{unchanged:true,fingerprint}:{fingerprint,files:[{path:changed?'new/added.py':'old.py',source:'# disk source\n',description:'',diagnostic:null,builders:[]}]};
    }
    if(command==='project_meshes')return {files:changed?['new.stl']:['old.stl']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    if(command==='check_external'){externalReads++;return {changed,fingerprint:changed?'new':'old',changes:changed?{'new/added.py':'added'}:{}};}
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  assert.equal(watches.length,1,'Explorer, mesh listings and external review share a workspace stream');
  const before=sourceReads,checks=externalReads;
  changed=true;
  await act(async()=>watches[0].onmessage({kind:'changed'}));await flush(20);
  assert.ok(sourceReads>before);assert.ok(externalReads>checks);
  assert.ok(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
});


test('a disk reload waits for an STL open and leaves the model tab focused',async()=>{
  const original=harness.invoke.bind(harness),root=harness.project,view=fixture();
  root.external_tracking=true;root.saved_revision=root.revision;root.model.parts=[];
  view.workspace_id='view-stl';view.model_parent=root.workspace_id;
  let accept,reloads=0;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='open_project_model')return new Promise(resolve=>{accept=resolve;});
    if(command==='project'&&args.workspace===view.workspace_id)return structuredClone(view);
    if(command==='check_external')return {revision:root.revision,changed:reloads===0,fingerprint:'disk',changes:{'model.py':'modified'}};
    if(command==='reload_project'){
      reloads++;
      root.revision='r2';root.saved_revision='r2';root.model.parts=fixture().model.parts;
      return {id:'reload',state:'succeeded',diagnostics:{}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await click(document.querySelector('#panel-model .library-part-link'));
  await flush(425);
  assert.equal(reloads,0);
  assert.equal(document.querySelector('#panel-model .library-part-link').disabled,false);
  await act(async()=>accept({project:view}));await flush(425);
  assert.equal(reloads,1);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'bracket.stl');
});

test('Explorer accepts a model click during a disk reload and opens against the new revision',async()=>{
  const original=harness.invoke.bind(harness),root=harness.project;
  root.external_tracking=true;
  let finishReload,openArgs;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='check_external')return {changed:root.revision==='r1',fingerprint:'disk',changes:{'model.py':'modified'}};
    if(command==='reload_project')return new Promise(resolve=>{finishReload=()=>{
      root.revision='r2';root.saved_revision='r2';
      resolve({id:'reload',state:'succeeded',diagnostics:{}});
    };});
    if(command==='open_project_model'){
      openArgs=args;
      return {project:{...fixture(),workspace_id:'view-bracket',model_parent:root.workspace_id}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(425);
  assert.ok(finishReload);
  const row=document.querySelector('#panel-model .library-part-link');
  assert.equal(row.disabled,false);
  await click(row);
  assert.equal(row.getAttribute('aria-busy'),'true');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'bracket.stl');
  assert.equal(openArgs,undefined);
  await act(async()=>finishReload());await flush(30);
  assert.equal(openArgs.revision,'r2');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'bracket.stl');
});

test('replacementModel opens one new mesh and the file beside a rename',()=>{
  const {replacementModel,modelFileKey}=docking;
  const file=(path)=>modelFileKey(path,'$file');
  const before=new Set([file('knob_before_round.stl')]);
  const rounded=file('knob.stl');
  assert.equal(replacementModel(before,new Set([...before,rounded]),file('knob_before_round.stl'),file('knob_before_round.stl'),false),rounded);
  assert.equal(replacementModel(before,new Set([...before,rounded]),file('knob_before_round.stl'),file('knob_before_round.stl'),true),null,'an edited open file stays on screen');
  const flat=file('knob_flat.stl');
  const round=file('knob_round.stl');
  assert.equal(replacementModel(new Set([file('knob.stl')]),new Set([flat,round]),flat,file('knob.stl'),false),round,'a followed rename yields the other new file');
  assert.equal(replacementModel(new Set([file('knob.stl')]),new Set([flat]),flat,file('knob.stl'),false),null,'a rename alone stays on the followed tab');
  assert.equal(replacementModel(before,new Set([...before,rounded,file('other.stl')]),file('knob_before_round.stl'),file('knob_before_round.stl'),false),null);
});

test('an open model tab follows a moved file without reopening it',async()=>{
  const original=harness.invoke.bind(harness);
  const watches=[];
  let moved=false,opened=0;
  const view=()=>{
    const project=fixture();
    project.workspace_id='view-bracket';
    project.model_parent='workspace-1';
    project.model_source_dirty=false;
    project.external_tracking=true;
    project.saved_revision=project.revision;
    project.model_entry={entry:moved?'parts/renamed.stl':'bracket.stl',builder:'$file'};
    return project;
  };
  harness.invoke=async(command,args)=>{
    if(command==='connect_project_files'){watches.push({workspace:args.workspace,channel:args.channel});return;}
    if(command==='project_source_index')return {files:[{path:'bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='open_project_model'){
      opened++;
      const project=view();
      return {project:structuredClone(project),job:{id:'build-stl',state:'succeeded',diagnostics:{}}};
    }
    if(command==='project'&&args.workspace==='view-bracket')return structuredClone(view());
    if(command==='check_external'&&args.workspace==='view-bracket'){
      const project=view();
      return {revision:project.revision,changed:false,fingerprint:'same',changes:{},model_entry:project.model_entry};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await click(document.querySelector('#panel-model .library-part-link'));
  await flush(40);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'bracket.stl');
  assert.equal(opened,1);
  const viewWatch=watches.find(watch=>watch.workspace==='view-bracket');
  assert.ok(viewWatch,'the open model watches its own folder');
  moved=true;
  await act(async()=>viewWatch.channel.onmessage({kind:'changed'}));
  await flush(40);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'renamed.stl');
  assert.equal(opened,1,'the moved file stays on the same tab');
  assert.equal(document.querySelector('.app-alert'),null);
  harness.invoke=original;
});

test('a mesh created while the assistant is working opens on the canvas',async()=>{
  const original=harness.invoke.bind(harness);
  const watches=[];
  const mesh=(path)=>({path,builders:[{id:'$file',label:path.split('/').pop(),kind:'model_file',available:true,line:1}]});
  let files=[mesh('knob_before_round.stl')];
  // A chat refresh during turn_started must keep the running turn. A null turn
  // clears the assistant and drops the folder watch before the new file appears.
  let live=null;
  const views=new Map();
  const opened=[];
  harness.invoke=async(command,args)=>{
    if(command==='connect_project_files'){watches.push({workspace:args.workspace,channel:args.channel});return;}
    if(command==='agent_conversation')return {messages:[],turn:live};
    if(command==='project_source_index')return {files:files.map(file=>({...file,builders:file.builders.map(builder=>({...builder}))})),fingerprint:files.map(file=>file.path).join()};
    if(command==='open_project_model'){
      opened.push(args.entry);
      const project=fixture();
      project.workspace_id=`view-${args.entry.replace(/[^\w]+/g,'-')}`;
      project.model_parent='workspace-1';
      project.external_tracking=true;
      project.saved_revision=project.revision;
      project.model_entry={entry:args.entry,builder:args.builder};
      project.model.parts=[];
      views.set(project.workspace_id,structuredClone(project));
      return {project:structuredClone(project),job:{id:'open-mesh',state:'succeeded',diagnostics:{}}};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    if(command==='check_external'){
      const project=views.get(args.workspace);
      return {revision:project?.revision??'r1',changed:false,fingerprint:'same',changes:{},model_entry:project?.model_entry??null};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  const agent=harness.agent;
  await click(document.querySelector('#panel-model .library-part-link'));
  await flush(40);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'knob_before_round.stl');
  const turn=agentTurn('round-thread','workspace-1');
  live=turn;
  await act(async()=>agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:turn.id,turn}));
  await flush(30);
  files=[...files,mesh('knob.stl')];
  const watch=watches.find(item=>item.workspace==='workspace-1');
  assert.ok(watch,'the project folder is watched during the turn');
  await act(async()=>watch.channel.onmessage({kind:'changed'}));
  await flush(40);
  assert.deepEqual(opened,['knob_before_round.stl','knob.stl']);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'knob.stl');
  harness.invoke=original;
});

test('open_model switches the canvas to the file the assistant names',async()=>{
  const original=harness.invoke.bind(harness);
  const views=new Map();
  const files=[{path:'knob_before_round.stl',builders:[{id:'$file',label:'knob_before_round.stl',kind:'model_file',available:true,line:1}]}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='open_project_model'){
      const project=fixture();
      project.workspace_id=`view-${args.entry.replace(/[^\w]+/g,'-')}`;
      project.model_parent='workspace-1';
      project.saved_revision=project.revision;
      project.model_entry={entry:args.entry,builder:args.builder};
      project.model.parts=[];
      views.set(project.workspace_id,structuredClone(project));
      return {project:structuredClone(project),job:{id:'open-mesh',state:'succeeded',diagnostics:{}}};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    if(command==='check_external')return {revision:'r1',changed:false,fingerprint:'same',changes:{},model_entry:views.get(args.workspace)?.model_entry??null};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await click(document.querySelector('#panel-model .library-part-link'));
  await flush(40);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'knob_before_round.stl');
  await act(async()=>harness.view.onmessage({id:'open-knob',workspace_id:'workspace-1',revision:'r1',command:'open_model',arguments:{entry:'knob.stl',builder:'$file'}}));
  await flush(40);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'knob.stl');
  const reply=harness.calls.find(([name,sent])=>name==='complete_view'&&sent.requestId==='open-knob')[1].reply;
  assert.deepEqual(reply.data,{workspace_id:'workspace-1',entry:'knob.stl',builder:'$file'});
  harness.invoke=original;
});

test('show_motion and point_out bring the tab of their model to the front',async()=>{
  const original=harness.invoke.bind(harness);
  const views=new Map();
  const plan={id:'0123456789abcdef',workspace_id:'view-knob-stl',revision:'r1',title:'Knob turns',assumed:true,duration_s:1,
    steps:[{label:'Turn',start_s:0,end_s:1,axes:[]}],frames:[{time_s:0,poses:{}},{time_s:1,poses:{}}]};
  harness.invoke=async(command,args)=>{
    if(command==='replay_motion')return plan;
    if(command==='open_project_model'){
      const project=fixture();
      project.workspace_id=`view-${args.entry.replace(/[^\w]+/g,'-')}`;
      project.model_parent='workspace-1';
      project.saved_revision=project.revision;
      project.model_entry={entry:args.entry,builder:args.builder};
      views.set(project.workspace_id,structuredClone(project));
      return {project:structuredClone(project),job:{id:'open-mesh',state:'succeeded',diagnostics:{}}};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    if(command==='check_external')return {revision:'r1',changed:false,fingerprint:'same',changes:{},model_entry:views.get(args.workspace)?.model_entry??null};
    return original(command,args);
  };
  const open=async entry=>{await act(async()=>harness.view.onmessage({id:`open-${entry}`,workspace_id:'workspace-1',revision:'r1',command:'open_model',arguments:{entry,builder:'$file'}}));await flush(40);};
  const front=()=>canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent;
  const reply=id=>harness.calls.findLast(([name,sent])=>name==='complete_view'&&sent.requestId===id)?.[1].reply;
  const settle=async done=>{for(let i=0;i<60&&!done();i++)await act(async()=>{await new Promise(resolve=>setTimeout(resolve,25));});};
  await mountWorkbench();await flush(20);
  await open('knob.stl');
  await open('other.stl');
  assert.equal(front(),'other.stl');
  await act(async()=>harness.view.onmessage({id:'turn',workspace_id:'view-knob-stl',revision:'r1',command:'show_motion',arguments:{plan}}));
  await settle(()=>reply('turn'));
  assert.deepEqual(reply('turn'),{data:{workspace_id:'view-knob-stl',revision:'r1'}});
  assert.equal(front(),'knob.stl');
  assert.match(document.querySelector('.motion-banner').textContent,/Assumed movement/);
  await open('other.stl');
  await act(async()=>harness.view.onmessage({id:'point',workspace_id:'view-knob-stl',revision:'r1',command:'point_out',arguments:{marks:[{label:'grip',entities:[{revision:'r1',instance_id:'base',entity_id:'face:1'}]}]}}));
  await settle(()=>reply('point'));
  assert.deepEqual(reply('point').data?.missing,[]);
  assert.equal(front(),'knob.stl');
  // A link in the chat plays in the model it belongs to, whichever tab is in front.
  await open('other.stl');
  await act(async()=>window.dispatchEvent(new dom.window.CustomEvent('cadpad-motion',{detail:{id:plan.id,label:'Knob turns'},cancelable:true})));
  await settle(()=>front()==='knob.stl'&&document.querySelector('.motion-banner'));
  assert.equal(front(),'knob.stl');
  assert.ok(document.querySelector('.motion-banner'));
  await act(async()=>harness.view.onmessage({id:'closed',workspace_id:'view-gone-stl',revision:'r1',command:'show_motion',arguments:{plan}}));
  await settle(()=>reply('closed'));
  assert.match(reply('closed').error.message,/Call open_model with this workspace_id/);
  harness.invoke=original;
});

test('open_export_dialog routes to the chrome session and opens Export pre-seeded',async()=>{
  const original=harness.invoke.bind(harness);
  const files=[
    {path:'parts/bracket.cadpad',builders:[{id:'$native',label:'Bracket',kind:'model_file',available:true,line:0}]},
    {path:'parts/knob.stl',builders:[{id:'$file',label:'knob.stl',kind:'model_file',available:true,line:0}]},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='export_diff')return {mode:'none',base:null,bases:[],models:{}};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await act(async()=>harness.view.onmessage({
    id:'export-1',workspace_id:'workspace-1',revision:'r1',command:'open_export_dialog',
    arguments:{format:'3MF',items:[{entry:'parts/bracket.cadpad',builder:'$native'},{entry:'parts/knob.stl',builder:'$file'}]},
  }));
  await flush(40);
  assert.ok(document.querySelector('.export-dialog'),'Export dialog is opened');
  assert.equal(document.querySelector('input[aria-label="Include Bracket"]')?.checked,true);
  assert.equal(document.querySelector('input[aria-label="Include knob.stl"]')?.checked,true);
  assert.equal(document.querySelector('.export-formats button[aria-checked="true"]')?.textContent,'3MF');
  const reply=harness.calls.find(([name,sent])=>name==='complete_view'&&sent.requestId==='export-1')[1].reply;
  assert.deepEqual(reply.data,{
    workspace_id:'workspace-1',
    format:'3MF',
    items:[
      {entry:'parts/bracket.cadpad',builder:'$native'},
      {entry:'parts/knob.stl',builder:'$file'},
    ],
  });
  harness.invoke=original;
});

test('a running assistant leaves Explorer selection and the rest of the shell usable',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_parent='workspace-1';project.model_entry={entry:args.entry,builder:args.builder};
      project.model.parts=[{...project.model.parts[0],id:args.builder,instance_id:args.builder,name:args.builder}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    if(command==='agent_turn')return agentTurn('shell-open','workspace-1');
    if(command==='agent_conversation')return {messages:[],turn:agentTurn('shell-open','workspace-1')};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const turn=agentTurn('shell-open','workspace-1');
  await act(async()=>harness.agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:turn.id,turn}));
  await flush(20);
  const row=[...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Pin');
  assert.equal(row.disabled,false,'Explorer models stay selectable while the assistant works');
  assert.equal(document.getElementById('parameter:rail_length').disabled,false);
  assert.equal(document.querySelector('[aria-label="Rail length slider"]').disabled,false);
  const menu=harness.calls.filter(([name])=>name==='update_native_menu').at(-1)[1].status;
  assert.equal(menu.working,false,'an assistant turn does not mark the shell busy');
  assert.ok(document.querySelector('[aria-label="Stop assistant"]'));
  await click(row);
  assert.deepEqual(harness.calls.filter(([name])=>name==='open_project_model').map(([,args])=>[args.entry,args.builder]),[['cad/widgets.py','pin']]);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'Pin');
});

test('disk changes reload automatically once and clear the stale change indicator',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;
  let changed=true;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed,fingerprint:'auto-disk',changes:changed?{'model.py':'modified'}:{},conflicts:[]};
    if(command==='reload_project'){
      harness.calls.push([command,args]);changed=false;
      harness.project.revision='r2';harness.project.saved_revision='r2';harness.project.dirty=false;
      return {id:'auto-reload',state:'succeeded',diagnostics:{}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(450);
  const calls=harness.calls.filter(([name])=>name==='reload_project');
  assert.equal(calls.length,1);
  assert.deepEqual(calls[0][1],{workspace:'workspace-1',revision:'r1',fingerprint:'auto-disk',resolutions:{}});
  assert.equal(document.querySelector('[aria-label="Review files changed outside Cadpad"]'),null);
  await flush(450);
  assert.equal(harness.calls.filter(([name])=>name==='reload_project').length,1);
});

test('an unchanged disk fingerprint cannot trigger a rebuild loop after a new revision',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;
  let reloads=0;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed:true,fingerprint:'same-disk',changes:{'model.py':'modified'}};
    if(command==='reload_project'){
      reloads++;
      harness.project.revision=`r${reloads+1}`;
      harness.project.saved_revision=harness.project.revision;
      return {id:'reload',state:'succeeded',diagnostics:{}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(425);await flush(425);
  assert.equal(reloads,1);
});

test('failed automatic reload offers an explicit retry without a build loop',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed:true,fingerprint:'failed-disk',changes:{'model.py':'modified'},conflicts:[]};
    if(command==='reload_project'){harness.calls.push([command,args]);throw new Error('Disk source is invalid');}
    return original(command,args);
  };
  await mountWorkbench();await flush(450);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  assert.ok(button('Retry reload'));
  await flush(450);
  assert.equal(harness.calls.filter(([name])=>name==='reload_project').length,1);
  await click(button('Retry reload'));
  assert.equal(harness.calls.filter(([name])=>name==='reload_project').length,2);
});


test('a free-text requirement sends its dropped image to the focused canvas model',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  harness.project.external_tracking=true;
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;project.external_tracking=true;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      const partName=args.builder;project.model.parts=[{...project.model.parts[0],id:partName,instance_id:partName,name:partName}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  await choose('Wheel');
  await choose('Pin');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin');
  await click(document.getElementById('tab-tests'));await flush();
  await click(document.querySelector('button[aria-label="New requirement"]'));
  const originalCreate=globalThis.createImageBitmap;
  const canvas=dom.window.HTMLCanvasElement.prototype;
  const {getContext,toDataURL}=canvas;
  globalThis.createImageBitmap=async()=>({width:8,height:8,close(){}});
  canvas.getContext=()=>({clearRect(){},drawImage(){}});
  canvas.toDataURL=()=>'data:image/png;base64,iVBORw0KGgo=';
  try{
    const input=document.getElementById('test-intent');
    const file=new dom.window.File([Uint8Array.of(1,2,3)],'pin.png',{type:'image/png'});
    const fire=type=>{
      const event=new dom.window.Event(type,{bubbles:true,cancelable:true});
      Object.defineProperty(event,'dataTransfer',{value:{types:['Files'],files:[file]}});
      input.dispatchEvent(event);
    };
    await act(async()=>fire('dragenter'));
    assert.equal(document.querySelector('.rq-setup .assistant-image-drop')?.textContent,'Drop image to attach');
    await act(async()=>fire('drop'));
    assert.equal(document.querySelector('.rq-setup .composer-image span')?.textContent,'pin.png');
    assert.equal(document.querySelector('#panel-assistant-dock .composer-image'),null);
    await click(document.querySelector('.rq-setup [aria-label="Remove attached image"]'));
    assert.equal(document.querySelector('.rq-setup .composer-image'),null);
    await act(async()=>fire('drop'));
    await setValue(input,'The pin must stay seated.');
    await click(button('Prepare requirement'));await flush(30);
    const start=harness.calls.findLast(([name])=>name==='agent_start')[1];
    assert.equal(start.modelWorkspace,'view-pin','the focused model is prepared, not the first catalog model');
    assert.match(start.prompt,/the project model pin in cad\/widgets\.py/);
    assert.equal(start.image,'iVBORw0KGgo=');
  }finally{
    if(originalCreate)globalThis.createImageBitmap=originalCreate;else delete globalThis.createImageBitmap;
    canvas.getContext=getContext;
    canvas.toDataURL=toDataURL;
  }
});

test('a finished agent turn can be reviewed as a red/green geometry diff',async()=>{
  // A 10 mm cube grows to 16 mm tall: the old top is removed, new walls and top are added.
  const box=(height)=>{
    const v=[],t=[];const c=[[0,0,0],[10,0,0],[10,10,0],[0,10,0],[0,0,height],[10,0,height],[10,10,height],[0,10,height]];
    for(const p of c)v.push(...p);
    for(const [a,b,c2,d] of [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]])t.push(a,b,c2,a,c2,d);
    return {vertices:new Float32Array(v).buffer,triangles:new Uint32Array(t).buffer};
  };
  // The engine builds the model without this turn's changes in a temporary workspace.
  const meshes={'review-r1':box(10),'review-r2':box(16)};
  const hash=(name)=>name.padEnd(64,'0');
  const model=(revision,volume)=>({parts:[{id:'rail',instance_id:'rail',name:'rail',position:[0,0,0],bounds:{min:[0,0,0],max:[10,10,10],size:[10,10,10]},volume,area:600,
    mesh:{buffers:{vertices:{handle:`${hash(revision+'a')}.bin`,bytes:meshes[revision].vertices.byteLength,sha256:hash(revision+'a')},triangles:{handle:`${hash(revision+'b')}.bin`,bytes:meshes[revision].triangles.byteLength,sha256:hash(revision+'b')}},face_ids:[],edge_ids:[]}}]});
  let revision='review-r1',messages=[];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(['artifact','project','initialize','agent_conversation'].includes(command))harness.calls.push([command,args]);
    if(command==='artifact'){
      if(args.revision!==revision)throw {code:'STALE_ENTITY',message:'Artifact revision is no longer active'};
      const mesh=meshes[args.revision];return args.handle===`${hash(revision+'a')}.bin`?mesh.vertices:mesh.triangles;
    }
    if(command==='open_model_without'){harness.calls.push([command,args]);return {workspace:'without-turn',revision:'review-r1',model:model('review-r1',1000),temporary:true};}
    if(command==='model_version_artifact'){assert.equal(args.workspace,'without-turn');return args.handle===`${hash('review-r1a')}.bin`?meshes['review-r1'].vertices:meshes['review-r1'].triangles;}
    if(command==='close_requirement_replay'){harness.calls.push([command,args]);return true;}
    if(command==='project'||command==='initialize')return {...structuredClone(harness.project),revision,model:model(revision,revision==='review-r1'?1000:1600)};
    if(command==='agent_conversation')return {active_chat_id:'review-chat',chats:[{id:'review-chat',title:'Taller',message_count:messages.length}],messages,turn:null};
    if(command==='agent_start'){messages=[{role:'user',text:args.prompt,checkpoint_revision:'review-r1',actor:'turn-actor',model_changed:true},{role:'assistant',text:'Made it taller.'}];revision='review-r2';}
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'seed',turn:null}));await flush(20);
  assert.ok(harness.viewport.hasScene('workspace-1','review-r1'),'the pre-turn model is presented');
  await submitPrompt('Make it taller');await flush(20);
  await act(async()=>harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'turn-1',turn:null}));await flush(30);
  assert.ok(harness.viewport.hasScene('workspace-1','review-r2'),'the changed model is presented');
  const reviewButton=[...document.querySelectorAll('.message-review')].find(active);
  assert.ok(reviewButton,'the last reply offers a review');
  await click(reviewButton);await flush(60);
  assert.deepEqual(harness.calls.find(([name])=>name==='open_model_without')[1],{workspace:'workspace-1',revision:'review-r2',actor:'turn-actor'},'only this turn is taken out of the comparison');
  assert.ok(harness.calls.some(([name,args])=>name==='close_requirement_replay'&&args.workspace==='without-turn'),'the temporary model is released');
  const diff=harness.viewport.review;
  assert.ok(diff&&!diff.identical,'the viewport receives a geometry diff');
  assert.ok(diff.added.length>0&&diff.removed.length>0);
  const banner=document.querySelector('.review-banner');
  assert.match(banner.textContent,/Added/);assert.match(banner.textContent,/Removed/);assert.match(banner.textContent,/Volume \+600 mm³/);
  await act(async()=>{window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape'}));});await flush();
  assert.equal(document.querySelector('.review-banner'),null,'Escape leaves review');
  assert.equal(harness.viewport.review,null);
  const withBaseline=harness.invoke;
  harness.invoke=async(command,args)=>command==='open_model_without'?null:withBaseline(command,args);
  await click([...document.querySelectorAll('.message-review')].find(active));await flush(60);
  assert.match(document.querySelector('.review-banner').textContent,/No edits from this reply remain/);
  assert.equal(harness.viewport.review,null);
  await click(document.querySelector('.review-banner button'));
  // Another chat can have changed the model meanwhile; a turn that did not offers no review.
  messages=[{...messages[0],model_changed:false},messages[1]];
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush(20);
  assert.equal(document.querySelector('.message-review'),null);
});

test('entering review hides point_out labels, leaving restores visible ones, and clicking a label link exits review',async()=>{
  const box=height=>{
    const vertices=new Float32Array([0,0,0, 10,0,0, 10,10,0, 0,10,0, 0,0,height, 10,0,height, 10,10,height, 0,10,height]);
    const triangles=new Uint32Array([0,2,1,0,3,2, 4,5,6,4,6,7, 0,1,5,0,5,4, 1,2,6,1,6,5, 2,3,7,2,7,6, 3,0,4,3,4,7]);
    return {vertices:vertices.buffer,triangles:triangles.buffer};
  };
  const meshes={'review-r1':box(10),'review-r2':box(16)};
  const hash=(name)=>name.padEnd(64,'0');
  const model=(revision,volume)=>({parts:[{id:'rail',instance_id:'rail',name:'rail',position:[0,0,0],bounds:{min:[0,0,0],max:[10,10,10],size:[10,10,10]},volume,area:600,
    mesh:{buffers:{vertices:{handle:`${hash(revision+'a')}.bin`,bytes:meshes[revision].vertices.byteLength,sha256:hash(revision+'a')},triangles:{handle:`${hash(revision+'b')}.bin`,bytes:meshes[revision].triangles.byteLength,sha256:hash(revision+'b')}},face_ids:[],edge_ids:[]}}]});
  let revision='review-r2';
  const messages=[
    {role:'user',text:'Make it taller',checkpoint_revision:'review-r1',actor:'turn-actor',model_changed:true},
    {role:'assistant',text:'Raised the [top](cadpad:show/review-r2/1/rail=face:1) and kept the [base](cadpad:show/review-r2/2/rail=face:2).'},
  ];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='artifact'){
      const mesh=meshes[args.revision];return args.handle===`${hash(revision+'a')}.bin`?mesh.vertices:mesh.triangles;
    }
    if(command==='open_model_without')return {workspace:'without-turn',revision:'review-r1',model:model('review-r1',1000),temporary:true};
    if(command==='model_version_artifact')return args.handle===`${hash('review-r1a')}.bin`?meshes['review-r1'].vertices:meshes['review-r1'].triangles;
    if(command==='close_requirement_replay')return true;
    if(command==='project'||command==='initialize')return {...structuredClone(harness.project),revision,model:model(revision,revision==='review-r1'?1000:1600)};
    if(command==='agent_conversation')return {active_chat_id:'review-callout-chat',chats:[{id:'review-callout-chat',title:'Taller',message_count:messages.length}],messages,turn:null};
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'turn-1',turn:null}));await flush(30);
  const drawn=()=>harness.viewer.filter(([name])=>name==='callouts');
  const topEntity={revision:'review-r2',instance_id:'rail',entity_id:'face:1'};
  const baseEntity={revision:'review-r2',instance_id:'rail',entity_id:'face:2'};
  await act(async()=>harness.view.onmessage({id:'point-rev',workspace_id:'workspace-1',revision:'review-r2',command:'point_out',arguments:{marks:[{label:'top',entities:[topEntity]},{label:'base',entities:[baseEntity]}]}}));await flush();
  assert.deepEqual([...document.querySelectorAll('.callout-banner .review-key')].map(item=>item.textContent),['top','base']);
  // Toggle "base" off before entering review.
  const baseToggle=[...document.querySelectorAll('.callout-banner .review-key')].find(item=>item.textContent==='base');
  await click(baseToggle);await flush();
  assert.equal(baseToggle.getAttribute('aria-pressed'),'false');
  const reviewButton=[...document.querySelectorAll('.message-review')].find(active);
  assert.ok(reviewButton);
  await click(reviewButton);await flush(60);
  // Labels are cleared immediately and the callout banner is hidden while reviewing.
  assert.deepEqual(drawn().at(-1)[1],[]);
  assert.equal(document.querySelector('.callout-banner'),null);
  assert.ok(document.querySelector('.review-banner'));
  assert.ok(harness.viewport.review&&!harness.viewport.review.identical);
  // Leaving review restores only the visible mark ("top") without reframing.
  await act(async()=>{window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape'}));});await flush();
  assert.equal(harness.viewport.review,null);
  assert.equal(document.querySelector('.review-banner:not(.callout-banner)'),null);
  assert.ok(document.querySelector('.callout-banner'));
  assert.deepEqual(drawn().at(-1)[1].map(mark=>mark.label),['top']);
  assert.equal(drawn().at(-1)[2],undefined,'leaving review does not reframe the camera');
  // Re-enter review, then click a chat callout link: review exits and that callout shows.
  await click(reviewButton);await flush(60);
  assert.ok(harness.viewport.review);
  assert.deepEqual(drawn().at(-1)[1],[]);
  const calloutLink=[...document.querySelectorAll('.chat-message.assistant button.is-callout')].find(item=>item.textContent==='base');
  assert.ok(calloutLink);
  await click(calloutLink);await flush();
  assert.equal(harness.viewport.review,null,'clicking a callout link exits review');
  assert.ok(document.querySelector('.callout-banner'));
  assert.deepEqual(drawn().at(-1)[1].map(mark=>mark.label),['base']);
});

test('the project Assistant reviews changes in the model tab it edited',async()=>{
  const original=harness.invoke.bind(harness);
  const workspace='review-model-view',before='review-model-before',after='review-model-after';
  const entry='cad/bracket.py',builder='bracket';
  let revision=before,messages=[];
  const triangles=new Uint32Array([0,1,2]).buffer;
  const vertices=height=>new Float32Array([0,0,height,10,0,height,0,10,height]).buffer;
  const model=(shown=revision)=>{
    const project=fixture(),height=shown===before?10:16,part=project.model.parts[0];
    return {...project,workspace_id:workspace,revision,model_parent:project.workspace_id,model_entry:{entry,builder},
      motion:{...project.motion,workspace_id:workspace,revision},
      model:{parts:[{...part,volume:height*100,mesh:{...part.mesh,buffers:{
        vertices:{handle:'vertices',bytes:vertices(height).byteLength},
        triangles:{handle:'triangles',bytes:triangles.byteLength},
      }}}]}};
  };
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:entry,description:'Bracket',diagnostic:null,
      builders:[{id:builder,label:'bracket()',kind:'geometry_candidate',available:true,reason:'',line:1}]}]};
    if(command==='open_project_model')return {project:model(),job:{id:'build-bracket',state:'succeeded',diagnostics:{}}};
    if(command==='project'&&args.workspace===workspace)return model();
    if(command==='open_model_without'){
      assert.deepEqual(args,{workspace,revision:after,actor:'turn-actor'});
      return {workspace,revision:before,model:model(before).model,temporary:false};
    }
    if(command==='model_version_artifact')return args.handle==='vertices'?vertices(10):triangles;
    if(command==='artifact'&&args.workspace===workspace){
      assert.equal(args.revision,revision,'only current mesh artifacts are available');
      if(args.handle==='vertices'){
        return vertices(revision===before?10:16);
      }
      return triangles;
    }
    if(command==='agent_conversation')return {active_chat_id:'model-review-chat',
      chats:[{id:'model-review-chat',title:'Bracket',message_count:messages.length}],messages,turn:null};
    if(command==='agent_start'){
      assert.equal(args.workspace,harness.project.workspace_id);
      assert.equal(args.modelWorkspace,workspace);
      messages=[{role:'user',text:args.prompt,checkpoint_revision:harness.project.revision,
        model_workspace:workspace,model_checkpoint_revision:before,actor:'turn-actor',model_changed:true},{role:'assistant',text:'Made it taller.'}];
      revision=after;
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  await click(document.querySelector('#panel-model .library-part-link'));await flush(25);
  const viewport=harness.viewports.find(view=>view.hasScene(workspace,before));
  assert.ok(viewport,'the model tab is showing the starting revision');
  let finishLoad;
  harness.load=(_model,loading)=>loading===after?new Promise(resolve=>{finishLoad=resolve;}):undefined;
  await submitPrompt('Make the bracket taller');await flush(20);
  await act(async()=>{
    for(const [command,args] of harness.calls){
      if(command==='connect_activity')args.channel.onmessage({kind:'refresh',workspace_id:workspace});
    }
  });await flush(40);
  assert.ok(finishLoad,'the edited revision is loading');
  assert.ok(viewport.hasScene(workspace,before),'the previous revision stays on the canvas while its replacement loads');
  assert.equal(document.querySelector('.model-opening'),null,'the opening overlay does not cover the previous revision');
  assert.equal(viewport.rebuilding,true,'the rebuild tint runs until the replacement is drawn');
  assert.equal(viewport.keepCamera,true,'the edited revision keeps the view the user had');
  await act(async()=>finishLoad());await flush(20);
  assert.equal(viewport.rebuilding,false);
  assert.ok(viewport.hasScene(workspace,after),'the model tab is showing the edited revision');
  const reviewButton=button('Review changes');
  assert.ok(reviewButton,'the shared Assistant offers a review for the model edit');
  await click(reviewButton);await flush(60);
  assert.ok(viewport.review?.added.length&&viewport.review?.removed.length,'the model tab receives the geometry diff');
  assert.ok(harness.viewports.every(view=>view===viewport||!view.review),'other tabs keep their normal view');
  assert.match(document.querySelector('.review-banner').textContent,/Volume \+600 mm³/);
  assert.ok(button('Exit review'),'the shared Assistant reflects review mode');
  await click(button('Done'));
  assert.equal(viewport.review,null);
  assert.ok(button('Review changes'),'leaving review resets the Assistant control');
});

test('pressing the revert button on a previous message shows a confirmation dialog before reverting',async()=>{
  const original=harness.invoke.bind(harness);
  let revision='r2';
  let messages=[{role:'user',text:'Make the bracket thicker',checkpoint_revision:'checkpoint-1'},{role:'assistant',text:'Updated thickness.'}];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:messages.length}],messages,turn:null};}
    if(command==='project'){harness.calls.push([command,args]);return {...structuredClone(harness.project),revision};}
    if(command==='agent_revert_chat'){harness.calls.push([command,args]);revision='r3';return {};}
    if(command==='agent_chat'&&args.action==='rewind:0'){harness.calls.push([command,args]);messages=[];return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:0}],messages,turn:null};}
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const restoreButton=[...document.querySelectorAll('.user-message-actions .message-revert')].find(button=>button.textContent.includes('Revert'));
  assert.ok(restoreButton,'Revert button is rendered for message with checkpoint_revision');
  await click(restoreButton);await flush();
  let dialog=document.querySelector('.confirm-dialog');
  assert.ok(dialog&&dialog.open,'Confirmation dialog opens on Revert click');
  assert.equal(harness.calls.some(([name])=>name==='agent_revert_chat'),false,'Does not revert before confirmation');
  await click([...dialog.querySelectorAll('footer button')].find(button=>button.textContent==='Cancel'));await flush();
  assert.equal(document.querySelector('.confirm-dialog'),null,'Cancel closes the confirmation dialog');
  assert.equal(harness.calls.some(([name])=>name==='agent_revert_chat'),false,'Cancel does not revert');
  await click(restoreButton);await flush();
  dialog=document.querySelector('.confirm-dialog');
  assert.ok(dialog&&dialog.open);
  await click(dialog.querySelector('footer .primary-button'));await flush();
  assert.equal(document.querySelector('.confirm-dialog'),null,'Confirm closes the confirmation dialog');
  const call=harness.calls.find(([name])=>name==='agent_revert_chat');
  assert.ok(call,'Confirm undoes this chat\'s changes');
  assert.deepEqual(call[1],{workspace:'workspace-1',chatId:'restore-chat',index:0});
  assert.equal(harness.calls.some(([name])=>name==='restore_checkpoint'),false,'Reverting never rolls back the whole model');
  const rewind=harness.calls.find(([name,args])=>name==='agent_chat'&&args.action==='rewind:0');
  assert.ok(rewind,'Confirm rewinds chat history to before the restored message');
  assert.equal(document.querySelectorAll('.chat-message').length,0,'Rewound messages are removed from the chat');
  assert.ok(harness.viewer.some(([name])=>name==='redraw'),'Confirm retriggers canvas redraw');
});

test('revert confirmation dialog opens in hosted chrome even when the chrome session is not active',async()=>{
  const original=harness.invoke.bind(harness);
  let revision='r2';
  let messages=[{role:'user',text:'Make the bracket thicker',checkpoint_revision:'checkpoint-2'},{role:'assistant',text:'Updated thickness.'}];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:messages.length}],messages,turn:null};}
    if(command==='project'){harness.calls.push([command,args]);return {...structuredClone(harness.project),revision};}
    if(command==='agent_revert_chat'){harness.calls.push([command,args]);revision='r3';return {};}
    if(command==='agent_chat'&&args.action==='rewind:0'){harness.calls.push([command,args]);messages=[];return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:0}],messages,turn:null};}
    return original(command,args);
  };
  const slot=()=>document.createElement('div');
  const assistantHost=slot();
  document.body.append(assistantHost);
  const host={
    workspaceId:'workspace-1',onOpenModel:()=>{},modelViews:()=>[],ensureModelView:()=>{},
    active:false,chrome:true,visible:false,projectWorkspace:'workspace-1',focusWorkspace:'workspace-1',
    onSelection:()=>{},changes:slot(),openChanges:()=>{},closeChanges:()=>{},
    header:slot(),rail:slot(),notices:slot(),
    tools:{model:slot(),move:slot(),simulate:slot(),test:slot(),image:slot(),assistant:assistantHost},
    visibleTools:['assistant'],showTool:()=>{},onOpen:()=>{},onOpenWorkspace:()=>{},onProject:()=>{},
    connectMenu:async()=>{},connectView:async()=>{},plans:[],namePlan:()=>{},
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App,{host}));});await flush();
  const restoreButton=[...assistantHost.querySelectorAll('.user-message-actions .message-revert')].find(button=>button.textContent.includes('Revert'));
  assert.ok(restoreButton);
  await click(restoreButton);await flush();
  const dialog=document.querySelector('.confirm-dialog');
  assert.ok(dialog&&dialog.open,'Confirmation dialog opens when host.chrome is true and host.active is false');
  await click(dialog.querySelector('footer .primary-button'));await flush();
  assert.equal(document.querySelector('.confirm-dialog'),null);
  const call=harness.calls.find(([name])=>name==='agent_revert_chat');
  assert.ok(call,'Confirm undoes the chat changes from hosted chrome');
  assert.deepEqual(call[1],{workspace:'workspace-1',chatId:'restore-chat',index:0});
  const rewind=harness.calls.find(([name,args])=>name==='agent_chat'&&args.action==='rewind:0');
  assert.ok(rewind,'Confirm rewinds chat history from hosted chrome');
  assistantHost.remove();
});

test('a restored model tab whose view lost its model entry reopens that model',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  let opened=0;
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:[{id:'wheel',label:'wheel()',kind:'geometry_candidate',available:true,reason:'',line:1}]}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id=`view-wheel-${++opened}`;project.revision='wheel-r'+opened;project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.model_entry={entry:args.entry,builder:args.builder};
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.activity=[{id:'build-'+opened,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Wheel'));
  await flush(25);
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,1);
  // An older external reload rebuilt this view from the project's own entry.
  views.get('view-wheel-1').model_entry=null;
  await flush(300);
  await mountWorkbench();await flush(40);
  const reopened=harness.calls.filter(([name])=>name==='open_project_model');
  assert.equal(reopened.length,2,'the broken view is reopened once');
  assert.equal(reopened[1][1].builder,'wheel');
  assert.equal(reopened[1][1].cachedView,'view-wheel-1');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel']);
  await flush(40);
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,2,'a repaired view is not reopened again');
  await flush(300);
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.documents.find(doc=>doc.modelEntry?.builder==='wheel').workspace,'view-wheel-2');
  harness.invoke=original;
});

test('export dialog starts from the open model and can add another as 3MF',async()=>{
  harness.project.model_entry={entry:'parts/rail.py',builder:'rail'};
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[
      {path:'parts/rail.py',description:'',diagnostic:null,builders:[{id:'rail',label:'rail',available:true,reason:'',line:1,kind:'part'}]},
      {path:'parts/carriage.py',description:'',diagnostic:null,builders:[{id:'carriage',label:'carriage',available:true,reason:'',line:4,kind:'part'}]},
    ]};
    if(command==='export_files'){harness.calls.push([command,args]);return {names:['Rail-Carriage.3mf']};}
    if(command==='open_project_model')return {project:{workspace_id:'view-carriage',revision:'r-carriage',model:{parts:[{id:'carriage',instance_id:'carriage',name:'carriage'}]},activity:[]},job:{id:'job-carriage',state:'succeeded'}};
    if(command==='project'&&args?.workspace==='view-carriage')return {workspace_id:'view-carriage',revision:'r-carriage',model:{parts:[{id:'carriage',instance_id:'carriage',name:'carriage'}]},activity:[]};
    return original(command,args);
  };
  await mountWorkbench();
  const tools=document.querySelector('.app-header .titlebar-tools');
  assert.equal(tools.querySelector('[aria-label="Export models"]').nextElementSibling.id,'tab-assistant');
  await click(tools.querySelector('[aria-label="Export models"]'));
  await flush();
  const dialog=document.querySelector('.export-dialog');
  assert.ok(dialog,'export dialog opens');
  const rail=dialog.querySelector('[aria-label="Include Rail"]');
  const carriage=dialog.querySelector('[aria-label="Include Carriage"]');
  assert.equal(rail.checked,true,'the open model starts selected');
  assert.equal(carriage.checked,false);
  assert.match(dialog.querySelector('.export-preview').textContent,/Rail/);
  assert.equal(dialog.querySelector('[role="radio"][aria-checked="true"]').textContent,'STEP');
  await click(carriage);
  await click([...dialog.querySelectorAll('[role="radio"]')].find(item=>item.textContent==='3MF'));
  await flush();
  const exportButton=dialog.querySelector('.primary-button');
  assert.equal(exportButton.disabled,false);
  assert.match(exportButton.textContent,/Export/);
  await click(exportButton);
  await flush(40);
  const call=harness.calls.find(([name])=>name==='export_files');
  assert.ok(call,`export_files was not invoked; failure=${dialog.querySelector('.export-failure')?.textContent||document.querySelector('.export-failure')?.textContent||'none'} toast=${document.querySelector('.app-toast')?.textContent||'none'}`);
  assert.equal(call[1].format,'3MF');
  assert.equal(call[1].grouping,'separate');
  assert.deepEqual(call[1].targets.map(target=>target.name),['Rail','Carriage']);
  assert.equal(document.querySelector('.app-toast')?.textContent,'Exported Rail-Carriage.3mf.');
  assert.equal(document.querySelector('.export-dialog'),null);
});

test('hidden tabs release the largest mesh once open tabs pass the resident budget',async()=>{
  const mb=1024*1024;
  docking.resetMeshResidency();
  const hidden={suspended:0,suspend(){this.suspended++;}};
  const visiblePeer={suspended:0,suspend(){this.suspended++;}};
  docking.trackMesh(hidden,false);
  docking.noteMeshBytes(hidden,600*mb);
  docking.trackMesh(visiblePeer,true);
  docking.noteMeshBytes(visiblePeer,500*mb);
  docking.reclaimHiddenMeshes(100*mb);
  assert.equal(hidden.suspended,1,'the hidden mesh is released to make room');
  assert.equal(visiblePeer.suspended,0,'a visible tab stays loaded');
  assert.equal(docking.meshBytes({parts:[{mesh:{buffers:{vertices:{handle:'same',bytes:12},obj_vertices:{handle:'same',bytes:12}}}}]}),12);

  docking.resetMeshResidency();
  const small={suspended:0,suspend(){this.suspended++;},bytes:40*mb};
  const large={suspended:0,suspend(){this.suspended++;}};
  docking.trackMesh(small,false);
  docking.noteMeshBytes(small,40*mb);
  docking.trackMesh(large,false);
  docking.noteMeshBytes(large,400*mb);
  docking.reclaimHiddenMeshes(700*mb);
  assert.equal(large.suspended,1,'the larger hidden mesh goes first');
  assert.equal(small.suspended,0,'a smaller hidden mesh stays while the budget still fits');

  docking.resetMeshResidency();
  harness.viewer.length=0;
  const background={suspended:0,suspend(){this.suspended++;}};
  docking.trackMesh(background,false);
  docking.noteMeshBytes(background,600*mb);
  harness.project.revision='r2';
  harness.project.model.parts[0].mesh.buffers={vertices:{handle:'tower',bytes:500*mb,sha256:'b'.repeat(64)}};
  await act(async()=>{harness.activity.onmessage({workspace_id:'workspace-1',kind:'refresh'});});
  await flush(40);
  assert.equal(background.suspended,1,'opening another large mesh offloads a hidden tab');
  assert.equal(harness.viewer.some(([name])=>name==='suspend'),false,'the tab being opened is not offloaded');
  assert.ok(harness.viewer.some(([name])=>name==='load'),'the visible tab still loads');
});

test('migration assistant switches to native workspace and starts agent turn in Assistant',async()=>{
  const nativeProject={
    ...fixture(),
    workspace_id:'workspace-native',
    name:'native',
    files:[],
    entry_point:'cadpad_view_0.py',
    model:{parts:[],annotations:[]},
    external_tracking:true,
  };
  const started=[];
  const originalInvoke=harness.invoke;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index'){
      return {files:[{path:'part.py',description:'',builders:[],diagnostic:null,legacy:true}],directories:[],fingerprint:'fp-mig'};
    }
    if(command==='scan_legacy_project'){
      return {
        project_name:'demo',
        directory:'/tmp/demo',
        has_legacy_python:true,
        python_files:[{path:'part.py',kind:'model',imports:[],imported_by:[],matched_reference:null,line_count:10}],
        native_files:[],
        step_files:[],
        stl_files:[],
        default_target_directory:'/tmp/demo/native',
      };
    }
    if(command==='prepare_migration_project'){
      return {
        source_workspace_id:'workspace-1',
        target_project:nativeProject,
        scan:{
          project_name:'demo',
          directory:'/tmp/demo',
          has_legacy_python:true,
          python_files:[{path:'part.py',kind:'model',imports:[],imported_by:[],matched_reference:null,line_count:10}],
          native_files:[],
          step_files:[],
          stl_files:[],
          default_target_directory:'/tmp/demo/native',
        },
      };
    }
    if(command==='project'&&args?.workspace==='workspace-native'){
      return nativeProject;
    }
    if(command==='agent_conversation'&&args?.workspace==='workspace-native'){
      const turn=started[0];
      return turn
        ?{messages:[{role:'user',text:turn.prompt,display:turn.display}],turn:{id:'turn-mig',workspace_id:'workspace-native',chat_id:'chat-1',state:'running',prompt:turn.prompt,text:'',activity:'Working…',artifacts:[],steps:[]},active_chat_id:'chat-1',chats:[{id:'chat-1',title:'Migration',preview:'',message_count:1,updated_at:1,created_at:1,running:true}]}
        :{messages:[],turn:null};
    }
    if(command==='agent_start'){
      const turn={id:'turn-mig',workspace_id:args.workspace,chat_id:'chat-1',state:'running',prompt:args.prompt,display:args.display,text:'',activity:'Working…',artifacts:[],steps:[]};
      started.push(turn);
      return turn;
    }
    return originalInvoke.call(harness,command,args);
  };
  try{
    docking.resetSourceCatalogCache?.();
    await mountWorkbench();
    await flush(40);
    const analyzeBtn=[...document.querySelectorAll('button')].find(b=>b.textContent?.includes('Analyze project'));
    if(analyzeBtn){
      await click(analyzeBtn);
    }else{
      const migrateBtn=[...document.querySelectorAll('button')].find(b=>b.textContent?.trim()==='Migrate');
      assert.ok(migrateBtn,`Expected Migrate button, explorer=${document.querySelector('.project-explorer')?.textContent}`);
      await click(migrateBtn);
    }
    await flush(30);
    const recreateBtn=[...document.querySelectorAll('button')].find(b=>b.textContent?.includes('Migrate 1 model'));
    assert.ok(recreateBtn,'Expected Migrate 1 model button');
    await click(recreateBtn);
    await flush(120);
    assert.equal(started.length,1,'Expected agent_start to be called once');
    assert.equal(started[0].workspace_id,'workspace-native');
    const chatText=document.querySelector('.assistant-chat-dock')?.textContent||'';
    assert.match(chatText,/Migrate 1 legacy Python model to native \.cadpad/);
  }finally{
    harness.invoke=originalInvoke;
  }
});

test('Cadpad Cloud assistant responses can be rated helpful or not helpful',async()=>{
  const original=harness.invoke.bind(harness);
  const ratings=[];
  const conversation={active_chat_id:'rate-chat',chats:[{id:'rate-chat',title:'Rating',message_count:2}],messages:[{role:'user',text:'Make the bracket'},{role:'assistant',text:'Done.',turn_id:'turn-9'}],turn:null};
  harness.invoke=async(command,args)=>{
    if(command==='agent_settings')return {provider:'cadpad_cloud',backend:'cadpad_cloud',model:'',configured:true,credential_storage:'system_keychain'};
    if(command==='agent_conversation')return structuredClone(conversation);
    if(command==='agent_rate_message'){ratings.push(args);conversation.messages[1].rating=args.rating===0?undefined:args.rating;return {rating:args.rating===0?null:args.rating};}
    return original(command,args);
  };
  try{
    await act(async()=>root.unmount());
    root=createRoot(document.getElementById('root'));
    await act(async()=>{root.render(React.createElement(App));});await flush(30);
    await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
    const assistant=document.querySelector('.chat-message.assistant');
    assert.ok(assistant,'assistant message rendered');
    assert.ok(assistant.querySelector('[aria-label="Helpful"]'),'Cadpad Cloud responses expose a helpful rating');
    assert.ok(assistant.querySelector('[aria-label="Not helpful"]'),'Cadpad Cloud responses expose a not-helpful rating');
    await click(assistant.querySelector('[aria-label="Helpful"]'));await flush();
    assert.deepEqual(ratings.at(-1),{workspace:'workspace-1',chatId:'rate-chat',index:1,rating:1});
    assert.equal(document.querySelector('.chat-message.assistant [aria-label="Helpful"]').getAttribute('aria-pressed'),'true');
    await click(document.querySelector('.chat-message.assistant [aria-label="Not helpful"]'));await flush();
    assert.deepEqual(ratings.at(-1),{workspace:'workspace-1',chatId:'rate-chat',index:1,rating:-1});
    assert.equal(document.querySelector('.chat-message.assistant [aria-label="Not helpful"]').getAttribute('aria-pressed'),'true');
    await click(document.querySelector('.chat-message.assistant [aria-label="Not helpful"]'));await flush();
    assert.deepEqual(ratings.at(-1),{workspace:'workspace-1',chatId:'rate-chat',index:1,rating:0});
    assert.equal(document.querySelector('.chat-message.assistant [aria-label="Not helpful"]').getAttribute('aria-pressed'),'false');
  }finally{
    harness.invoke=original;
  }
});
/** Serve one chat whose messages the test changes, then open the assistant on it. */
async function openPlanChat(state){
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_settings')return {provider:'fixture',model:'test-model',configured:true,plans_available:state.available!==false,credential_storage:'fixture'};
    if(command==='agent_conversation')return structuredClone({active_chat_id:'chat-1',messages:state.messages,turn:state.turn??null,chats:[{id:'chat-1',title:'Plan chat',created_at:1,updated_at:1,message_count:state.messages.length}]});
    if(command.startsWith('agent_')&&command!=='agent_models'){
      harness.calls.push([command,structuredClone(args)]);
      const reply=await state.reply?.(command,args);
      if(reply!==undefined)return structuredClone(reply);
      if(command==='agent_start')return {id:`turn-${harness.calls.length}`,workspace_id:'workspace-1',chat_id:'chat-1',state:'succeeded',text:'',activity:'Ready',artifacts:[]};
      return null;
    }
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(Workbench));});await flush(30);
  if(!document.getElementById('model-prompt'))await click(document.getElementById('tab-assistant'));
  await flush();
}
const planFixture=(change={})=>({id:'plan-1',version:1,state:'draft',goal:'A bracket with two holes',assumptions:['Steel, 4 mm'],questions:[],steps:[
  {id:'s1',title:'Base plate',details:'60 x 40 mm',done_when:'the plate exists',changes_model:true,status:'pending'},
  {id:'s2',title:'Mounting holes',details:'',done_when:'two holes exist',changes_model:true,status:'pending'}],...change});
const planPage=()=>document.querySelector('.plan-page');
const openPlanPage=async()=>{await click(button('Open'));await flush();return planPage();};
const planEntry=(plan,change={})=>({role:'assistant',text:'Review the plan.',plan,...change});
const sendComposer=async()=>{await click(document.querySelector('[aria-label="Send message"]'));await flush(20);};
const calls=name=>harness.calls.filter(([command])=>command===name).map(([,args])=>args);

test('/plan sends a planning request and shows why it is unavailable',async()=>{
  const state={messages:[],available:false};
  await openPlanChat(state);
  await setValue(document.getElementById('model-prompt'),'/plan Make a bracket');
  await sendComposer();
  assert.equal(calls('agent_start').length,0);
  assert.match(document.body.textContent,/Plans need Cadpad Cloud or an API key/);
  assert.match(document.getElementById('model-prompt').textContent,/Make a bracket/,'the request is kept');

  state.available=true;
  await openPlanChat(state);
  await setValue(document.getElementById('model-prompt'),'/plan Make a bracket');
  await sendComposer();
  assert.equal(calls('agent_start').length,1);
  assert.equal(calls('agent_start')[0].prompt,'Make a bracket');
  assert.deepEqual(calls('agent_start')[0].mode,{kind:'plan'});
});
test('the chat shows a short plan card and the tab the whole plan, with part IDs as references',async()=>{
  const plan=planFixture({model_entry:'clamp.cadpad',model_workspace:'gone',last_revision:'r9',goal:'Grip harder. '.repeat(30),steps:[
    {id:'s1',title:'Enlarge the knob',details:'In part:lever widen feat:grip and feat:shared to grip_length = 9 mm; keep the post. Add part:sleeve/feat:rib_*.',done_when:'clamp_fixed_jaw is clear',status:'pending'},
    {id:'s2',title:'Check everything',details:'Measure it',done_when:'nothing collides',status:'pending'}]});
  const state={messages:[{role:'user',text:'Plan it',planning:true},planEntry(plan)]};
  const reads=[],original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='native_document'){
      reads.push(args);
      const part=(id,name,features=[])=>({id:`part:${id}`,name,features:[...features,'shared'].map(item=>({id:`feat:${item}`}))});
      return {document:{parts:[part('post','clamp_post'),part('fixed_jaw','clamp_fixed_jaw'),part('lever','clamp_lever',['grip']),part('knob','clamp_knob')],
        occurrences:['post','fixed_jaw','lever','knob'].map(id=>({id:`occ:${id}`,name:`clamp_${id}`,part:`part:${id}`}))},parts_list:[]};
    }
    return original(command,args);
  };
  await openPlanChat(state);
  const card=document.querySelector('.plan-card');
  assert.match(card.textContent,/Grip harder.*Version 1 · Not run yet.*2 steps to run/);
  assert.doesNotMatch(card.textContent,/Enlarge the knob|Done when|Steel/);
  assert.ok(button('Run plan')&&button('Revise plan'));
  const page=await openPlanPage(),steps=[...page.querySelectorAll('.plan-step')];
  assert.deepEqual(reads.at(-1),{workspace:'gone',revision:'r9'});
  const refs=[...steps[0].querySelectorAll('.plan-ref')].map(item=>[item.textContent,item.tagName]);
  assert.deepEqual(refs,[['lever','BUTTON'],['grip','BUTTON'],['shared','SPAN'],['sleeve','SPAN'],['rib *','SPAN'],['fixed jaw','BUTTON']],'IDs read as names; a shared feature and a part that does not exist yet lead nowhere');
  assert.match(steps[0].querySelector('.plan-step-text').textContent,/In lever widen grip and shared to grip_length = 9 mm; keep the post\. Add sleeve\/rib \*\..*Done when: fixed jaw is clear/);
  assert.doesNotMatch(page.textContent,/part:|feat:/);
  assert.match(page.textContent,/Assumptions.*Steel, 4 mm/);
  assert.ok(page.querySelector('.plan-goal.is-short'));
  await click(button('Show more'));
  assert.equal(page.querySelector('.plan-goal.is-short'),null);
});
test('a chat stays in Plan mode until the user switches or runs the plan',async()=>{
  const state={messages:[]};
  state.reply=(command,args)=>{
    if(command==='agent_start')state.messages.push({role:'user',text:args.prompt,...(args.mode?.kind==='plan'?{planning:true}:{})},args.mode?planEntry(planFixture()):{role:'assistant',text:'Built.'});
    if(command==='agent_plan_action'){const plan=planFixture({state:'running'});state.messages.at(-1).plan=plan;return plan;}
  };
  await openPlanChat(state);
  const mode=()=>document.querySelector('.composer-mode').textContent;
  const send=async text=>{await setValue(document.getElementById('model-prompt'),text);await sendComposer();return calls('agent_start').at(-1);};
  const shiftTab=()=>act(async()=>{document.getElementById('model-prompt').dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Tab',shiftKey:true,bubbles:true,cancelable:true}));});
  assert.equal(mode(),'Build');
  // Choosing the command only switches; nothing is sent yet.
  await setValue(document.getElementById('model-prompt'),'/plan');await pressEnter();await flush();
  assert.equal(mode(),'Plan');
  assert.equal(calls('agent_start').length,0);
  assert.equal(document.getElementById('model-prompt').textContent,'');
  assert.deepEqual((await send('Make a bracket')).mode,{kind:'plan'});
  assert.deepEqual((await send('Make it thicker')).mode,{kind:'plan'},'the next message still plans');
  await shiftTab();
  assert.equal(mode(),'Build');
  assert.equal((await send('Just add the plate')).mode,undefined);
  await click(document.querySelector('.composer-mode'));
  assert.equal(mode(),'Plan');
  await send('Two holes');
  await click(button('Run plan'));await flush(20);
  assert.equal(mode(),'Build','running the plan leaves Plan mode');

  // The messages say the mode after a restart.
  state.messages=[{role:'user',text:'Make a bracket',planning:true},planEntry(planFixture())];
  await openPlanChat(state);
  assert.equal(mode(),'Plan');
  state.available=false;
  await openPlanChat(state);
  assert.equal(document.querySelector('.composer-mode'),null,'assistants without plans have no modes');
});
test('a plan is edited and approved at the version on screen',async()=>{
  const state={messages:[{role:'user',text:'Make a bracket',planning:true},planEntry(planFixture())]};
  state.reply=(command,args)=>{
    if(command==='agent_edit_plan'){
      const plan=planFixture({version:2,steps:args.draft.steps.map((step,index)=>({...step,id:step.id??`new-${index}`,status:'pending'}))});
      state.messages[1].plan=plan;return plan;
    }
    if(command==='agent_plan_action'){const plan={...state.messages[1].plan,state:'running'};state.messages[1].plan=plan;return plan;}
  };
  await openPlanChat(state);
  const card=()=>document.querySelector('.plan-card');
  await openPlanPage();
  assert.match(document.querySelector('.chat-message.user').textContent,/Plan · Make a bracket/);
  assert.match(card().textContent,/Version 1/);
  assert.match(card().textContent,/2 steps to run\. Each step makes several model calls/);
  await click(button('Edit steps'));
  await click(planPage().querySelector('[aria-label="Move step 2 up"]'));
  await click(button('Add step'));
  assert.equal(button('Save changes').disabled,true,'an empty step cannot be saved');
  await click(planPage().querySelector('[aria-label="Remove step 3"]'));
  await setValue(planPage().querySelector('fieldset input'),'Two M5 holes');
  await click(button('Save changes'));await flush(20);
  const edit=calls('agent_edit_plan')[0];
  assert.equal(edit.version,1);
  assert.deepEqual(edit.draft.steps.map(step=>[step.id,step.title]),[['s2','Two M5 holes'],['s1','Base plate']]);
  assert.match(card().textContent,/Version 2/);
  await click(button('Run plan'));await flush(20);
  assert.deepEqual([calls('agent_plan_action')[0].action,calls('agent_plan_action')[0].version],['run',2]);
  assert.match(card().textContent,/0 of 2 done/);
  assert.ok(document.querySelector('[aria-label="Stop assistant"]'),'the main stop button stops the plan');
});
test('a plan opens in its own tab, where older versions can be read',async()=>{
  const state={messages:[{role:'user',text:'Make a bracket',planning:true}]};
  state.reply=(command,args)=>{
    if(command!=='agent_edit_plan')return undefined;
    const old=state.messages.at(-1).plan,plan={...old,version:3,title:args.draft.title};
    state.messages.at(-1).plan=plan;state.messages.at(-1).earlier_plans=[old];return plan;
  };
  await openPlanChat(state);
  const page=()=>document.querySelector('.plan-page'),tab=name=>canvasTabs().find(item=>item.textContent===name);
  const event=async plan=>{await act(async()=>{harness.agent.onmessage({kind:'plan',workspace_id:'workspace-1',turn_id:'',chat_id:'chat-1',plan});});await flush(20);};
  const first=planFixture({title:'Two-hole bracket'});
  state.messages.push(planEntry(first));await event(first);
  assert.equal(tab('Two-hole bracket')?.getAttribute('aria-selected'),'true','a new plan opens by itself');
  assert.match(page().textContent,/Two-hole bracket.*Version 1.*Not run yet.*60 x 40 mm.*Done when: the plate exists.*Assumptions.*Steel, 4 mm/);
  assert.equal(page().querySelector('details'),null,'nothing is folded in the document');

  await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  assert.equal(tab('Two-hole bracket'),undefined);
  const second={...first,version:2,goal:'A bracket with three holes'};
  state.messages.push({role:'user',text:'Three holes',planning:true},planEntry(second));await event(second);
  assert.equal(page()?.isConnected??false,false,'a closed plan stays closed when it changes');
  await click(button('Open'));
  assert.match(page().textContent,/Version 2 of 2.*three holes/);
  const inPage=name=>[...page().querySelectorAll('button')].find(item=>item.textContent===name);
  await click(page().querySelector('[aria-label="Older version"]'));
  assert.match(page().textContent,/Version 1 of 2.*Replaced by version 2.*two holes/);
  assert.equal(inPage('Run plan'),undefined,'an old version cannot be run');
  await click(page().querySelector('[aria-label="Newer version"]'));
  assert.ok(inPage('Run plan'));

  await click(inPage('Edit steps'));
  await setValue(page().querySelector('.plan-editor input'),'Drilled bracket');
  await click(inPage('Save changes'));await flush(20);
  assert.ok(tab('Drilled bracket'),'the tab takes the new title');
  assert.match(page().textContent,/Version 3 of 3/);
  await click(page().querySelector('[aria-label="Older version"]'));
  assert.match(page().textContent,/Two-hole bracket.*Version 2 of 3/,'the version an edit replaced is kept');
});
test('plan steps can be mentioned in the chat',async()=>{
  globalThis.CSS??={escape:String};
  const steps=planFixture().steps.map((step,index)=>({...step,id:`${index+1}aaaaaaa-1111-2222`}));
  const state={messages:[{role:'user',text:'Make a bracket',planning:true},planEntry(planFixture({title:'Two-hole bracket',steps})),{role:'user',text:'Why does @step:2aaaaaaa, matter?'}]};
  await openPlanChat(state);
  assert.match([...document.querySelectorAll('.chat-message.user')].at(-1).textContent,/Why does Step 2: Mounting holes, matter\?/);
  await openPlanPage();
  await click(document.querySelector('[aria-label="Mention step 1 in chat"]'));await flush();
  const prompt=document.getElementById('model-prompt');
  assert.equal(prompt.querySelector('.req-chip').textContent,'Step 1: Base plate');
  await sendComposer();
  assert.equal(calls('agent_start').at(-1).prompt.trim(),'@step:1aaaaaaa');
  await setValue(document.getElementById('model-prompt'),'@step2');await flush();
  const options=[...document.querySelectorAll('[data-mention-index]')];
  assert.match(options[0].textContent,/Step 2: Mounting holes.*Two-hole bracket/);
  await pressEnter();await flush();
  assert.equal(document.getElementById('model-prompt').querySelector('.req-chip').dataset.raw,'@step:2aaaaaaa');
});
test('a running plan shows its step live and holds other messages until it is finished',async()=>{
  const running=planFixture({state:'running',steps:planFixture().steps.map((step,index)=>({...step,status:index?'running':'done',result:index?undefined:'Added the plate',saved:index?[]:['model.cadpad: added plate']}))});
  const step=(id,role,text,change={})=>({role,text,plan_step:{plan_id:'plan-1',step_id:id},...change});
  const state={messages:[{role:'user',text:'Make a bracket',planning:true},planEntry(planFixture()),
    step('s1','user','Step 1 of 2: Base plate'),step('s1','assistant','Plate done.'),step('s2','user','Step 2 of 2: Mounting holes',{plan:running})],
    turn:{id:'turn-s2',workspace_id:'workspace-1',chat_id:'chat-1',state:'running',text:'',activity:'Working',artifacts:[],mode:{kind:'plan_step',plan_id:'plan-1',step_id:'s2',retry:false},
      steps:[{kind:'tool',name:'edit_native',label:'Adding holes',state:'running'}]}};
  await openPlanChat(state);
  const card=()=>document.querySelector('.plan-card');
  await openPlanPage();
  assert.equal(document.querySelectorAll('.plan-card').length,1);
  assert.equal(document.querySelectorAll('.chat-message:not(.streaming)').length,2,'step messages show in the tab, not the chat');
  assert.match(planPage().querySelector('.plan-step.is-running').textContent,/Mounting holes.*Running/);
  const work=document.querySelector('.chat-message.streaming');
  assert.match(work.textContent,/Step 2 of 2: Mounting holes.*Adding holes/);
  assert.ok(card().compareDocumentPosition(work)&dom.window.Node.DOCUMENT_POSITION_FOLLOWING,'progress shows below the card');
  assert.doesNotMatch(card().textContent,/Adding holes/);
  assert.match(planPage().querySelector('.plan-step.is-done').textContent,/added plate/);

  assert.match(card().textContent,/1 of 2 done/);
  assert.equal(button('Stop'),undefined);

  await setValue(document.getElementById('model-prompt'),'Then paint it red');
  await sendComposer();
  assert.equal(calls('agent_start').length,0);
  assert.match(document.querySelector('.queued').textContent,/Queued until the plan is finished/);

  const paused={...running,state:'paused',pause:{reason:'failed',message:'The holes overlap.'},steps:[running.steps[0],{...running.steps[1],status:'failed',failures:1}]};
  state.turn={...state.turn,state:'failed',steps:[]};
  state.messages=[...state.messages.slice(0,4),step('s2','user','Step 2 of 2: Mounting holes'),step('s2','assistant','The holes overlap.',{state:'failed',plan:paused})];
  await act(async()=>{harness.agent.onmessage({kind:'plan',workspace_id:'workspace-1',turn_id:'',chat_id:'chat-1',plan:paused});});await flush(20);
  assert.match(card().textContent,/The holes overlap/);
  assert.equal(document.querySelector('.chat-message.streaming'),null);
  assert.match(card().textContent,/Step 2 didn’t finish\. The holes overlap\./);
  assert.match(card().textContent,/Try step 2 again, skip it, or choose Revise plan/);
  assert.ok(button('Retry step 2')&&button('Skip step 2')&&button('Revise plan')&&button('Undo step'));
  assert.equal(calls('agent_start').length,0,'a paused plan still holds the message');

  const done={...paused,state:'done',pause:undefined,steps:[running.steps[0],{...running.steps[1],status:'skipped'}]};
  state.messages.at(-1).plan=done;
  state.reply=command=>command==='agent_plan_action'?done:undefined;
  await click(button('Skip step 2'));await flush(40);
  assert.equal(calls('agent_plan_action')[0].action,'skip');
  const summary=planPage().querySelector('.plan-summary').textContent;
  assert.match(summary,/Changedmodel\.cadpad: added plate/);
  assert.match(summary,/SkippedMounting holes/);
  assert.deepEqual(calls('agent_start').map(args=>args.prompt),['Then paint it red']);
});
test('sending a held message now stops the plan first',async()=>{
  const running=planFixture({state:'running'});
  const state={messages:[{role:'user',text:'Make a bracket',planning:true},planEntry(running)]};
  state.reply=command=>{
    if(command!=='agent_plan_action')return undefined;
    const plan={...running,state:'paused',pause:{reason:'stopped',message:'You stopped the plan.'}};
    state.messages[1].plan=plan;return plan;
  };
  await openPlanChat(state);
  await setValue(document.getElementById('model-prompt'),'Use aluminium');
  await sendComposer();
  assert.equal(calls('agent_start').length,0);
  await click(document.querySelector('[aria-label="Send now"]'));await flush(40);
  const order=harness.calls.map(([name,args])=>name==='agent_plan_action'?args.action:name).filter(name=>['stop','agent_start'].includes(name));
  assert.deepEqual(order,['stop','agent_start']);
  assert.equal(button('Continue').disabled,false);
});
